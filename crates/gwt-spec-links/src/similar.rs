//! How near two specifications are, by the words they use (spec-management
//! FR-046).
//!
//! No model and no index: the check has to give one answer on every machine,
//! in the pull request check too. Letters count as words, and Japanese text
//! counts as pairs of characters, because it has no spaces.

use std::collections::{BTreeMap, BTreeSet};

use crate::spec::{prose, Spec};

/// The score from which a specification counts as similar. Measured on the
/// specifications of gwt and on the duplicates it had: see the pull request.
pub const SIMILAR: f64 = 0.38;

#[derive(Debug, Clone, PartialEq)]
pub struct Similar {
    pub id: String,
    pub title: String,
    pub path: String,
    /// 0 to 2: the likeness of title and purpose, plus that of the whole text.
    pub score: f64,
}

type Counts = BTreeMap<String, u32>;
type Weights = BTreeMap<String, f64>;

/// Specifications that can be compared with a text.
#[derive(Debug, Default)]
pub struct Corpus {
    specs: Vec<(Spec, Weights, Weights)>,
    head: Frequencies,
    body: Frequencies,
}

#[derive(Debug, Default)]
struct Frequencies {
    documents: f64,
    containing: BTreeMap<String, f64>,
}

impl Frequencies {
    fn of<'a>(documents: impl Iterator<Item = &'a Counts>) -> Self {
        let mut all = Self::default();
        for counts in documents {
            all.documents += 1.0;
            for word in counts.keys() {
                *all.containing.entry(word.clone()).or_default() += 1.0;
            }
        }
        all
    }

    fn weigh(&self, counts: &Counts) -> Weights {
        let mut weights: Weights = counts
            .iter()
            .map(|(word, count)| {
                let containing = self.containing.get(word).copied().unwrap_or_default();
                // Never zero: a small project shares most of its words.
                let rare = (1.0 + self.documents / containing.max(1.0)).ln();
                (word.clone(), (1.0 + f64::from(*count).ln()) * rare)
            })
            .collect();
        let length = weights.values().map(|w| w * w).sum::<f64>().sqrt();
        if length > 0.0 {
            weights.values_mut().for_each(|weight| *weight /= length);
        }
        weights
    }
}

impl Corpus {
    /// The current specifications of `files`, each with its text.
    pub fn new<'a>(files: impl IntoIterator<Item = (&'a Spec, &'a str)>) -> Self {
        let read: Vec<(Spec, Counts, Counts)> = files
            .into_iter()
            .filter(|(spec, _)| spec.current)
            .map(|(spec, text)| (spec.clone(), count(&head(text)), count(&whole(text))))
            .collect();
        let heads = Frequencies::of(read.iter().map(|(_, head, _)| head));
        let bodies = Frequencies::of(read.iter().map(|(_, _, body)| body));
        Self {
            specs: read
                .into_iter()
                .map(|(spec, head, body)| (spec, heads.weigh(&head), bodies.weigh(&body)))
                .collect(),
            head: heads,
            body: bodies,
        }
    }

    /// The specifications nearest to a text, best first. A text is a
    /// specification file, or a title on the first line and a body.
    pub fn nearest(&self, text: &str, except: &str, limit: usize) -> Vec<Similar> {
        let head_weights = self.head.weigh(&count(&head(text)));
        let body_weights = self.body.weigh(&count(&whole(text)));
        let mut scored: Vec<Similar> = self
            .specs
            .iter()
            .filter(|(spec, _, _)| spec.id != except)
            .map(|(spec, head, body)| Similar {
                id: spec.id.clone(),
                title: spec.title.clone(),
                path: spec.path.clone(),
                score: likeness(&head_weights, head) + likeness(&body_weights, body),
            })
            .collect();
        scored.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        scored.truncate(limit);
        scored
    }

    /// The similar specifications a new one says nothing about. Naming one is
    /// enough: the new file then says where its part ends (対象外, 依存仕様).
    pub fn unexplained(&self, text: &str, except: &str) -> Vec<Similar> {
        let named: BTreeSet<&str> = text
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .collect();
        self.nearest(text, except, 3)
            .into_iter()
            .filter(|similar| similar.score >= SIMILAR && !named.contains(similar.id.as_str()))
            .collect()
    }
}

fn likeness(a: &Weights, b: &Weights) -> f64 {
    a.iter()
        .filter_map(|(word, weight)| Some(weight * b.get(word)?))
        .sum()
}

fn split(text: &str) -> (String, &str) {
    let front = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"));
    match front {
        Some((fields, body)) => {
            let title = fields
                .lines()
                .find_map(|line| line.strip_prefix("title:"))
                .unwrap_or_default();
            (title.trim().to_string(), body)
        }
        None => {
            let (title, body) = text.split_once('\n').unwrap_or((text, ""));
            (title.trim_start_matches('#').trim().to_string(), body)
        }
    }
}

/// The title, counted three times, and the first section, which says what the
/// specification is for.
fn head(text: &str) -> String {
    let (title, body) = split(text);
    let mut head = format!("{title}\n{title}\n{title}\n");
    let mut inside = !body.lines().any(|line| line.starts_with("## "));
    let mut length = 0;
    for line in prose(body) {
        if line.starts_with("## ") {
            if inside {
                break;
            }
            inside = true;
            continue;
        }
        if inside && length < 1500 {
            head.push_str(line);
            head.push('\n');
            length += line.chars().count();
        }
    }
    head
}

/// Everything but the code blocks and the history.
fn whole(text: &str) -> String {
    let (title, body) = split(text);
    let mut kept = title;
    for line in prose(body) {
        if line.starts_with("## 変更履歴") || line.eq_ignore_ascii_case("## change history") {
            break;
        }
        // Every specification has the same headings.
        if !line.starts_with('#') {
            kept.push('\n');
            kept.push_str(line);
        }
    }
    kept
}

fn count(text: &str) -> Counts {
    let mut counts = Counts::new();
    let mut add = |word: String| *counts.entry(word).or_default() += 1;
    let text = text.to_lowercase();
    let mut word = String::new();
    let mut last: Option<char> = None;
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphanumeric() || (matches!(c, '-' | '_') && !word.is_empty()) {
            word.push(c);
        } else if !word.is_empty() {
            let letters = word.starts_with(|c: char| c.is_ascii_alphabetic());
            if word.len() >= 3 && letters {
                add(std::mem::take(&mut word));
            }
            word.clear();
        }
        let japanese = is_japanese(c);
        if let (Some(before), true) = (last, japanese) {
            // Two hiragana are grammar, not a subject.
            if !(is_hiragana(before) && is_hiragana(c)) {
                add([before, c].iter().collect());
            }
        }
        last = japanese.then_some(c);
    }
    counts
}

fn is_hiragana(c: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&c)
}

fn is_japanese(c: char) -> bool {
    is_hiragana(c)
        || ('\u{30a1}'..='\u{30fc}').contains(&c)
        || ('\u{4e00}'..='\u{9fff}').contains(&c)
        || c == '々'
}
