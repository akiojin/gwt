//! What a change leaves untied (spec-management FR-044 to FR-046).

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    links::{Dangling, Links, Place, Specs},
    reference::{references, says_nothing},
    similar::Similar,
    source::{role, test_lines, Role},
    spec::{self, Spec},
    spec_file::{id_of_path, spec_name, words},
    statement::Statement,
    Corpus,
};

/// How far above a changed line the comment that covers it may stand, and how
/// far below.
const ABOVE: usize = 40;
const BELOW: usize = 5;

/// One file of a change. Line numbers are from 1.
#[derive(Debug, Clone, Default)]
pub struct ChangedFile {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub removed: Vec<usize>,
    pub added: Vec<usize>,
}

impl ChangedFile {
    /// Whether the change can alter what the program does: a line of product
    /// code that is neither empty, nor a comment, nor in a test module.
    pub fn alters_product(&self) -> bool {
        let alters = |text: Option<&String>, lines: &[usize]| {
            let Some(text) = text else { return false };
            let tests = test_lines(&self.path, text);
            let all: Vec<&str> = text.lines().collect();
            lines.iter().any(|line| {
                !tests.iter().any(|test| test.contains(line))
                    && all
                        .get(line - 1)
                        .is_some_and(|text| !says_nothing(&self.path, text))
            })
        };
        role(&self.path) == Role::Product
            && (alters(self.before.as_ref(), &self.removed)
                || alters(self.after.as_ref(), &self.added))
    }
}

/// A specification that the changed lines may be under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub spec: String,
    /// Lines between the comment that names it and the nearest change.
    pub distance: usize,
    pub criteria: BTreeSet<String>,
    pub files: BTreeSet<String>,
}

/// A criterion whose words changed, and the code that names it but did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restated {
    pub spec: String,
    pub criterion: String,
    pub places: Vec<Place>,
}

#[derive(Debug, Default)]
pub struct Report {
    /// Product files the change alters.
    pub product: Vec<String>,
    /// Specification files the change alters.
    pub specs: Vec<String>,
    pub statement: Statement,
    /// Specifications the statement names that do not exist or are retired.
    pub unknown: Vec<String>,
    /// Nearest first.
    pub candidates: Vec<Candidate>,
    /// Criteria that the pull request names in a sentence instead of in the
    /// line of FR-044, of a specification that the changed code names too.
    pub named: BTreeMap<String, BTreeSet<String>>,
    pub restated: Vec<Restated>,
    pub dangling: Vec<Dangling>,
    /// New specifications, with the similar ones they do not name.
    pub similar: Vec<(String, Vec<Similar>)>,
}

impl Report {
    /// The product changes, and nothing says what that means for the
    /// specifications.
    pub fn is_untied(&self) -> bool {
        !self.product.is_empty()
            && self.specs.is_empty()
            && self.named.is_empty()
            && (self.statement.is_empty()
                || (self.statement.unchanged.is_none()
                    && self.unknown.len() == self.statement.specs.len()))
    }

    pub fn is_clean(&self) -> bool {
        !self.is_untied()
            && self.unknown.is_empty()
            && self.dangling.is_empty()
            && self.similar.is_empty()
    }
}

/// Judges a change. `named` are the criteria its text names in sentences.
/// `links` and `corpus` are those of the changed state.
pub fn judge(
    files: &[ChangedFile],
    statement: Statement,
    named: Vec<(String, String)>,
    specs: &Specs,
    links: &Links,
    corpus: &Corpus,
) -> Report {
    let mut report = Report {
        unknown: statement
            .specs
            .iter()
            .filter(|id| !specs.by_id.get(*id).is_some_and(|spec| spec.current))
            .cloned()
            .collect(),
        statement,
        ..Report::default()
    };
    let mut candidates = BTreeMap::new();
    let changed: BTreeSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
    // A specification that went from Markdown to JSON is one that changed.
    let gone: BTreeMap<&str, &ChangedFile> = files
        .iter()
        .filter(|file| id_of_path(&file.path).is_some() && file.after.is_none())
        .map(|file| (spec_name(&file.path), file))
        .collect();
    for file in files {
        if id_of_path(&file.path).is_some() {
            let other_form = gone.get(spec_name(&file.path)).copied();
            let before = file.before.as_ref().map(|_| file).or(other_form);
            judge_spec(file, before, &changed, links, corpus, &mut report);
            continue;
        }
        let new: BTreeSet<usize> = file.added.iter().copied().collect();
        report.dangling.extend(
            links
                .dangling
                .iter()
                .filter(|dangling| dangling.path == file.path && new.contains(&dangling.line))
                .cloned(),
        );
        if file.alters_product() {
            report.product.push(file.path.clone());
            find_candidates(file, specs, &mut candidates);
        }
    }
    // A text may name a specification in passing. It answers only where the
    // changed code is under that specification as well.
    for (spec, criterion) in named {
        let exists = |spec: &Spec| spec.current && spec.criteria.contains_key(&criterion);
        if candidates.contains_key(&spec) && specs.by_id.get(&spec).is_some_and(exists) {
            report.named.entry(spec).or_default().insert(criterion);
        }
    }
    report.candidates = candidates.into_values().collect();
    report
        .candidates
        .sort_by(|a, b| (a.distance, &a.spec).cmp(&(b.distance, &b.spec)));
    report
}

