//! Two changes of one specification brought together, rule by rule
//! (spec-management FR-063).
//!
//! `ours` is the work of a branch, `shared` the branch it goes to, `base` what
//! both began from. What only one of them changed is taken. What both changed
//! in different ways is left for the caller to choose, and never written as a
//! mixture of the two.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::spec_file::{format, id_of_path, joined};

/// What is to be written where both sides changed one entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Ours,
    Shared,
    /// The entry with this text.
    Text(String),
}

/// An entry that both sides changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    /// What a [`Choice`] is given for: the number of a rule, a key of the
    /// header, or the heading and the first words of an entry without one.
    pub key: String,
    pub heading: String,
    /// `None` where a side does not have the entry.
    pub base: Option<Value>,
    pub ours: Option<Value>,
    pub shared: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    /// The file, once nothing is left.
    pub text: Option<String>,
    pub left: Vec<Left>,
    /// New rules of the branch whose number the shared branch took meanwhile,
    /// with the number each has now.
    pub renumbered: BTreeMap<String, String>,
    /// Places in what the branch wrote that still name such a number, because
    /// it may be the one of another specification.
    pub doubtful: Vec<String>,
    pub version: u64,
    pub revision: u64,
}

pub fn merge(
    base: &Value,
    ours: &Value,
    shared: &Value,
    choices: &BTreeMap<String, Choice>,
) -> Result<Merged, String> {
    // The entries are brought together under their heading, so a second one of
    // the same name would be lost.
    for (side, spec) in [("base", base), ("ours", ours), ("shared", shared)] {
        let mut seen = BTreeSet::new();
        for section in sections(spec) {
            let heading = section["heading"].as_str().unwrap_or_default();
            if !seen.insert(heading) {
                return Err(format!(
                    "the heading \"{heading}\" is there twice in {side}; bring this specification together by hand, with one of each"
                ));
            }
        }
    }
    let (mut base, mut ours, mut shared) = (base.clone(), ours.clone(), shared.clone());
    let (renumbered, doubtful) = renumber(&base, &mut ours, &shared);
    let (version, revision) = raise(&mut base, &mut ours, &shared)?;
    one_place([&mut base, &mut ours, &mut shared]);
    let (base, shared) = (&base, &shared);
    let mut merging = Merging {
        choices,
        used: BTreeSet::new(),
        left: Vec::new(),
        named: BTreeMap::new(),
    };
    let mut spec = Map::new();
    for key in ["id", "title", "area", "status"] {
        let side = |spec: &Value| spec.get(key).cloned();
        let taken = merging.take(key, "", side(base), side(&ours), side(shared));
        spec.insert(key.to_string(), taken.unwrap_or_default());
    }
    spec.insert("version".to_string(), json!(version));
    spec.insert("revision".to_string(), json!(revision));
    for key in ["depends_on", "issues", "supersedes_issues"] {
        spec.insert(key.to_string(), both_lists(base, &ours, shared, key));
    }
    let intro = |spec: &Value| entries(spec.get("intro"));
    let merged = merging.entries("", intro(base), intro(&ours), intro(shared));
    spec.insert("intro".to_string(), json!(merged));

    let names = |spec: &Value| -> Vec<String> {
        sections(spec)
            .iter()
            .filter_map(|section| Some(section["heading"].as_str()?.to_string()))
            .collect()
    };
    let of = |spec: &Value, name: &str| {
        let found = sections(spec).iter().find(|own| own["heading"] == name);
        entries(found.and_then(|section| section.get("entries")))
    };
    let (own, theirs) = (names(&ours), names(shared));
    let mut merged = Vec::new();
    for name in in_order(&names(base), &own, &theirs) {
        let entries = merging.entries(&name, of(base, &name), of(&ours, &name), of(shared, &name));
        // A heading that a side took out goes with its last entry.
        if !entries.is_empty() || (own.contains(&name) && theirs.contains(&name)) {
            merged.push(json!({ "heading": name, "entries": entries }));
        }
    }
    spec.insert("sections".to_string(), json!(merged));

    if let Some(unknown) = choices.keys().find(|key| !merging.used.contains(*key)) {
        return Err(format!("nothing is to be chosen for `{unknown}`"));
    }
    let text = match merging.left.is_empty() {
        true => Some(format(&Value::Object(spec))?),
        false => None,
    };
    Ok(Merged {
        text,
        left: merging.left,
        renumbered,
        doubtful,
        version,
        revision,
    })
}

