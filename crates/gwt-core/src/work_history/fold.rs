//! Fold again only the Works a change concerns.
//!
//! The rules are the ones of a complete rebuild: every accepted event of
//! those Works, in chronological order, with the machine-local close rows and
//! whatever only the projection still holds.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use super::{
    corpus::{Corpus, Entry, EntryId},
    ledger::{Source, SourcePlace},
    local_log::LocalLogIndex,
};
use crate::{
    error::{GwtError, Result},
    timestamp::UtcTimestamp,
    work_events_intake::{
        is_close_kind, refold_work_events_projection_with_keys, terminal_close_time,
    },
    workspace_projection::{
        same_work_branch, workspace_execution_container_same, WorkEvent, WorkEventKind, WorkItem,
        WorkItemsFoldBase, WorkItemsProjection, WorkspaceExecutionContainerRef,
    },
};

/// The directory a portable event's "." means in this place, if it is one.
pub(super) fn resolved_root<'a>(entry: &Entry, place: &'a SourcePlace) -> Option<&'a Path> {
    let portable = entry.portable.as_ref()?;
    place.root.as_deref().filter(|_| {
        portable.branch.as_deref().is_none_or(|event| {
            place
                .branch
                .as_deref()
                .is_some_and(|branch| same_work_branch(branch, event))
        })
    })
}

pub(super) struct Inputs<'a> {
    pub(super) base: &'a WorkItemsFoldBase,
    pub(super) corpus: &'a Corpus,
    pub(super) sources: &'a BTreeMap<String, Source>,
    pub(super) log: &'a LocalLogIndex,
    pub(super) log_path: Option<&'a Path>,
    /// Checkouts whose branch or events changed since the last fold.
    pub(super) left_roots: &'a HashSet<PathBuf>,
}

pub(super) struct Folded {
    pub(super) projection: WorkItemsProjection,
    /// Works that were folded again.
    pub(super) refolded: usize,
    /// Events the projection gained.
    pub(super) applied: usize,
}

/// Which Works each session was seen in. A session joins the outcome of the
/// Works it names, so they are folded together.
struct SessionLinks<'a> {
    sessions_of: HashMap<&'a str, HashSet<&'a str>>,
    works_of: HashMap<&'a str, HashSet<&'a str>>,
}

impl<'a> SessionLinks<'a> {
    fn new(corpus: &'a Corpus, previous: &'a WorkItemsProjection) -> Self {
        let mut links = Self {
            sessions_of: HashMap::new(),
            works_of: HashMap::new(),
        };
        for (_, entry) in corpus.entries() {
            if let Some(session) = entry.session {
                links.join(corpus.works.get(entry.work), corpus.sessions.get(session));
            }
        }
        for item in &previous.work_items {
            for agent in &item.agents {
                links.join(&item.id, &agent.session_id);
            }
        }
        links
    }

    fn join(&mut self, work: &'a str, session: &'a str) {
        self.sessions_of.entry(work).or_default().insert(session);
        self.works_of.entry(session).or_default().insert(work);
    }

    fn close_over(&self, works: &mut HashSet<String>) {
        let mut pending = works.iter().cloned().collect::<Vec<_>>();
        while let Some(work) = pending.pop() {
            for session in self.sessions_of.get(work.as_str()).into_iter().flatten() {
                for linked in self.works_of.get(session).into_iter().flatten() {
                    if works.insert((*linked).to_owned()) {
                        pending.push((*linked).to_owned());
                    }
                }
            }
        }
    }

    fn works_of(&self, session: &str) -> impl Iterator<Item = &str> {
        self.works_of.get(session).into_iter().flatten().copied()
    }
}

