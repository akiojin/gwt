//! Compares what the old and the new gwt answer for the same input, before the
//! new answer is used (spec `compare-results`).
//!
//! A difference is either one that was decided beforehand, with its reason, or
//! one that has to be explained. Nothing is left out silently.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;

/// What to know about the answers before comparing them.
///
/// Paths name fields from the top, separated by `/`. `*` stands for any one
/// field or list item.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    lists: Vec<(Vec<String>, List)>,
    maps: Vec<Vec<String>>,
    intended: Vec<(Vec<String>, String)>,
}

#[derive(Debug, Clone)]
struct List {
    key: String,
    ordered: bool,
}

fn split(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn fits(pattern: &[String], path: &[Step]) -> bool {
    pattern.len() == path.len()
        && pattern
            .iter()
            .zip(path)
            .all(|(wanted, step)| wanted == "*" || *wanted == step.name)
}

impl Rules {
    pub fn new() -> Self {
        Self::default()
    }

    /// The items of this list belong together by the field `key`, wherever they
    /// stand. Their order is not compared.
    #[must_use]
    pub fn matched_by(self, list: &str, key: &str) -> Self {
        self.list(list, key, false)
    }

    /// Like [`Rules::matched_by`], and the order of the items counts too.
    #[must_use]
    pub fn matched_by_in_order(self, list: &str, key: &str) -> Self {
        self.list(list, key, true)
    }

    fn list(mut self, list: &str, key: &str, ordered: bool) -> Self {
        let key = key.to_owned();
        self.lists.push((split(list), List { key, ordered }));
        self
    }

    /// The names of the fields here are content, such as numbers or folders, and
    /// not part of the form of the answer. They are left out where a [`Report`]
    /// is shown.
    #[must_use]
    pub fn named_by_content(mut self, object: &str) -> Self {
        self.maps.push(split(object));
        self
    }

    /// Differences here, and below here, were decided on. `why` names the
    /// decision.
    #[must_use]
    pub fn intended(mut self, path: &str, why: &str) -> Self {
        self.intended.push((split(path), why.to_owned()));
        self
    }
}

/// One step down into an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    name: String,
    /// The name comes from the content (a list position or the key of an item),
    /// not from the form of the answer.
    from_content: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    OnlyOld(Value),
    OnlyNew(Value),
    Changed(Value, Value),
    /// The same items stand in another order. The keys, as the two list them.
    Order(Vec<String>, Vec<String>),
    /// Items cannot be matched: a key is missing or stands there twice.
    NoMatch,
}

impl What {
    fn name(&self) -> &'static str {
        match self {
            Self::OnlyOld(_) => "only in the old answer",
            Self::OnlyNew(_) => "only in the new answer",
            Self::Changed(..) => "different",
            Self::Order(..) => "in another order",
            Self::NoMatch => "with items that cannot be matched",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    steps: Vec<Step>,
    pub what: What,
}

impl Difference {
    /// Where it is, with the keys of the items on the way.
    pub fn path(&self) -> String {
        self.join(|step| &step.name)
    }

    /// Where it is, without anything that comes from the content.
    pub fn place(&self) -> String {
        self.join(|step| if step.from_content { "*" } else { &step.name })
    }

    fn join<'a>(&'a self, name: impl Fn(&'a Step) -> &'a str) -> String {
        self.steps.iter().map(name).collect::<Vec<_>>().join("/")
    }
}

/// What came out of one comparison, or of several added together.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// Single values that were looked at in both answers.
    pub compared: usize,
    pub unexplained: Vec<Difference>,
    /// How many differences each decision explains. A decision that explains
    /// none stays in here with 0: it may be out of date, or never tried.
    pub intended: BTreeMap<String, usize>,
}

impl Report {
    pub fn add(&mut self, other: Report) {
        self.compared += other.compared;
        self.unexplained.extend(other.unexplained);
        for (why, count) in other.intended {
            *self.intended.entry(why).or_default() += count;
        }
    }

    /// Whether the new answer may be used in place of the old one. An answer
    /// with nothing in it shows nothing.
    pub fn agrees(&self) -> bool {
        self.compared > 0 && self.unexplained.is_empty()
    }
}

/// Counts and places only, without content of the answers, as long as every
/// object that is named by content is in the [`Rules`].
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} values compared, {} differences unexplained",
            self.compared,
            self.unexplained.len()
        )?;
        let mut places: BTreeMap<(String, &str), usize> = BTreeMap::new();
        for difference in &self.unexplained {
            let place = (difference.place(), difference.what.name());
            *places.entry(place).or_default() += 1;
        }
        for ((place, what), count) in places {
            writeln!(f, "- {place}: {count} {what}")?;
        }
        for (why, count) in &self.intended {
            writeln!(f, "- intended ({why}): {count}")?;
        }
        Ok(())
    }
}