fn judge_spec(
    file: &ChangedFile,
    before: Option<&ChangedFile>,
    changed: &BTreeSet<&str>,
    links: &Links,
    corpus: &Corpus,
    report: &mut Report,
) {
    report.specs.push(file.path.clone());
    let text = file.after.as_deref().unwrap_or_default();
    let Some(after) = spec::parse(&file.path, text) else {
        return;
    };
    let before = before.and_then(|file| spec::parse(&file.path, file.before.as_deref()?));
    let Some(before) = before else {
        let similar = corpus.unexplained(&words(&file.path, text), &after.id);
        if !similar.is_empty() {
            report.similar.push((after.id, similar));
        }
        return;
    };
    let Some(places) = links.of_spec(&after.id) else {
        return;
    };
    for (criterion, words) in &after.criteria {
        if before
            .criteria
            .get(criterion)
            .is_none_or(|old| old == words)
        {
            continue;
        }
        let untouched: Vec<Place> = places
            .get(&Some(criterion.clone()))
            .into_iter()
            .flatten()
            .filter(|place| !changed.contains(place.path.as_str()))
            .cloned()
            .collect();
        if !untouched.is_empty() {
            report.restated.push(Restated {
                spec: after.id.clone(),
                criterion: criterion.clone(),
                places: untouched,
            });
        }
    }
}

fn find_candidates(
    file: &ChangedFile,
    specs: &Specs,
    candidates: &mut BTreeMap<String, Candidate>,
) {
    let (text, lines) = match (&file.after, &file.before) {
        (Some(after), _) if !file.added.is_empty() => (after, &file.added),
        (_, Some(before)) => (before, &file.removed),
        _ => return,
    };
    for found in named_near(specs, &file.path, text, lines) {
        match candidates.get_mut(&found.spec) {
            Some(candidate) => {
                candidate.distance = candidate.distance.min(found.distance);
                candidate.criteria.extend(found.criteria);
                candidate.files.extend(found.files);
            }
            None => {
                candidates.insert(found.spec.clone(), found);
            }
        }
    }
}

/// The current specifications that the comments near `lines` name, nearest
/// first. Where no comment stands near, or no line is given, those that the
/// file names anywhere.
pub fn named_near(specs: &Specs, path: &str, text: &str, lines: &[usize]) -> Vec<Candidate> {
    let named: Vec<(usize, &Spec, Option<String>)> = references(path, text, &specs.ids())
        .iter()
        .filter_map(|reference| {
            let (spec, criterion) = specs.resolve(reference)?;
            spec.current.then_some((reference.line, spec, criterion))
        })
        .collect();
    // Lines from the comment to the nearest change it can cover.
    let distance = |line: usize| {
        let nearest = lines.iter().filter_map(|changed| {
            if *changed >= line {
                (changed - line <= ABOVE).then_some(changed - line)
            } else {
                (line - changed <= BELOW).then_some(line - changed)
            }
        });
        nearest.min()
    };
    let any_near = named.iter().any(|(line, _, _)| distance(*line).is_some());
    let mut candidates: BTreeMap<&str, Candidate> = BTreeMap::new();
    for (line, spec, criterion) in named {
        let distance = match distance(line) {
            Some(distance) => distance,
            None if any_near => continue,
            None => usize::MAX,
        };
        let candidate = candidates.entry(&spec.id).or_insert_with(|| Candidate {
            spec: spec.id.clone(),
            distance,
            criteria: BTreeSet::new(),
            files: BTreeSet::from([path.to_string()]),
        });
        candidate.distance = candidate.distance.min(distance);
        candidate
            .criteria
            .extend(criterion.filter(|criterion| spec.criteria.contains_key(criterion)));
    }
    let mut candidates: Vec<Candidate> = candidates.into_values().collect();
    candidates.sort_by(|a, b| (a.distance, &a.spec).cmp(&(b.distance, &b.spec)));
    candidates
}
