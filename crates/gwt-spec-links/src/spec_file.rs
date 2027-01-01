//! The file of a specification, `specs/<area>/<id>.json` (spec-management
//! FR-055 to FR-059).
//!
//! A project that began before has `<id>.md`, which stays readable. JSON is
//! written out as the same Markdown, so every reader knows one form.
//! `scripts/spec-file.mjs` and `chroma_index_runner.py` do the same, and
//! `scripts/fixtures/spec-file/` holds what the three must agree on.

use std::borrow::Cow;

use serde_json::{Map, Value};

/// What stands above the text of a specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    pub id: String,
    pub title: String,
    pub area: String,
    pub version: u64,
    pub revision: u64,
    pub status: String,
    pub depends_on: Vec<String>,
    pub issues: Vec<u64>,
    pub supersedes_issues: Vec<u64>,
}

/// The ID a path has when it is in the place of a specification.
pub fn id_of_path(path: &str) -> Option<&str> {
    let (area, file) = path.strip_prefix("specs/")?.split_once('/')?;
    let id = file
        .strip_suffix(".json")
        .or_else(|| file.strip_suffix(".md"))?;
    (!area.is_empty() && !id.is_empty() && !id.contains('/')).then_some(id)
}

/// The path without its ending: `x.md` and `x.json` are one specification.
pub fn spec_name(path: &str) -> &str {
    path.strip_suffix(".json")
        .or_else(|| path.strip_suffix(".md"))
        .unwrap_or(path)
}

/// Whether a specification file holds JSON.
pub fn is_json(path: &str) -> bool {
    path.ends_with(".json")
}

/// The header of a JSON specification and its text as Markdown. The error says
/// where the file is wrong.
pub fn read_json(text: &str) -> Result<(Header, String), String> {
    let spec: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let Value::Object(spec) = spec else {
        return Err("the file is not a map".to_string());
    };
    let line = |key: &str| {
        spec.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("\"{key}\" is not a string"))
    };
    let count = |key: &str| {
        spec.get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("\"{key}\" is not a whole number"))
    };
    let counts = |key: &str| {
        list(spec.get(key))
            .and_then(|items| items.iter().map(Value::as_u64).collect())
            .ok_or_else(|| format!("\"{key}\" is not a list of whole numbers"))
    };
    let header = Header {
        id: line("id")?,
        title: line("title")?,
        area: line("area")?,
        version: count("version")?,
        revision: count("revision")?,
        status: line("status")?,
        depends_on: strings(spec.get("depends_on"))
            .ok_or("\"depends_on\" is not a list of strings")?,
        issues: counts("issues")?,
        supersedes_issues: counts("supersedes_issues")?,
    };
    Ok((header, body(&spec)?))
}

/// The text of a specification for a reader of words: of JSON the title on the
/// first line and the Markdown below it. A file that cannot be read is empty.
pub fn words<'a>(path: &str, text: &'a str) -> Cow<'a, str> {
    if !is_json(path) {
        return Cow::Borrowed(text);
    }
    let read = read_json(text).map(|(header, body)| format!("{}\n{body}", header.title));
    Cow::Owned(read.unwrap_or_default())
}

fn list(value: Option<&Value>) -> Option<&Vec<Value>> {
    value.and_then(Value::as_array)
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    list(value)?
        .iter()
        .map(|item| item.as_str().map(str::to_string))
        .collect()
}

/// A text is one string, or several that join with nothing between them.
pub(crate) fn joined(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        value => strings(Some(value)).map(|parts| parts.concat()),
    }
}

fn body(spec: &Map<String, Value>) -> Result<String, String> {
    let mut out = String::new();
    write_entries(&mut out, "intro", spec.get("intro"))?;
    let sections = list(spec.get("sections")).ok_or("\"sections\" is not a list")?;
    for (index, section) in sections.iter().enumerate() {
        let heading = section["heading"]
            .as_str()
            .ok_or_else(|| format!("sections[{index}] has no heading"))?;
        out.push_str(&format!("\n## {heading}\n"));
        let place = format!("sections[{index}] ({heading})");
        write_entries(&mut out, &place, section.get("entries"))?;
    }
    Ok(out)
}

fn write_entries(out: &mut String, place: &str, entries: Option<&Value>) -> Result<(), String> {
    let entries = list(entries).ok_or_else(|| format!("{place} is not a list"))?;
    let mut after_item = false;
    for (index, entry) in entries.iter().enumerate() {
        let wrong = || format!("{place}[{index}] is not written like an entry");
        let label = |key: &str| {
            let text = entry.get(key).and_then(Value::as_str);
            text.map(|text| format!("（{text}）")).unwrap_or_default()
        };
        let (start, key) = if let Some(id) = entry.get("id") {
            let id = id.as_str().ok_or_else(wrong)?;
            let start = format!("- **{id}{}**{}: ", label("title"), label("source"));
            (start, "text")
        } else if let Some(version) = entry.get("version") {
            let version = version.as_u64().ok_or_else(wrong)?;
            let revision = match entry.get("revision") {
                Some(revision) => format!(" r{}", revision.as_u64().ok_or_else(wrong)?),
                None => String::new(),
            };
            (format!("- v{version}{revision}"), "text")
        } else if entry.get("group").is_some() {
            ("### ".to_string(), "group")
        } else if entry.get("item").is_some() {
            ("- ".to_string(), "item")
        } else {
            (String::new(), "text")
        };
        let mut text = joined(entry.get(key)).ok_or_else(wrong)?;
        text.push_str(&mark(entry, &text));
        let item = start.starts_with("- ");
        if !(item && after_item) {
            out.push('\n');
        }
        out.push_str(&start);
        for (number, line) in text.split('\n').enumerate() {
            if number > 0 && item && !line.is_empty() {
                out.push_str("  ");
            }
            out.push_str(line);
            out.push('\n');
        }
        after_item = item;
    }
    Ok(())
}

