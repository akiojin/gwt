//! The two directions between specifications and files.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    reference::{references, Reference, Subject},
    source::{self, Role},
    spec::Spec,
};

/// One place of the code that names a specification.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub path: String,
    /// `None` for a binding file entry, which names a whole file.
    pub line: Option<usize>,
    pub role: Role,
}

/// A comment that names a criterion its specification does not have.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Dangling {
    pub path: String,
    pub line: usize,
    pub spec: String,
    pub criterion: String,
}

/// The specifications of a repository, and what is known of an Issue number.
#[derive(Debug, Default)]
pub struct Specs {
    pub by_id: BTreeMap<String, Spec>,
    took_over: BTreeMap<u64, Vec<String>>,
    related: BTreeMap<u64, Vec<String>>,
}

impl Specs {
    pub fn new(specs: impl IntoIterator<Item = Spec>) -> Self {
        let mut all = Self::default();
        for spec in specs {
            for issue in &spec.supersedes_issues {
                all.took_over
                    .entry(*issue)
                    .or_default()
                    .push(spec.id.clone());
            }
            for issue in &spec.issues {
                all.related.entry(*issue).or_default().push(spec.id.clone());
            }
            all.by_id.insert(spec.id.clone(), spec);
        }
        all
    }

    pub fn ids(&self) -> BTreeSet<&str> {
        self.by_id.keys().map(String::as_str).collect()
    }

    /// The specification a reference means, and its criterion there. The
    /// numbers of an old specification Issue may have been given anew when it
    /// became a file, so only a criterion the file has is taken from one.
    pub fn resolve(&self, reference: &Reference) -> Option<(&Spec, Option<String>)> {
        let ids = match &reference.subject {
            Subject::Spec(id) => return Some((self.by_id.get(id)?, reference.criterion.clone())),
            Subject::SpecIssue(number) => self
                .took_over
                .get(number)
                .or_else(|| self.related.get(number))?,
            Subject::Issue(number) => self.took_over.get(number)?,
        };
        let specs: Vec<&Spec> = ids.iter().filter_map(|id| self.by_id.get(id)).collect();
        match &reference.criterion {
            Some(criterion) => {
                let mut having = specs
                    .iter()
                    .filter(|spec| spec.criteria.contains_key(criterion));
                match (having.next(), having.next()) {
                    (Some(spec), None) => Some((spec, Some(criterion.clone()))),
                    _ => None,
                }
            }
            None if specs.len() == 1 => Some((specs[0], None)),
            None => None,
        }
    }
}

/// What the files of a repository say about its specifications.
#[derive(Debug, Default)]
pub struct Links {
    /// Specification, then criterion (`None`: the specification as a whole).
    of_spec: BTreeMap<String, BTreeMap<Option<String>, BTreeSet<Place>>>,
    of_file: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    pub dangling: BTreeSet<Dangling>,
}

impl Links {
    /// Reads the comments of one file.
    pub fn read_file(&mut self, specs: &Specs, path: &str, text: &str) {
        let found = references(path, text, &specs.ids());
        if found.is_empty() {
            return;
        }
        let tests = source::test_lines(path, text);
        for reference in found {
            let Some((spec, criterion)) = specs.resolve(&reference) else {
                continue;
            };
            let criterion = criterion.filter(|criterion| {
                let known = spec.criteria.contains_key(criterion);
                if !known && spec.current {
                    self.dangling.insert(Dangling {
                        path: path.to_string(),
                        line: reference.line,
                        spec: spec.id.clone(),
                        criterion: criterion.clone(),
                    });
                }
                known
            });
            let test = source::role(path) == Role::Test
                || tests.iter().any(|lines| lines.contains(&reference.line));
            self.add(
                &spec.id,
                criterion.as_deref(),
                Place {
                    path: path.to_string(),
                    line: Some(reference.line),
                    role: if test { Role::Test } else { source::role(path) },
                },
            );
        }
    }

    pub fn add(&mut self, spec: &str, criterion: Option<&str>, place: Place) {
        let criteria = self
            .of_file
            .entry(place.path.clone())
            .or_default()
            .entry(spec.to_string())
            .or_default();
        criteria.extend(criterion.map(str::to_string));
        self.of_spec
            .entry(spec.to_string())
            .or_default()
            .entry(criterion.map(str::to_string))
            .or_default()
            .insert(place);
    }

    /// Where a specification is kept in the code, by criterion.
    pub fn of_spec(&self, id: &str) -> Option<&BTreeMap<Option<String>, BTreeSet<Place>>> {
        self.of_spec.get(id)
    }

    /// The specifications a file keeps, with the criteria it names.
    pub fn of_file(&self, path: &str) -> Option<&BTreeMap<String, BTreeSet<String>>> {
        self.of_file.get(path)
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.of_file.keys().map(String::as_str)
    }
}