pub fn compare(old: &Value, new: &Value, rules: &Rules) -> Report {
    let mut run = Run {
        rules,
        path: Vec::new(),
        report: Report {
            intended: rules
                .intended
                .iter()
                .map(|(_, why)| (why.clone(), 0))
                .collect(),
            ..Report::default()
        },
    };
    run.compare(Some(old), Some(new));
    run.report
}

struct Run<'a> {
    rules: &'a Rules,
    path: Vec<Step>,
    report: Report,
}

/// Single values in an answer. An empty list or object says something too.
fn values(value: &Value) -> usize {
    match value {
        Value::Array(items) if !items.is_empty() => items.iter().map(values).sum(),
        Value::Object(fields) if !fields.is_empty() => fields.values().map(values).sum(),
        _ => 1,
    }
}

impl Run<'_> {
    fn below(&mut self, name: &str, from_content: bool, old: Option<&Value>, new: Option<&Value>) {
        self.path.push(Step {
            name: name.to_owned(),
            from_content,
        });
        self.compare(old, new);
        self.path.pop();
    }

    fn compare(&mut self, old: Option<&Value>, new: Option<&Value>) {
        match (old, new) {
            (Some(old), Some(new)) if old == new => self.report.compared += values(old),
            (Some(Value::Object(old)), Some(Value::Object(new))) => {
                let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
                let from_content = self.rules.maps.iter().any(|map| fits(map, &self.path));
                for name in names {
                    self.below(name, from_content, old.get(name), new.get(name));
                }
            }
            (Some(Value::Array(old)), Some(Value::Array(new))) => self.compare_lists(old, new),
            (Some(old), Some(new)) => {
                self.report.compared += 1;
                self.found(What::Changed(old.clone(), new.clone()));
            }
            (Some(old), None) => self.found(What::OnlyOld(old.clone())),
            (None, Some(new)) => self.found(What::OnlyNew(new.clone())),
            (None, None) => {}
        }
    }

    fn compare_lists<'a>(&mut self, old: &'a [Value], new: &'a [Value]) {
        let list = self
            .rules
            .lists
            .iter()
            .find(|(pattern, _)| fits(pattern, &self.path));
        let Some((_, list)) = list else {
            for index in 0..old.len().max(new.len()) {
                self.below(&index.to_string(), true, old.get(index), new.get(index));
            }
            return;
        };
        let (Some(old), Some(new)) = (keyed(old, &list.key), keyed(new, &list.key)) else {
            self.found(What::NoMatch);
            return;
        };
        let by_key = |items: &[(String, &'a Value)]| -> BTreeMap<String, &'a Value> {
            items.iter().cloned().collect()
        };
        let (all_old, all_new) = (by_key(&old), by_key(&new));
        for (key, item) in &old {
            self.below(key, true, Some(item), all_new.get(key).copied());
        }
        for (key, item) in &new {
            if !all_old.contains_key(key) {
                self.below(key, true, None, Some(item));
            }
        }
        if list.ordered {
            let in_both = |items: &[(String, &Value)], others: &BTreeMap<String, &Value>| {
                let keys = items.iter().map(|(key, _)| key.clone());
                keys.filter(|key| others.contains_key(key))
                    .collect::<Vec<_>>()
            };
            let (old, new) = (in_both(&old, &all_new), in_both(&new, &all_old));
            if old != new {
                self.found(What::Order(old, new));
            }
        }
    }

    fn found(&mut self, what: What) {
        let why = self
            .rules
            .intended
            .iter()
            .find(|(pattern, _)| {
                self.path
                    .get(..pattern.len())
                    .is_some_and(|start| fits(pattern, start))
            })
            .map(|(_, why)| why);
        match why {
            Some(why) => *self.report.intended.entry(why.clone()).or_default() += 1,
            None => self.report.unexplained.push(Difference {
                steps: self.path.clone(),
                what,
            }),
        }
    }
}

/// The items with their keys, or nothing if a key is missing or not unique.
fn keyed<'a>(items: &'a [Value], key: &str) -> Option<Vec<(String, &'a Value)>> {
    let mut seen = BTreeSet::new();
    items
        .iter()
        .map(|item| {
            let key = match item.get(key)? {
                Value::String(key) => key.clone(),
                Value::Number(key) => key.to_string(),
                _ => return None,
            };
            seen.insert(key.clone()).then_some((key, item))
        })
        .collect()
}
