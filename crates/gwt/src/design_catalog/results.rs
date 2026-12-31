//! How often the design sends work back, by month (the design-phase-agent
//! specification, FR-014): reviews, implementations that stopped, and defects
//! of a kind that was there before. Reviews are counted with and without a
//! catalog, so the months before one can be compared with the months after.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::scheduler_review::{CriterionOutcome, IndependentReviewVerdict};

use super::{item_id, REVIEW_CRITERION};

const MONTHS_KEPT: usize = 24;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReviewMonth {
    /// `2026-12`.
    pub month: String,
    pub reviews: u32,
    pub sent_back: u32,
    /// The reviews that also judged the design catalog.
    #[serde(default)]
    pub design_judged: u32,
    #[serde(default)]
    pub design_sent_back: u32,
    /// The items those failures name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items: BTreeMap<String, u32>,
    /// The Issues whose implementation stopped because of the design, with the
    /// items the agent named.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stopped: BTreeMap<u64, BTreeSet<String>>,
    /// The `bug` Issues that were fixed, with the items their design names. An
    /// Issue is counted once, in the month its fix passed the review.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defects: BTreeMap<u64, BTreeSet<String>>,
    /// How many of `defects` name an item that an earlier defect named.
    #[serde(default)]
    pub defects_again: u32,
}

fn path(project_root: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root).join("design-reviews.json")
}

/// Newest last. A file that cannot be read is an error, not an empty history.
pub fn months(project_root: &Path) -> io::Result<Vec<ReviewMonth>> {
    match std::fs::read(path(project_root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Count one accepted verdict. `at` is an RFC 3339 time.
pub fn record(project_root: &Path, at: &str, passed: bool, verdict_raw: &str) -> io::Result<()> {
    change(project_root, |months| {
        add(months, at, passed, verdict_raw);
    })
}

/// Count that the implementation of an Issue stopped because of the design.
/// The same Issue is counted once a month, however often it stops.
pub fn record_stop(
    project_root: &Path,
    at: &str,
    issue: u64,
    items: impl IntoIterator<Item = String>,
) -> io::Result<()> {
    change(project_root, |months| {
        let named = month(months, at).stopped.entry(issue).or_default();
        named.extend(items);
    })
}

/// Count that a defect was fixed, with the items its design names.
pub fn record_defect(
    project_root: &Path,
    at: &str,
    issue: u64,
    items: BTreeSet<String>,
) -> io::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    change(project_root, |months| {
        if months
            .iter()
            .any(|month| month.defects.contains_key(&issue))
        {
            return;
        }
        let again = months
            .iter()
            .flat_map(|month| month.defects.values())
            .any(|earlier| !earlier.is_disjoint(&items));
        let month = month(months, at);
        month.defects.insert(issue, items);
        month.defects_again += u32::from(again);
    })
}

/// The running gwt counts reviews and an agent's own command counts a stop, so
/// one may not write over the other.
fn change(project_root: &Path, edit: impl FnOnce(&mut Vec<ReviewMonth>)) -> io::Result<()> {
    let path = path(project_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    gwt_core::operation_deadline::lock_exclusive(&lock)?;
    let mut months = months(project_root)?;
    edit(&mut months);
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&months)?)
}

fn month<'a>(months: &'a mut Vec<ReviewMonth>, at: &str) -> &'a mut ReviewMonth {
    let name = at.get(..7).unwrap_or(at);
    if months.last().is_none_or(|month| month.month != name) {
        months.push(ReviewMonth {
            month: name.to_string(),
            ..ReviewMonth::default()
        });
        let old = months.len().saturating_sub(MONTHS_KEPT);
        months.drain(..old);
    }
    months.last_mut().expect("the month was just added")
}