/// Fold `works`, and the Works they share sessions with, from the start.
/// `None`: the projection already is the result.
pub(super) fn refold(
    previous: &WorkItemsProjection,
    mut works: HashSet<String>,
    inputs: &Inputs<'_>,
) -> Result<Option<Folded>> {
    let links = SessionLinks::new(inputs.corpus, previous);
    links.close_over(&mut works);
    let mut local = Vec::new();
    if let Some(path) = inputs.log_path {
        loop {
            local = inputs.log.rows_of(path, &works)?;
            let known = works.len();
            for session in local.iter().filter_map(|row| row.agent_session_id.as_ref()) {
                works.extend(links.works_of(session.trim()).map(str::to_owned));
            }
            if works.len() == known {
                break;
            }
            links.close_over(&mut works);
        }
    }

    let items = previous
        .work_items
        .iter()
        .filter(|item| works.contains(&item.id))
        .map(|item| (item.id.as_str(), item))
        .collect::<HashMap<_, _>>();
    let mut known = HashSet::<(String, String)>::new();
    let mut incoming = Incoming::default();
    for (id, entry) in inputs.corpus.entries() {
        if !works.contains(inputs.corpus.works.get(entry.work)) {
            continue;
        }
        let event = inputs.corpus.event(id)?;
        if is_close_kind(&event) {
            continue;
        }
        known.insert((event.work_item_id.clone(), event.id.clone()));
        let roots = roots_of(id, entry, inputs.sources);
        if entry.portable.is_none() {
            incoming.push(event)?;
        } else if roots.is_empty() {
            incoming.push(at_root(event, None))?;
        } else {
            for root in roots {
                incoming.push(at_root(event.clone(), Some(root)))?;
            }
        }
    }
    for row in local {
        known.insert((row.work_item_id.clone(), row.id.clone()));
        incoming.push(row)?;
    }

    // What only the projection holds stays: its source may be long gone.
    let is_known = |item: &WorkItem, id: &str| known.contains(&(item.id.clone(), id.to_owned()));
    let (cut, whole) = items
        .values()
        .copied()
        .partition::<Vec<_>, _>(|item| item.events_compacted_through().is_some());
    for item in &cut {
        for event in &item.events {
            if !is_known(item, &event.id) {
                incoming.push(event.clone())?;
            }
        }
    }
    let kept = WorkItemsProjection {
        updated_at: previous.updated_at,
        work_items: whole
            .into_iter()
            .filter_map(|item| without_known_events(item, |id| is_known(item, id)))
            .collect(),
    };
    let mut folded = refold_work_events_projection_with_keys(&kept, incoming.events)?;
    for item in cut {
        let replayed = folded
            .work_items
            .iter()
            .position(|replayed| replayed.id == item.id)
            .map(|index| folded.work_items.swap_remove(index));
        folded.work_items.push(match replayed {
            Some(replayed) => continue_cut_history(item, replayed, inputs, |id| is_known(item, id)),
            None => item.clone(),
        });
    }
    inputs.base.remove_detached(&mut folded);
    folded.compact_inline_events();
    Ok(
        merge(previous, folded, &items).map(|(projection, applied)| Folded {
            projection,
            refolded: works.len(),
            applied,
        }),
    )
}

#[derive(Default)]
struct Incoming {
    keys: HashSet<String>,
    events: Vec<(WorkEvent, String)>,
}

impl Incoming {
    fn push(&mut self, event: WorkEvent) -> Result<()> {
        let key = serde_json::to_string(&event)
            .map_err(|error| GwtError::Other(format!("work history stable key: {error}")))?;
        if self.keys.insert(key.clone()) {
            self.events.push((event, key));
        }
        Ok(())
    }
}

fn at_root(mut event: WorkEvent, root: Option<PathBuf>) -> WorkEvent {
    if let Some(container) = event.execution_container.as_mut() {
        container.worktree_path = root;
    }
    event
}

/// The checkouts that hold this portable event on its own branch.
fn roots_of(id: EntryId, entry: &Entry, sources: &BTreeMap<String, Source>) -> BTreeSet<PathBuf> {
    if entry.portable.is_none() {
        return BTreeSet::new();
    }
    sources
        .values()
        .filter(|source| source.held.contains(id))
        .filter_map(|source| resolved_root(entry, &source.place))
        .map(Path::to_path_buf)
        .collect()
}

/// Issue #4508: a Work whose oldest events were cut from the projection
/// carries their folded state, and the sources may no longer hold all of them.
/// The replay decides which events are accepted and where they resolve; only
/// what came after the cut is applied to that state.
fn continue_cut_history(
    item: &WorkItem,
    mut replayed: WorkItem,
    inputs: &Inputs<'_>,
    is_known: impl Fn(&str) -> bool,
) -> WorkItem {
    let mut state = item.clone();
    // Issue #9838: a PR record of another host once closed the Work here. The
    // close made here takes its place when the replay finds one. Finding none
    // does not open the Work: the cut may have dropped that close, and the
    // close log and the close proof can both have lost it since.
    let closed_by_pr = state
        .current_terminal_event()
        .is_some_and(|close| close.kind == WorkEventKind::Pr);
    if let Some(close) = replayed
        .current_terminal_event()
        .filter(|_| closed_by_pr)
    {
        state.status_category = replayed.status_category;
        state.completed_at = replayed.completed_at;
        state.discarded = replayed.discarded;
        state.discarded_at = replayed.discarded_at;
        if !state.events.iter().any(|event| event.id == close.id) {
            state.events.push(close.clone());
            state.events.sort_by_key(|event| event.updated_at);
        }
    }
    // In the order the replay applied them.
    let mut later = Vec::new();
    for event in std::mem::take(&mut replayed.events) {
        if let Some(known) = state.events.iter_mut().find(|known| known.id == event.id) {
            *known = event;
        } else if !already_folded(&event, item, inputs.base) {
            later.push(event);
        }
    }
    for container in &mut state.execution_containers {
        follow_checkout(container, &replayed.execution_containers, inputs.left_roots);
    }
    let mut continued = WorkItemsProjection {
        updated_at: item.updated_at,
        work_items: vec![state],
    };
    for event in later {
        continued.apply_event(event);
    }
    let mut state = continued.work_items.remove(0);
    state
        .duplicate_event_containers
        .retain(|id, _| !is_known(id));
    for (id, copies) in replayed.duplicate_event_containers {
        if state.events.iter().any(|event| event.id == id) {
            state.duplicate_event_containers.insert(id, copies);
        }
    }
    state
}

