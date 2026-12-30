//! Reading and changing a JSON specification a rule at a time
//! (spec-management FR-061, FR-062).

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{
    merge::{next_number, rules},
    spec_file::{format, joined},
};

/// The headings a new specification has, in their order.
const HEADINGS: [&str; 9] = [
    "目的と対象範囲",
    "対象外",
    "用語",
    "振る舞い",
    "機能要件",
    "受け入れ基準",
    "非機能要件",
    "依存仕様",
    HISTORY,
];
const HISTORY: &str = "変更履歴";

/// One change of an entry. Without `id` it is about the entries without a
/// number of `section`, or adds to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Change {
    /// The rule to change.
    pub id: Option<String>,
    /// The heading to add under, or to look for `find` under.
    pub section: Option<String>,
    /// What to add: `FR`, `AC` and the like for the next free number, or
    /// `item`, `text` or `group`. Told by the heading when it is left out.
    pub kind: Option<String>,
    /// The new text, whole.
    pub text: Option<String>,
    /// A part of the present text, and what stands there instead.
    pub find: Option<String>,
    pub replace: Option<String>,
    /// Takes the entry without a number that has `find` out.
    pub remove: bool,
    pub title: Option<String>,
    pub source: Option<String>,
    /// `retired`, `unused`, or `current` for a rule that holds again.
    pub status: Option<String>,
    pub replaced_by: Option<Vec<String>>,
    #[serde(rename = "impl")]
    pub code: Option<Vec<String>>,
    pub verify: Option<Vec<String>>,
    /// Why no code keeps the rule.
    pub excluded: Option<String>,
}

/// What of the header changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HeaderChange {
    pub title: Option<String>,
    pub status: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub issues: Option<Vec<u64>>,
    pub supersedes_issues: Option<Vec<u64>>,
}

/// The line of the history a change gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// The meaning stays: the revision goes up and not the version.
    pub editorial: bool,
    /// The version and the revision the shared branch has. The branch goes
    /// above it once, however many changes it makes.
    pub shared: Option<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub version: u64,
    pub revision: u64,
    /// The numbers of the rules that were added, in the order they were asked.
    pub added: Vec<String>,
}

/// A specification with nothing in it but what `changes` puts there.
pub fn create(
    area: &str,
    id: &str,
    header: &HeaderChange,
    changes: &[Change],
    date: &str,
    note: &str,
) -> Result<Edited, String> {
    let title = header.title.as_deref().ok_or("a new one needs a title")?;
    let sections: Vec<Value> = HEADINGS
        .iter()
        .map(|heading| json!({ "heading": heading, "entries": [] }))
        .collect();
    let mut spec = json!({
        "id": id, "title": title, "area": area, "version": 1, "revision": 1,
        "status": "current", "depends_on": [], "issues": [], "supersedes_issues": [],
        "intro": [], "sections": sections,
    });
    change_header(&mut spec, header);
    let added = apply(&mut spec, changes)?;
    let line = json!({ "version": 1, "revision": 1, "text": format!("（{date}）：初版。{note}") });
    section(&mut spec, HISTORY)?.push(line);
    Ok(Edited {
        text: format(&spec)?,
        version: 1,
        revision: 1,
        added,
    })
}

/// Changes a specification and writes the version and the history with it.
pub fn edit(
    spec: &Value,
    header: &HeaderChange,
    changes: &[Change],
    note: &Note,
) -> Result<Edited, String> {
    let mut spec = spec.clone();
    let before = spec.clone();
    change_header(&mut spec, header);
    let added = apply(&mut spec, changes)?;
    if spec == before {
        return Err("nothing changes".to_string());
    }
    // The files a rule is bound to are not what it says (FR-027).
    let (version, revision) = match unbound(&spec) == unbound(&before) {
        true => numbers(&spec)?,
        false => write_history(&mut spec, note)?,
    };
    Ok(Edited {
        text: format(&spec)?,
        version,
        revision,
        added,
    })
}

fn unbound(spec: &Value) -> Value {
    let mut spec = spec.clone();
    for section in sections(&mut spec) {
        let entries = section.get_mut("entries").and_then(Value::as_array_mut);
        for entry in entries.into_iter().flatten() {
            if let Some(entry) = entry.as_object_mut() {
                entry.retain(|key, _| !["impl", "verify", "excluded"].contains(&key.as_str()));
            }
        }
    }
    spec
}

fn numbers(spec: &Value) -> Result<(u64, u64), String> {
    let of = |key: &str| spec.get(key).and_then(Value::as_u64);
    of("version")
        .zip(of("revision"))
        .ok_or_else(|| "the version is not a whole number".to_string())
}