/// The keys of a specification and of each kind of entry, in the order they
/// are written. The first key of an entry says which kind it is.
const HEADER: [&str; 9] = [
    "id",
    "title",
    "area",
    "version",
    "revision",
    "status",
    "depends_on",
    "issues",
    "supersedes_issues",
];
const ENTRIES: [&[&str]; 5] = [
    &[
        "id",
        "title",
        "source",
        "status",
        "replaced_by",
        "text",
        "impl",
        "verify",
        "excluded",
        "from",
        "to",
    ],
    &["version", "revision", "text"],
    &["group"],
    &["item"],
    &["text"],
];

/// The one way a specification is written: this order of keys, a sentence a
/// line, two spaces a level.
pub fn format(spec: &Value) -> Result<String, String> {
    let mut out = Writer::default();
    out.open('{');
    for key in HEADER {
        let value = spec
            .get(key)
            .ok_or_else(|| format!("\"{key}\" is missing"))?;
        out.pair(key, value);
    }
    out.key("intro");
    out.entries(spec.get("intro"))?;
    out.key("sections");
    out.open('[');
    for section in list(spec.get("sections")).ok_or("\"sections\" is not a list")? {
        out.item();
        out.open('{');
        out.pair("heading", &section["heading"]);
        out.key("entries");
        out.entries(section.get("entries"))?;
        out.close('}');
    }
    out.close(']');
    out.close('}');
    out.text.push('\n');
    Ok(out.text)
}

/// Writes JSON as `JSON.stringify(value, null, 2)` and `jq .` do, with the
/// order of the keys left to the caller.
#[derive(Default)]
struct Writer {
    text: String,
    depth: usize,
    /// Whether the open list or map has nothing yet, by level.
    empty: Vec<bool>,
}

impl Writer {
    fn line(&mut self) {
        self.text.push('\n');
        self.text.push_str(&"  ".repeat(self.depth));
    }

    fn open(&mut self, bracket: char) {
        self.text.push(bracket);
        self.depth += 1;
        self.empty.push(true);
    }

    fn close(&mut self, bracket: char) {
        self.depth -= 1;
        if self.empty.pop() == Some(false) {
            self.line();
        }
        self.text.push(bracket);
    }

    fn item(&mut self) {
        if let Some(empty) = self.empty.last_mut() {
            if !std::mem::replace(empty, false) {
                self.text.push(',');
            }
        }
        self.line();
    }

    fn key(&mut self, key: &str) {
        self.item();
        self.text.push_str(&format!("{}: ", Value::from(key)));
    }

    fn pair(&mut self, key: &str, value: &Value) {
        self.key(key);
        self.value(value);
    }

    fn value(&mut self, value: &Value) {
        let Value::Array(items) = value else {
            return self.text.push_str(&value.to_string());
        };
        self.open('[');
        for item in items {
            self.item();
            self.value(item);
        }
        self.close(']');
    }

    fn entries(&mut self, entries: Option<&Value>) -> Result<(), String> {
        self.open('[');
        for entry in list(entries).ok_or("the entries are not a list")? {
            let keys = ENTRIES
                .into_iter()
                .find(|keys| entry.get(keys[0]).is_some())
                .ok_or("an entry is of no known kind")?;
            self.item();
            self.open('{');
            for key in keys {
                let Some(value) = entry.get(*key) else {
                    continue;
                };
                if matches!(*key, "text" | "item") {
                    let text = joined(Some(value)).ok_or("a text is not a string")?;
                    let parts = sentences(&text);
                    match parts.as_slice() {
                        [_, _, ..] => self.pair(key, &Value::from(parts)),
                        _ => self.pair(key, &Value::from(text)),
                    }
                } else {
                    self.pair(key, value);
                }
            }
            self.close('}');
        }
        self.close(']');
        Ok(())
    }
}

/// A text a sentence at a time: after a 。 that no quotation or code goes on
/// from, with the brackets that close it, and after a line end.
fn sentences(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.char_indices().find_map(|(at, c)| match c {
            '\n' => Some(at + 1),
            '。' => {
                let after = &rest[at + c.len_utf8()..];
                if after.starts_with(['」', '』', '`']) {
                    return None;
                }
                let more = after.trim_start_matches(['）', ')', '】', ']', '*']);
                let more = more.strip_prefix('\n').unwrap_or(more);
                Some(rest.len() - more.len())
            }
            _ => None,
        });
        let (part, more) = rest.split_at(end.unwrap_or(rest.len()));
        parts.push(part);
        rest = more;
    }
    parts
}

/// What a rule says of itself in its keys, for a text that does not.
fn mark(entry: &Value, text: &str) -> String {
    let Some(status) = entry.get("status").and_then(Value::as_str) else {
        return String::new();
    };
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let said = ["廃止", "欠番", "取り下げ", "撤回"]
        .iter()
        .any(|word| title.contains(word) || text.contains(word));
    // `other-spec FR-010` is named where its number is.
    let named = |id: &str| text.contains(id.rsplit(' ').next().unwrap_or(id));
    let successors: Vec<String> = strings(entry.get("replaced_by"))
        .unwrap_or_default()
        .into_iter()
        .filter(|id| !named(id))
        .collect();
    if said && successors.is_empty() {
        return String::new();
    }
    let name = if status == "unused" {
        "欠番"
    } else {
        "廃止済み"
    };
    if successors.is_empty() {
        format!("（{name}）")
    } else {
        format!("（{name}：後継は {}）", successors.join("、"))
    }
}