/// Move a container to the checkout its branch has now, or off the one it
/// left.
fn follow_checkout(
    container: &mut WorkspaceExecutionContainerRef,
    replayed: &[WorkspaceExecutionContainerRef],
    left_roots: &HashSet<PathBuf>,
) {
    let mut of_branch = replayed
        .iter()
        .filter(|other| other.branch.is_some() && other.branch == container.branch)
        .peekable();
    let left = container
        .worktree_path
        .as_ref()
        .is_none_or(|path| left_roots.contains(path));
    let stays = replayed.iter().any(|other| {
        other.worktree_path.is_some() && other.worktree_path == container.worktree_path
    });
    if !left || stays || of_branch.peek().is_none() {
        return;
    }
    container.worktree_path = of_branch.find_map(|other| other.worktree_path.clone());
}

/// Whether the state of a Work whose history was cut already reflects `event`.
fn already_folded(event: &WorkEvent, item: &WorkItem, base: &WorkItemsFoldBase) -> bool {
    let through = item.events_compacted_through();
    if event.is_successor_supersession() {
        // A compacted timestamp proves folded state, not that another host's
        // audit was ever seen.
        return Some(event.updated_at) <= through
            && event.execution_container.as_ref().is_none_or(|container| {
                item.execution_containers.iter().any(|known| {
                    known.worktree_path == container.worktree_path
                        && workspace_execution_container_same(known, container)
                }) || base.is_detached(&item.id, container)
            });
    }
    Some(event.updated_at) <= through.max(terminal_close_time(item))
}

fn without_known_events(item: &WorkItem, is_known: impl Fn(&str) -> bool) -> Option<WorkItem> {
    let mut kept = item.clone();
    kept.events.retain(|event| !is_known(&event.id));
    kept.duplicate_event_containers
        .retain(|id, _| !is_known(id));
    // An item that only its events describe is described by them again.
    let rebuilt_from_events =
        !item.events.is_empty() && kept.events.is_empty() && !item.legacy_metadata_authoritative;
    (!rebuilt_from_events).then_some(kept)
}

/// Put the folded Works in the place of the ones they replace.
fn merge(
    previous: &WorkItemsProjection,
    folded: WorkItemsProjection,
    replaced: &HashMap<&str, &WorkItem>,
) -> Option<(WorkItemsProjection, usize)> {
    let unchanged = folded.work_items.len() == replaced.len()
        && folded.work_items.iter().all(|item| {
            replaced
                .get(item.id.as_str())
                .is_some_and(|old| *old == item)
        });
    if unchanged {
        return None;
    }
    let applied = folded
        .work_items
        .iter()
        .map(|item| {
            let before = replaced
                .get(item.id.as_str())
                .into_iter()
                .flat_map(|old| old.events.iter().map(|event| event.id.as_str()))
                .collect::<HashSet<_>>();
            item.events
                .iter()
                .filter(|event| !before.contains(event.id.as_str()))
                .count()
        })
        .sum::<usize>()
        .max(1);
    let mut folded_items = folded
        .work_items
        .into_iter()
        .map(|item| (item.id.clone(), item))
        .collect::<BTreeMap<_, _>>();
    let mut work_items = Vec::with_capacity(previous.work_items.len() + folded_items.len());
    for item in &previous.work_items {
        if replaced.contains_key(item.id.as_str()) {
            work_items.extend(folded_items.remove(&item.id));
        } else {
            work_items.push(item.clone());
        }
    }
    work_items.extend(folded_items.into_values());
    work_items.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
    Some((
        WorkItemsProjection {
            updated_at: UtcTimestamp::now(),
            work_items,
        },
        applied,
    ))
}