fn change_header(spec: &mut Value, header: &HeaderChange) {
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            spec[key] = value;
        }
    };
    set("title", header.title.as_ref().map(|value| json!(value)));
    set("status", header.status.as_ref().map(|value| json!(value)));
    set(
        "depends_on",
        header.depends_on.as_ref().map(|value| json!(value)),
    );
    set("issues", header.issues.as_ref().map(|value| json!(value)));
    let supersedes = header.supersedes_issues.as_ref();
    set("supersedes_issues", supersedes.map(|value| json!(value)));
}

fn sections(spec: &mut Value) -> impl Iterator<Item = &mut Value> {
    let list = spec.get_mut("sections").and_then(Value::as_array_mut);
    list.into_iter().flatten()
}

fn section<'a>(spec: &'a mut Value, heading: &str) -> Result<&'a mut Vec<Value>, String> {
    let names: Vec<String> = sections(spec)
        .filter_map(|section| Some(section["heading"].as_str()?.to_string()))
        .collect();
    sections(spec)
        .find(|section| section["heading"] == heading)
        .and_then(|section| section.get_mut("entries")?.as_array_mut())
        .ok_or_else(|| {
            format!(
                "there is no heading `{heading}`; there are {}",
                names.join("、")
            )
        })
}

fn apply(spec: &mut Value, changes: &[Change]) -> Result<Vec<String>, String> {
    let mut added = Vec::new();
    for change in changes {
        if let Some(id) = &change.id {
            change_rule(spec, id, change)?;
        } else if change.find.is_some() {
            change_line(spec, change)?;
        } else {
            added.extend(add(spec, change)?);
        }
    }
    Ok(added)
}

fn change_rule(spec: &mut Value, id: &str, change: &Change) -> Result<(), String> {
    if change.remove {
        return Err(format!(
            "{id} stays where it is: give `status` `retired`, or `unused` with the reason as `text`"
        ));
    }
    if change.section.is_some() || change.kind.is_some() {
        return Err(format!(
            "{id} is there already; `section` and `kind` are for what is added"
        ));
    }
    let mut found: Vec<&mut Value> = sections(spec)
        .filter_map(|section| section.get_mut("entries")?.as_array_mut())
        .flatten()
        .filter(|entry| entry["id"] == id)
        .collect();
    // Some of the older files have a number twice; the words tell them apart.
    if let Some(find) = change.find.as_deref().filter(|_| found.len() > 1) {
        found.retain(|rule| joined(rule.get("text")).is_some_and(|text| text.contains(find)));
    }
    let rule = match found.as_mut_slice() {
        [rule] => rule,
        [] => return Err(format!("there is no {id}; leave `id` out to add a rule")),
        _ => {
            return Err(format!(
                "{id} is there more than once; name the one with `find` and `replace`"
            ))
        }
    };
    write_text(rule, "text", id, change)?;
    write_keys(rule, change)
}

/// The new text of an entry, whole or in the part that `find` names.
fn write_text(entry: &mut Value, key: &str, name: &str, change: &Change) -> Result<(), String> {
    let text = match (&change.text, &change.find, &change.replace) {
        (Some(text), None, None) => text.clone(),
        (None, Some(find), Some(replace)) => {
            let present = joined(entry.get(key)).unwrap_or_default();
            match present.matches(find.as_str()).count() {
                1 => present.replacen(find.as_str(), replace, 1),
                count => return Err(format!("{name} has `find` {count} times, not once")),
            }
        }
        (None, None, None) => return Ok(()),
        _ => return Err(format!("{name}: give `text`, or `find` with `replace`")),
    };
    if text.trim().is_empty() {
        return Err(format!("{name} would be empty"));
    }
    entry[key] = json!(text.trim_end());
    Ok(())
}

fn write_keys(rule: &mut Value, change: &Change) -> Result<(), String> {
    let lists = [
        ("replaced_by", &change.replaced_by),
        ("impl", &change.code),
        ("verify", &change.verify),
    ];
    let words = [
        ("title", &change.title),
        ("source", &change.source),
        ("excluded", &change.excluded),
    ];
    for (key, value) in words {
        if let Some(value) = value {
            rule[key] = json!(value);
        }
    }
    for (key, value) in lists {
        if let Some(value) = value {
            rule[key] = json!(value);
        }
    }
    let Some(entry) = rule.as_object_mut() else {
        return Ok(());
    };
    match change.status.as_deref() {
        Some("current") => {
            entry.remove("status");
            entry.remove("replaced_by");
        }
        Some(status @ ("retired" | "unused")) => {
            entry.insert("status".to_string(), json!(status));
        }
        Some(other) => {
            return Err(format!(
                "`{other}` is no status: retired, unused or current"
            ));
        }
        None => {}
    }
    // An empty value takes the key out.
    entry.retain(|key, value| key == "text" || !(value == "" || value == &json!([])));
    Ok(())
}