fn add(months: &mut Vec<ReviewMonth>, at: &str, passed: bool, verdict_raw: &str) {
    let month = month(months, at);
    month.reviews += 1;
    month.sent_back += u32::from(!passed);
    let Ok(verdict) = serde_json::from_str::<IndependentReviewVerdict>(verdict_raw.trim()) else {
        return;
    };
    let Some(design) = verdict
        .criteria
        .iter()
        .find(|criterion| criterion.id == REVIEW_CRITERION)
    else {
        return;
    };
    month.design_judged += 1;
    if design.verdict == CriterionOutcome::Pass {
        return;
    }
    month.design_sent_back += 1;
    let named = design
        .evidence
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|word| item_id(word).is_some_and(|(id, _)| !id.starts_with("AC-")))
        .collect::<std::collections::BTreeSet<_>>();
    for id in named {
        *month.items.entry(id.to_string()).or_default() += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_are_counted_by_month_and_item() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let root = tmp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(months(&root).unwrap(), []);
        let verdict = |outcome: &str| {
            format!("{{\"schema\":\"gwt-autonomous-review/v1\",\"overall\":\"{outcome}\",\"criteria\":[{{\"id\":\"design-catalog\",\"verdict\":\"{outcome}\",\"evidence\":\"DC-2 at a.rs:3, DC-2 again, for AC-1\"}}]}}")
        };
        record(&root, "2026-11-30T23:59:59Z", false, "free text").unwrap();
        record(&root, "2026-12-01T00:00:00Z", true, &verdict("pass")).unwrap();
        record(&root, "2026-12-02T00:00:00Z", false, &verdict("fail")).unwrap();
        let months = months(&root).unwrap();
        assert_eq!(
            (
                months[0].reviews,
                months[0].sent_back,
                months[0].design_judged
            ),
            (1, 1, 0)
        );
        assert_eq!(
            months[1],
            ReviewMonth {
                month: "2026-12".into(),
                reviews: 2,
                sent_back: 1,
                design_judged: 2,
                design_sent_back: 1,
                items: BTreeMap::from([("DC-2".to_string(), 1)]),
                ..ReviewMonth::default()
            }
        );
        // An unreadable history is kept as it is.
        std::fs::write(path(&root), "{").unwrap();
        assert!(record(&root, "2026-12-03T00:00:00Z", true, "").is_err());
        assert_eq!(std::fs::read(path(&root)).unwrap(), b"{");
    }

    #[test]
    fn stops_and_defects_of_the_same_kind_are_counted_once_an_issue() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let root = tmp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let items = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(|name| (*name).to_string()).collect()
        };
        record_stop(&root, "2026-11-02T00:00:00Z", 7, items(&["DC-1"])).unwrap();
        record_stop(&root, "2026-11-03T00:00:00Z", 7, items(&["DC-2"])).unwrap();
        // The design was the reason, but no rule covers it.
        record_stop(&root, "2026-11-04T00:00:00Z", 8, items(&[])).unwrap();

        let defect = |at: &str, issue, names: &[&str]| {
            record_defect(&root, at, issue, items(names)).unwrap();
        };
        defect("2026-11-05T00:00:00Z", 20, &["DC-1", "DC-3"]);
        defect("2026-11-06T00:00:00Z", 21, &["DC-2"]);
        defect("2026-11-07T00:00:00Z", 22, &[]);
        // More work on it is the same defect.
        defect("2026-12-01T00:00:00Z", 20, &["DC-1"]);
        defect("2026-12-02T00:00:00Z", 23, &["DC-3"]);

        let months = months(&root).unwrap();
        assert_eq!(
            months[0].stopped,
            BTreeMap::from([(7, items(&["DC-1", "DC-2"])), (8, items(&[]))])
        );
        assert_eq!(months[0].defects.keys().collect::<Vec<_>>(), [&20, &21]);
        assert_eq!(months[0].defects_again, 0);
        assert_eq!(months[1].defects.keys().collect::<Vec<_>>(), [&23]);
        assert_eq!(months[1].defects_again, 1);
        assert_eq!(months[1].reviews, 0);
    }

    #[test]
    fn only_the_newest_months_are_kept() {
        let mut months = Vec::new();
        for year in 2020..2024 {
            for month in 1..=12 {
                add(&mut months, &format!("{year}-{month:02}-01"), true, "");
            }
        }
        assert_eq!(months.len(), MONTHS_KEPT);
        assert_eq!(months[0].month, "2022-01");
    }
}