/// Puts each rule under one heading in all three, the one a side moved it to,
/// so that a move here and a change there are about one entry.
fn one_place(three: [&mut Value; 3]) {
    let places = three.each_ref().map(|spec| {
        let mut places: BTreeMap<String, Option<String>> = BTreeMap::new();
        for section in sections(spec) {
            for entry in entries(section.get("entries")) {
                if let Some(id) = entry.get("id").and_then(Value::as_str) {
                    let twice = places.contains_key(id);
                    let heading = section["heading"].as_str().unwrap_or_default();
                    places.insert(id.to_string(), (!twice).then(|| heading.to_string()));
                }
            }
        }
        places
    });
    let [base, ours, shared] = &places;
    let to: BTreeMap<&String, &String> = ours
        .iter()
        .filter_map(|(id, own)| {
            let (own, there) = (own.as_ref()?, shared.get(id)?.as_ref()?);
            let start = match base.get(id) {
                Some(place) => place.as_ref()?,
                None => own,
            };
            Some((id, if there == start { own } else { there }))
        })
        .collect();
    for (spec, places) in three.into_iter().zip(&places) {
        let Some(sections) = spec.get_mut("sections").and_then(Value::as_array_mut) else {
            continue;
        };
        for (&id, &heading) in &to {
            if places
                .get(id)
                .is_none_or(|place| place.as_ref() == Some(heading))
            {
                continue;
            }
            let entry = sections.iter_mut().find_map(|section| {
                let list = section.get_mut("entries")?.as_array_mut()?;
                let at = list.iter().position(|entry| entry["id"] == id.as_str())?;
                Some(list.remove(at))
            });
            let list = sections
                .iter_mut()
                .find(|section| section["heading"] == heading.as_str())
                .and_then(|section| section.get_mut("entries")?.as_array_mut());
            match list {
                Some(list) => list.extend(entry),
                None => sections.push(json!({ "heading": heading, "entries": [entry] })),
            }
        }
    }
}

struct Merging<'a> {
    choices: &'a BTreeMap<String, Choice>,
    used: BTreeSet<String>,
    left: Vec<Left>,
    /// How many entries without a number have a name, so that each is chosen
    /// on its own: tables often begin with the same line.
    named: BTreeMap<String, usize>,
}

impl Merging<'_> {
    /// The one of the three that stands; `None` when the entry is gone.
    fn take(
        &mut self,
        key: &str,
        heading: &str,
        base: Option<Value>,
        ours: Option<Value>,
        shared: Option<Value>,
    ) -> Option<Value> {
        if ours == shared || ours == base {
            return shared;
        }
        if shared == base {
            return ours;
        }
        if let Some(choice) = self.choices.get(key) {
            self.used.insert(key.to_string());
            return match choice {
                Choice::Ours => ours,
                Choice::Shared => shared,
                Choice::Text(text) => match beside_the_text(base, ours, shared) {
                    Some(Value::Object(mut entry)) => {
                        let place = ["text", "item", "group"]
                            .into_iter()
                            .find(|place| entry.contains_key(*place))
                            .unwrap_or("text");
                        entry.insert(place.to_string(), json!(text));
                        Some(Value::Object(entry))
                    }
                    _ => Some(json!(text)),
                },
            };
        }
        self.left.push(Left {
            key: key.to_string(),
            heading: heading.to_string(),
            base,
            ours,
            shared: shared.clone(),
        });
        shared
    }

    fn entries(
        &mut self,
        heading: &str,
        base: Vec<Value>,
        ours: Vec<Value>,
        shared: Vec<Value>,
    ) -> Vec<Value> {
        let base = keyed(base);
        let ours = follow(&base, keyed(ours));
        let shared = follow(&base, keyed(shared));
        let names = |side: &[(String, Value)]| -> Vec<String> {
            side.iter().map(|(key, _)| key.clone()).collect()
        };
        let of = |side: &[(String, Value)], key: &str| {
            let found = side.iter().find(|(own, _)| own == key);
            found.map(|(_, entry)| entry.clone())
        };
        in_order(&names(&base), &names(&ours), &names(&shared))
            .iter()
            .filter_map(|key| {
                let named = match key.strip_prefix(UNNUMBERED) {
                    Some(text) => {
                        let name = format!("{heading}: {}", start(text));
                        let count = self.named.entry(name.clone()).or_default();
                        *count += 1;
                        match *count {
                            1 => name,
                            count => format!("{name} ({count})"),
                        }
                    }
                    None => key.clone(),
                };
                let mut three = [of(&base, key), of(&ours, key), of(&shared, key)];
                both_bindings(&mut three);
                let [base, ours, shared] = three;
                self.take(&named, heading, base, ours, shared)
            })
            .collect()
    }
}