fn change_line(spec: &mut Value, change: &Change) -> Result<(), String> {
    let heading = change
        .section
        .as_deref()
        .ok_or("`find` without `id` needs `section`")?;
    let find = change.find.as_deref().unwrap_or_default();
    let entries = section(spec, heading)?;
    let at: Vec<(usize, &str)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.get("id").is_none() && entry.get("version").is_none())
        .filter_map(|(at, entry)| {
            let key = ["item", "text", "group"]
                .into_iter()
                .find(|key| entry.get(key).is_some())?;
            joined(entry.get(key))?.contains(find).then_some((at, key))
        })
        .collect();
    let [(at, key)] = at[..] else {
        return Err(format!(
            "{} entries without a number under `{heading}` have `find`, not one",
            at.len()
        ));
    };
    if change.remove {
        entries.remove(at);
        return Ok(());
    }
    // With `text` the whole entry is written anew, and `find` only names it.
    let whole = Change {
        find: None,
        ..change.clone()
    };
    let change = if change.text.is_some() {
        &whole
    } else {
        change
    };
    write_text(&mut entries[at], key, heading, change)
}

fn add(spec: &mut Value, change: &Change) -> Result<Option<String>, String> {
    let heading = change.section.as_deref().ok_or("give `id` or `section`")?;
    let text = change.text.as_deref().unwrap_or_default().trim_end();
    if text.trim().is_empty() {
        return Err(format!("what is added under `{heading}` needs a `text`"));
    }
    if heading == HISTORY {
        return Err("the history is written from `note`".to_string());
    }
    let kind = change.kind.as_deref().unwrap_or(match heading {
        "機能要件" => "FR",
        "受け入れ基準" => "AC",
        "非機能要件" => "NF",
        "目的と対象範囲" | "振る舞い" | "設計" => "text",
        _ => "item",
    });
    if ["item", "text", "group"].contains(&kind) {
        section(spec, heading)?.push(json!({ kind: text }));
        return Ok(None);
    }
    if !kind.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(format!("`{kind}` is no kind of entry"));
    }
    let own = rules(spec);
    let id = next_number(&format!("{kind}-"), own.keys());
    let mut rule = json!({ "id": id, "text": text });
    write_keys(&mut rule, change)?;
    let entries = section(spec, heading)?;
    // Behind the last rule of its kind, before what closes the section.
    let last = entries.iter().rposition(|entry| {
        let id = entry["id"].as_str().unwrap_or_default();
        id.starts_with(&format!("{kind}-"))
    });
    entries.insert(last.map_or(entries.len(), |at| at + 1), rule);
    Ok(Some(id))
}

/// Raises the version, or the revision, above the shared branch and tells it
/// in the history. A branch that is above it already adds to its line.
fn write_history(spec: &mut Value, note: &Note) -> Result<(u64, u64), String> {
    let own = numbers(spec)?;
    let text = note.text.trim();
    if text.is_empty() {
        return Err("`note` says in the history what changed and why".to_string());
    }
    let shared = note.shared.unwrap_or(own).min(own);
    let raised = own > shared;
    let next = match (note.editorial, own.0 > shared.0) {
        (_, true) => own,
        (true, false) if raised => own,
        (true, false) => (own.0, own.1 + 1),
        (false, false) => (own.0 + 1, 1),
    };
    spec["version"] = json!(next.0);
    spec["revision"] = json!(next.1);
    let history = section(spec, HISTORY)?;
    let version = |entry: &Value| {
        let revision = entry.get("revision").and_then(Value::as_u64);
        Some((entry.get("version")?.as_u64()?, revision.unwrap_or(1)))
    };
    if raised {
        if let Some(line) = history.iter_mut().find(|entry| version(entry) == Some(own)) {
            let present = joined(line.get("text")).unwrap_or_default();
            line["version"] = json!(next.0);
            line["revision"] = json!(next.1);
            line["text"] = json!(format!("{present}{text}"));
            return Ok(next);
        }
    }
    let kind = if note.editorial {
        "意味を変えない直し。"
    } else {
        "意味変更。"
    };
    let line = json!({
        "version": next.0,
        "revision": next.1,
        "text": format!("（{}）：{kind}{text}", note.date),
    });
    let versions: Vec<_> = history.iter().filter_map(version).collect();
    // The older files have the newest line last, the others first.
    if versions.first() > versions.last() {
        let first = history.iter().position(|entry| version(entry).is_some());
        history.insert(first.unwrap_or_default(), line);
    } else {
        history.push(line);
    }
    Ok(next)
}

