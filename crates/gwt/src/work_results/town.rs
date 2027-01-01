//! What a project built so far, for its town (task-site FR-020). It is the
//! list of finished tasks, counted before that list is cut.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

use super::{closed_in, finished, landed_since, path, read, FinishedTask};
use crate::issue_cache::{issue_cache_root_for_repo_path_or_detached, title_and_labels_in_cache};

/// How many of the finished tasks have a house of their own.
pub const HOUSES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Town {
    pub total: usize,
    /// Those of the local day, as [`super::finished_since`] counts them. Unset
    /// where the time zone of this computer cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub today: Option<usize>,
    /// The latest first.
    pub latest: Vec<BuiltTask>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuiltTask {
    pub issue_number: u64,
    /// Empty when the project's Issue cache does not have it.
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub landed_at: String,
}

/// The towns by the folders of their projects; `None` where nothing was built.
pub type Towns = HashMap<PathBuf, Option<Arc<Town>>>;

/// What the records said at the last look, so that they are read again only
/// when what is finished can be another.
#[derive(Debug, Default)]
pub struct TownLooks(Mutex<HashMap<PathBuf, Look>>);

#[derive(Debug)]
struct Look {
    file: PathBuf,
    /// The Issues of the project, as the last read of GitHub saw them.
    cache: PathBuf,
    seen: Option<Seen>,
    /// Merged tasks whose Issue was open: they are finished once it is closed.
    open: Vec<u64>,
    town: Option<Arc<Town>>,
}

/// What `Look::town` was counted from.
#[derive(Debug, PartialEq)]
struct Seen {
    /// The length and the time of the records.
    file: Option<(u64, SystemTime)>,
    /// When the day began that counts as today.
    day: Option<UtcTimestamp>,
}

impl TownLooks {
    /// Looks at the projects in `roots` and hands on the towns that changed
    /// since. It reads files, so it belongs on a worker; two looks at once take
    /// turns, so that an older one never comes last.
    pub fn look(&self, roots: &[PathBuf], changed: impl FnOnce(Towns)) {
        let mut looks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        looks.retain(|root, _| roots.contains(root));
        let day = crate::usage_collection::landed_local_today();
        let mut towns = Towns::new();
        for root in roots {
            let new = !looks.contains_key(root);
            let look = looks.entry(root.clone()).or_insert_with(|| Look {
                file: path(root),
                cache: PathBuf::new(),
                seen: None,
                open: Vec::new(),
                town: None,
            });
            match look.again(root, day) {
                Ok(true) => {
                    towns.insert(root.clone(), look.town.clone());
                }
                // A project that is open again may have lost its town meanwhile.
                Ok(false) if new => {
                    towns.insert(root.clone(), None);
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "what was built could not be read"),
            }
        }
        if !towns.is_empty() {
            changed(towns);
        }
    }
}

impl Look {
    /// Whether a house without a name has one now. The Issues of a project may be
    /// read only after the first look.
    fn named(&mut self) -> bool {
        let cache = &self.cache;
        let Some(town) = self.town.as_mut() else {
            return false;
        };
        let nameless = town.latest.iter().enumerate();
        let found: Vec<_> = nameless
            .filter(|(_, task)| task.title.is_empty())
            .filter_map(|(at, task)| {
                Some((at, title_and_labels_in_cache(cache, task.issue_number)?))
            })
            .collect();
        if found.is_empty() {
            return false;
        }
        let town = Arc::make_mut(town);
        for (at, (title, labels)) in found {
            (town.latest[at].title, town.latest[at].labels) = (title, labels);
        }
        true
    }

    /// Whether the town is another one now.
    fn again(&mut self, project_root: &Path, day: Option<UtcTimestamp>) -> std::io::Result<bool> {
        let stamp =
            std::fs::metadata(&self.file).and_then(|file| Ok((file.len(), file.modified()?)));
        let file = stamp.ok();
        let seen = Some(Seen { file, day });
        if self.seen == seen && self.open.is_empty() {
            return Ok(self.named());
        }
        if self.seen != seen {
            self.cache = issue_cache_root_for_repo_path_or_detached(project_root);
        }
        let is_closed = closed_in(&self.cache);
        if self.seen == seen && !self.open.iter().any(|number| is_closed(*number)) {
            drop(is_closed);
            return Ok(self.named());
        }
        let open = RefCell::new(Vec::new());
        let tasks = finished(&read(project_root)?, &|number| {
            let closed = is_closed(number);
            if !closed {
                open.borrow_mut().push(number);
            }
            closed
        });
        let town = (!tasks.is_empty()).then(|| Arc::new(town(&tasks, day, &self.cache)));
        drop(is_closed);
        (self.seen, self.open) = (seen, open.into_inner());
        let changed = self.town != town;
        if changed {
            self.town = town;
        }
        Ok(changed)
    }
}

fn town(tasks: &[FinishedTask], day: Option<UtcTimestamp>, cache: &Path) -> Town {
    let latest = tasks.iter().take(HOUSES).map(|task| {
        let known = title_and_labels_in_cache(cache, task.issue_number);
        let (title, labels) = known.unwrap_or_default();
        BuiltTask {
            issue_number: task.issue_number,
            title,
            labels,
            landed_at: task.landed_at.clone(),
        }
    });
    Town {
        total: tasks.len(),
        today: day.map(|start| landed_since(tasks, start)),
        latest: latest.collect(),
    }
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;
    use serde_json::json;

    use super::*;
    use crate::work_results::{append, finished_since, finished_work, Event, FINISHED_LIMIT};

    fn cached(root: &Path, number: u64, meta: serde_json::Value) {
        let cache = issue_cache_root_for_repo_path_or_detached(root);
        let issue = cache.join(number.to_string());
        std::fs::create_dir_all(&issue).unwrap();
        std::fs::write(issue.join("meta.json"), meta.to_string()).unwrap();
    }

    fn event(value: serde_json::Value) -> Event {
        serde_json::from_value(value).unwrap()
    }

    /// The towns that this look found changed.
    fn look(looks: &TownLooks, root: &Path) -> Option<Option<Arc<Town>>> {
        let mut found = None;
        looks.look(&[root.to_path_buf()], |towns| found = Some(towns));
        found.map(|mut towns| towns.remove(root).unwrap())
    }

    #[test]
    fn all_that_was_finished_counts_and_the_latest_have_a_house() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (looks, root) = (TownLooks::default(), home.path().join("project"));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(look(&looks, &root), Some(None), "nothing was built");
        assert_eq!(look(&looks, &root), None);

        let mut lines = String::new();
        let count = FINISHED_LIMIT as u64 + 5;
        for number in 1..=count {
            let started = json!({"issue_number": number, "at": "2020-01-01T00:00:00Z", "event": "started", "tool": "codex"});
            let at = format!("2020-01-02T{:02}:{:02}:00Z", number / 60, number % 60);
            let landed = json!({"issue_number": number, "at": at, "event": "landed"});
            lines += &format!("{started}\n{landed}\n");
        }
        let file = path(&root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, lines).unwrap();
        append(
            &root,
            900,
            event(json!({"event": "started", "tool": "codex"})),
        )
        .unwrap();
        append(&root, 900, event(json!({"event": "landed"}))).unwrap();
        cached(&root, 900, json!({"title": "fix: x", "labels": ["bug"]}));

        let town = look(&looks, &root).unwrap().unwrap();
        let listed = finished_work(&root).unwrap().finished;
        assert_eq!(
            (town.total, listed.len()),
            (count as usize + 1, FINISHED_LIMIT)
        );
        let day = crate::usage_collection::landed_local_today().unwrap();
        assert_eq!(town.today, Some(finished_since(&root, day).unwrap()));
        assert_eq!(town.today, Some(1));
        let numbers = |tasks: &[u64]| tasks[..HOUSES].to_vec();
        let listed: Vec<_> = listed.iter().map(|task| task.issue_number).collect();
        let built: Vec<_> = town.latest.iter().map(|task| task.issue_number).collect();
        assert_eq!(built, numbers(&listed));
        let told = serde_json::to_value(&town.latest[..2]).unwrap();
        assert_eq!(told[0]["title"], "fix: x");
        assert_eq!(told[0]["labels"], json!(["bug"]));
        assert_eq!(told[1]["title"], "", "nobody knows it");
        assert_eq!(look(&looks, &root), None, "nothing else was finished");
        // The Issues of the project are read only later.
        cached(&root, listed[1], json!({"title": "feat: y"}));
        let town = look(&looks, &root).unwrap().unwrap();
        assert_eq!(town.latest[1].title, "feat: y");
        assert_eq!(look(&looks, &root), None);
    }

    #[test]
    fn a_line_that_finishes_nothing_changes_no_town_and_a_closed_issue_does() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (looks, root) = (TownLooks::default(), home.path().join("project"));
        std::fs::create_dir_all(&root).unwrap();
        let started = json!({"event": "started", "tool": "codex"});
        for (number, last) in [
            (1, json!({"event": "landed"})),
            (
                2,
                json!({"event": "merged", "pr_number": 20, "merged_sha": "a"}),
            ),
        ] {
            append(&root, number, event(started.clone())).unwrap();
            append(&root, number, event(last)).unwrap();
        }
        cached(&root, 2, json!({"title": "b", "state": "open"}));
        assert_eq!(look(&looks, &root).unwrap().unwrap().total, 1);
        append(&root, 3, event(started)).unwrap();
        assert_eq!(look(&looks, &root), None);

        cached(&root, 2, json!({"title": "b", "state": "closed"}));
        assert_eq!(look(&looks, &root).unwrap().unwrap().total, 2);
        assert_eq!(look(&looks, &root), None);
    }
}