/// What an entry says beside its text, from the side that changed it, so that a
/// text chosen for a rule does not bring one back that a side retired.
fn beside_the_text(
    base: Option<Value>,
    ours: Option<Value>,
    shared: Option<Value>,
) -> Option<Value> {
    let (Some(Value::Object(ours)), Some(Value::Object(shared))) = (&ours, &shared) else {
        return ours.or(shared);
    };
    let base = base.unwrap_or_default();
    let keys: BTreeSet<&String> = ours.keys().chain(shared.keys()).collect();
    let taken = keys.into_iter().filter_map(|key| {
        let side = match ours.get(key) == base.get(key) {
            true => shared,
            false => ours,
        };
        Some((key.clone(), side.get(key)?.clone()))
    });
    Some(Value::Object(taken.collect()))
}

/// How the key of an entry without a number begins.
const UNNUMBERED: &str = "\u{0}";

/// The first words of a text, to name it by.
fn start(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    line.chars().take(40).collect()
}

fn sections(spec: &Value) -> &[Value] {
    spec.get("sections")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The entries of a list, each text in one piece, so that two ways to split
/// one text are the same text.
fn entries(list: Option<&Value>) -> Vec<Value> {
    let list = list.and_then(Value::as_array);
    let whole = |entry: &Value| {
        let mut entry = entry.clone();
        for key in ["text", "item"] {
            if let Some(text) = joined(entry.get(key)) {
                entry[key] = json!(text);
            }
        }
        entry
    };
    list.into_iter().flatten().map(whole).collect()
}

fn unnumbered(entry: &Value) -> Option<&str> {
    let kind = ["item", "group", "text"]
        .into_iter()
        .find(|kind| entry.get(kind).is_some())?;
    let own = entry.get("id").is_some() || entry.get("version").is_some();
    (!own).then(|| entry[kind].as_str())?
}

/// Each entry with what it is known by: the number of a rule, the version of a
/// line of the history, or its words.
fn keyed(list: Vec<Value>) -> Vec<(String, Value)> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    list.into_iter()
        .map(|entry| {
            let mut key = if let Some(id) = entry.get("id").and_then(Value::as_str) {
                id.to_string()
            } else if let Some(version) = entry.get("version") {
                match entry.get("revision") {
                    Some(revision) => format!("v{version} r{revision}"),
                    None => format!("v{version}"),
                }
            } else {
                format!("{UNNUMBERED}{}", unnumbered(&entry).unwrap_or_default())
            };
            let count = seen.entry(key.clone()).or_default();
            *count += 1;
            if *count > 1 {
                key.push_str(&format!(" ({count})"));
            }
            (key, entry)
        })
        .collect()
}

/// Gives an entry without a number whose words changed the key it had in
/// `base`, so that the change is seen as one and not as a line lost and a line
/// won.
fn follow(base: &[(String, Value)], side: Vec<(String, Value)>) -> Vec<(String, Value)> {
    let own: BTreeSet<&str> = side.iter().map(|(key, _)| key.as_str()).collect();
    let before: BTreeSet<&str> = base.iter().map(|(key, _)| key.as_str()).collect();
    let mut gone: Vec<&(String, Value)> = base
        .iter()
        .filter(|(key, entry)| !own.contains(key.as_str()) && unnumbered(entry).is_some())
        .collect();
    let keys: Vec<String> =
        side.iter()
            .map(|(key, entry)| {
                let words = unnumbered(entry).filter(|_| !before.contains(key.as_str()));
                let nearest = words.and_then(|words| {
                    let near = gone.iter().enumerate().map(|(at, (_, old))| {
                        (at, alike(words, unnumbered(old).unwrap_or_default()))
                    });
                    near.max_by(|a, b| a.1.total_cmp(&b.1))
                        .filter(|(_, alike)| *alike >= 0.5)
                });
                match nearest {
                    Some((at, _)) => gone.remove(at).0.clone(),
                    None => key.clone(),
                }
            })
            .collect();
    keys.into_iter()
        .zip(side)
        .map(|(key, (_, entry))| (key, entry))
        .collect()
}