/// What there is to read: the header, and under each heading the rules by
/// number with how they begin.
pub fn outline(spec: &Value) -> Value {
    let mut out = Map::new();
    for key in [
        "id",
        "title",
        "area",
        "version",
        "revision",
        "status",
        "depends_on",
        "issues",
    ] {
        out.insert(key.to_string(), spec[key].clone());
    }
    let list = spec["sections"].as_array().cloned().unwrap_or_default();
    let sections: Vec<Value> = list
        .iter()
        .map(|section| {
            let mut other = 0;
            let mut found = Vec::new();
            for entry in section["entries"].as_array().into_iter().flatten() {
                match entry["id"].as_str() {
                    Some(id) => found.push(headline(id, entry)),
                    None => other += 1,
                }
            }
            json!({ "heading": section["heading"], "rules": found, "other_entries": other })
        })
        .collect();
    out.insert("sections".to_string(), json!(sections));
    Value::Object(out)
}

/// A rule in one short line: its number, its title or first words, its state.
pub fn headline(id: &str, entry: &Value) -> String {
    let text = joined(entry.get("text")).unwrap_or_default();
    let title = entry["title"].as_str().unwrap_or(&text);
    let line = title.lines().next().unwrap_or_default();
    let mut words: String = line.chars().take(60).collect();
    if words.len() < line.len() {
        words.push('…');
    }
    match entry["status"].as_str() {
        Some(status) => format!("{id} [{status}] {words}"),
        None => format!("{id} {words}"),
    }
}

/// The rules asked for, by number, and every entry under the headings asked
/// for. The error names what is not there.
pub fn read(spec: &Value, ids: &[String], headings: &[String]) -> Result<Vec<Value>, String> {
    let whole = |heading: &str, entry: &Value| {
        let mut entry = entry.clone();
        for key in ["text", "item"] {
            if let Some(text) = joined(entry.get(key)) {
                entry[key] = json!(text);
            }
        }
        entry["heading"] = json!(heading);
        entry
    };
    let mut found = Vec::new();
    let mut missing: BTreeMap<&str, ()> = ids
        .iter()
        .chain(headings)
        .map(|name| (name.as_str(), ()))
        .collect();
    for section in spec["sections"].as_array().into_iter().flatten() {
        let heading = section["heading"].as_str().unwrap_or_default();
        let all = headings.iter().any(|name| name == heading);
        if all {
            missing.remove(heading);
        }
        for entry in section["entries"].as_array().into_iter().flatten() {
            let id = entry["id"].as_str().unwrap_or_default();
            let asked = ids.iter().any(|name| name == id);
            if asked {
                missing.remove(id);
            }
            if all || asked {
                found.push(whole(heading, entry));
            }
        }
    }
    if missing.is_empty() {
        Ok(found)
    } else {
        let names: Vec<&str> = missing.into_keys().collect();
        Err(format!("there is no {}", names.join(", ")))
    }
}

/// The entries that have every one of `words`, whatever the case, each with
/// the text around the first.
pub fn find(spec: &Value, words: &[String]) -> Vec<Value> {
    let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    let mut found = Vec::new();
    for section in spec["sections"].as_array().into_iter().flatten() {
        if section["heading"] == HISTORY {
            continue;
        }
        for entry in section["entries"].as_array().into_iter().flatten() {
            let of = |key: &str| joined(entry.get(key)).unwrap_or_default();
            let text = format!("{}{}{}", of("text"), of("item"), of("group"));
            let all = format!("{} {} {text}", of("id"), of("title")).to_lowercase();
            if !words.iter().all(|word| all.contains(word.as_str())) {
                continue;
            }
            let lower = text.to_lowercase();
            let at = words
                .iter()
                .find_map(|word| lower.find(word.as_str()))
                .unwrap_or_default();
            let before = lower[..at].chars().count().saturating_sub(30);
            let around: String = text.chars().skip(before).take(120).collect();
            let mut hit = json!({ "heading": section["heading"], "around": around });
            for key in ["id", "title", "status"] {
                if let Some(value) = entry.get(key) {
                    hit[key] = value.clone();
                }
            }
            found.push(hit);
        }
    }
    found
}