/// How much two texts share, by their pairs of letters: 0 nothing, 1 all.
fn alike(a: &str, b: &str) -> f64 {
    let pairs =
        |text: &str| -> BTreeSet<(char, char)> { text.chars().zip(text.chars().skip(1)).collect() };
    let (a, b) = (pairs(a), pairs(b));
    let both = a.intersection(&b).count();
    (2 * both) as f64 / (a.len() + b.len()).max(1) as f64
}

/// Every key of both sides in one order: that of the shared branch, with what
/// the branch added behind the entry it stands behind there.
fn in_order(base: &[String], ours: &[String], shared: &[String]) -> Vec<String> {
    let common = |side: &[String], other: &[String]| -> Vec<String> {
        let kept = side.iter().filter(|key| other.contains(key));
        kept.cloned().collect()
    };
    // The order of the branch counts when only the branch changed it.
    let moved = |side: &[String]| common(side, base) != common(base, side);
    let (first, second) = match moved(ours) && !moved(shared) {
        true => (ours, shared),
        false => (shared, ours),
    };
    let known: BTreeSet<&String> = base.iter().collect();
    let mut order = first.to_vec();
    let mut before: Option<&String> = None;
    let mut anchored = false;
    for key in second {
        if !order.contains(key) {
            let mut at = match before.and_then(|before| order.iter().position(|own| own == before))
            {
                Some(at) => at + 1,
                None => 0,
            };
            // Behind what the shared branch added at the same place.
            while anchored && order.get(at).is_some_and(|next| !known.contains(next)) {
                at += 1;
            }
            order.insert(at, key.clone());
        }
        anchored |= known.contains(key);
        before = Some(key);
    }
    order
}

/// Brings the files a rule is bound to together, so that only the rule itself
/// can be in the way of each other.
fn both_bindings(three: &mut [Option<Value>; 3]) {
    let [base, Some(ours), Some(shared)] = &*three else {
        return;
    };
    let none = json!({});
    let base = base.as_ref().unwrap_or(&none);
    let merged = ["impl", "verify"].map(|key| (key, both_lists(base, ours, shared, key)));
    for entry in three.iter_mut().flatten().filter_map(Value::as_object_mut) {
        for (key, files) in &merged {
            entry.remove(*key);
            if *files != json!([]) {
                entry.insert(key.to_string(), files.clone());
            }
        }
    }
}

fn both_lists(base: &Value, ours: &Value, shared: &Value, key: &str) -> Value {
    let of = |spec: &Value| {
        let list = spec.get(key).and_then(Value::as_array);
        list.cloned().unwrap_or_default()
    };
    let (base, ours, shared) = (of(base), of(ours), of(shared));
    let mut merged: Vec<Value> = shared
        .iter()
        .filter(|item| ours.contains(item) || !base.contains(item))
        .cloned()
        .collect();
    for item in ours {
        if !base.contains(&item) && !merged.contains(&item) {
            merged.push(item);
        }
    }
    json!(merged)
}

fn number(spec: &Value, key: &str) -> Result<u64, String> {
    spec.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("\"{key}\" is not a whole number"))
}

/// Puts the versions the branch wrote above those of the shared branch, in the
/// header and in the history. The version and the revision of the result.
fn raise(base: &mut Value, ours: &mut Value, shared: &Value) -> Result<(u64, u64), String> {
    let of = |spec: &Value| Ok::<_, String>((number(spec, "version")?, number(spec, "revision")?));
    let (start, own, theirs) = (of(base)?, of(ours)?, of(shared)?);
    // A line that the shared branch has is one of its own, whatever version it
    // stands under elsewhere.
    let mut landed: BTreeMap<String, Option<(u64, u64)>> = BTreeMap::new();
    for (at, text) in history(shared) {
        let twice = landed.contains_key(&text);
        landed.insert(text, (!twice).then_some(at));
    }
    let known: BTreeSet<String> = history(base).into_iter().map(|(_, text)| text).collect();
    let (new, old): (Vec<_>, Vec<_>) = history(ours)
        .into_iter()
        .filter(|(at, _)| *at > start)
        .partition(|(_, text)| !landed.contains_key(text) && !known.contains(text));
    let mut given: BTreeMap<String, (u64, u64)> = landed
        .into_iter()
        .filter_map(|(text, at)| Some((text, at?)))
        .collect();
    let mut result = own.max(theirs);
    if own > start && theirs > start && !new.is_empty() {
        let taken: BTreeSet<u64> = old.iter().map(|(at, _)| at.0).collect();
        let (mut last, mut before) = (theirs, None);
        let new: BTreeMap<(u64, u64), String> = new.into_iter().collect();
        for (at, text) in new {
            // A later line of a version is a revision, the first one a version.
            let same =
                at.0 == start.0 || before == Some(at.0) || (at.1 > 1 && taken.contains(&at.0));
            last = match same {
                true => (last.0, last.1 + 1),
                false => (last.0 + 1, 1),
            };
            before = Some(at.0);
            given.insert(text, last);
        }
        result = last;
    }
    write_versions(base, &given);
    write_versions(ours, &given);
    Ok(result)
}

/// Writes the version each line of the history, by its text, is to stand under.
fn write_versions(spec: &mut Value, given: &BTreeMap<String, (u64, u64)>) {
    let lists = spec.get_mut("sections").and_then(Value::as_array_mut);
    for section in lists.into_iter().flatten() {
        let entries = section.get_mut("entries").and_then(Value::as_array_mut);
        for entry in entries.into_iter().flatten() {
            if entry.get("version").is_none() {
                continue;
            }
            let text = joined(entry.get("text")).unwrap_or_default();
            if let Some((version, revision)) = given.get(&text) {
                entry["version"] = json!(version);
                if entry.get("revision").is_some() || *revision != 1 {
                    entry["revision"] = json!(revision);
                }
            }
        }
    }
}

/// The version and the revision a line of the history is about.
fn version_of(entry: &Value) -> Option<(u64, u64)> {
    let revision = entry.get("revision").and_then(Value::as_u64);
    Some((entry.get("version")?.as_u64()?, revision.unwrap_or(1)))
}

/// The lines of the history, each with its text.
fn history(spec: &Value) -> Vec<((u64, u64), String)> {
    let lists = sections(spec).iter().map(|section| section.get("entries"));
    lists
        .flat_map(entries)
        .filter_map(|entry| Some((version_of(&entry)?, entry["text"].as_str()?.to_string())))
        .collect()
}

/// The rules of a specification by number.
pub(crate) fn rules(spec: &Value) -> BTreeMap<String, Value> {
    let lists = sections(spec).iter().map(|section| section.get("entries"));
    lists
        .chain([spec.get("intro")])
        .flat_map(entries)
        .filter_map(|entry| Some((entry.get("id")?.as_str()?.to_string(), entry)))
        .collect()
}

/// `FR-012` as `FR-`, 12 and the 3 digits it is written with.
fn split(id: &str) -> Option<(&str, u64, usize)> {
    let at = id.rfind(|c: char| !c.is_ascii_digit())? + 1;
    let (kind, digits) = id.split_at(at);
    Some((kind, digits.parse().ok()?, digits.len()))
}

/// The first number of a kind, `FR-`, that no rule among `used` has or had.
pub(crate) fn next_number<'a>(kind: &str, used: impl Iterator<Item = &'a String>) -> String {
    let own = used
        .filter_map(|id| split(id))
        .filter(|(own, ..)| *own == kind);
    let (last, digits) = own.fold((0, 3), |(last, digits), (_, number, width)| {
        match number > last {
            true => (number, width),
            false => (last, digits),
        }
    });
    format!("{kind}{:0digits$}", last + 1)
}

/// Gives each new rule of the branch whose number the shared branch took
/// meanwhile the next free one, also where the branch names it. One that the
/// shared branch has under another number gets that number.
///
/// Only what the branch wrote can mean its new rules: in an entry that stands
/// as in `base` the same number is one of another specification.
fn renumber(
    base: &Value,
    ours: &mut Value,
    shared: &Value,
) -> (BTreeMap<String, String>, Vec<String>) {
    let (before, own, theirs) = (rules(base), rules(ours), rules(shared));
    let mut used: BTreeSet<String> = before.keys().chain(own.keys()).cloned().collect();
    used.extend(theirs.keys().cloned());
    let mut given = BTreeMap::new();
    let mut landed: BTreeMap<String, &String> = theirs
        .iter()
        .filter(|(id, _)| !before.contains_key(*id) && !own.contains_key(*id))
        .filter_map(|(id, rule)| Some((unnamed(id, rule)?, id)))
        .collect();
    for (id, rule) in &own {
        if before.contains_key(id) || theirs.get(id) == Some(rule) {
            continue;
        }
        if let Some(there) = unnamed(id, rule).and_then(|words| landed.remove(&words)) {
            given.insert(id.clone(), there.clone());
        } else if theirs.get(id).is_none_or(|there| one_rule(rule, there)) {
            continue;
        } else if let Some((kind, ..)) = split(id) {
            let free = next_number(kind, used.iter());
            used.insert(free.clone());
            given.insert(id.clone(), free);
        }
    }
    let mut doubtful = Vec::new();
    if !given.is_empty() {
        let own = ours["id"].as_str().unwrap_or_default().to_string();
        let of = |spec: &Value| {
            let lists = sections(spec).iter().map(|section| section.get("entries"));
            lists.chain([spec.get("intro")]).flat_map(entries).collect()
        };
        let before: Vec<Value> = of(base);
        let mut lists: Vec<&mut Value> = Vec::new();
        if let Some(spec) = ours.as_object_mut() {
            for (key, value) in spec.iter_mut() {
                match key.as_str() {
                    "intro" => lists.push(value),
                    "sections" => lists.extend(
                        value
                            .as_array_mut()
                            .into_iter()
                            .flatten()
                            .filter_map(|section| section.get_mut("entries")),
                    ),
                    _ => {}
                }
            }
        }
        for list in lists {
            for entry in list.as_array_mut().into_iter().flatten() {
                let whole = entries(Some(&json!([entry])));
                if !before.contains(&whole[0]) {
                    // In one piece, so that a name and its number are together.
                    *entry = whole[0].clone();
                    rename(entry, &own, &given, &mut doubtful);
                }
            }
        }
    }
    (given, doubtful)
}

/// Whether two new rules with one number are one rule that a side changed
/// after it reached the other, and not two rules.
fn one_rule(ours: &Value, shared: &Value) -> bool {
    let text = |rule: &Value| joined(rule.get("text")).unwrap_or_default();
    alike(&text(ours), &text(shared)) >= 0.6
}

/// The kind of a rule and its text, with every number in it left out.
fn unnamed(id: &str, rule: &Value) -> Option<String> {
    let (kind, ..) = split(id)?;
    let text = rule.get("text")?.as_str()?;
    let words = text.replace(|c: char| c.is_ascii_digit(), "");
    (words.chars().count() >= 10).then(|| format!("{kind} {words}"))
}

fn rename(
    value: &mut Value,
    own: &str,
    given: &BTreeMap<String, String>,
    doubtful: &mut Vec<String>,
) {
    match value {
        Value::String(text) => *text = renamed(text, own, given, doubtful),
        Value::Array(items) => {
            for item in items {
                rename(item, own, given, doubtful);
            }
        }
        Value::Object(map) => {
            // The files a rule is bound to are no text that names rules.
            let texts = map
                .iter_mut()
                .filter(|(key, _)| !matches!(key.as_str(), "impl" | "verify"));
            for (_, item) in texts {
                rename(item, own, given, doubtful);
            }
        }
        _ => {}
    }
}

/// A text with each number of `given` changed, all at once. A number behind
/// the name of another specification stays, and is told in `doubtful`.
fn renamed(
    text: &str,
    own: &str,
    given: &BTreeMap<String, String>,
    doubtful: &mut Vec<String>,
) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/');
    let mut out = String::new();
    let mut rest = text;
    let mut other = false;
    while let Some(first) = rest.chars().next() {
        let end = rest
            .find(|c: char| part(c) != part(first))
            .unwrap_or(rest.len());
        let (word, more) = rest.split_at(end);
        if part(first) {
            // `FR-001/FR-002` and `FR-001.` name numbers too.
            for piece in word.split_inclusive(['/', '.']) {
                let id = piece.trim_end_matches(['/', '.']);
                // `other-spec/FR-001` is in one word.
                other |= is_name(id) && id != own;
                match given.get(id) {
                    Some(new) if !other => {
                        out.push_str(new);
                        out.push_str(&piece[id.len()..]);
                    }
                    found => {
                        if found.is_some() {
                            let shown = out.chars().count().saturating_sub(30);
                            let before: String = out.chars().skip(shown).collect();
                            doubtful.push(format!("{before}{id}"));
                        }
                        out.push_str(piece);
                    }
                }
            }
            let same = id_of_path(word).unwrap_or(word) == own;
            let numbers = word.split(['/', '.']).any(|id| split(id).is_some());
            other = !same && (is_name(word) || (other && numbers));
        } else {
            out.push_str(word);
            // `other-spec の FR-001、FR-002` goes on over what joins them.
            other = other && word.chars().all(|c| " ,、〜`・の（()「」*".contains(c));
        }
        rest = more;
    }
    out
}

/// Whether a word may be the name of a specification.
fn is_name(word: &str) -> bool {
    word.contains('-') && word.contains(|c: char| c.is_ascii_lowercase())
}
