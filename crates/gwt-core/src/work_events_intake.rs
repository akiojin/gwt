//! SPEC-2359 W-16 (FR-387/FR-388): cross-machine Work skeleton intake.
//!
//! A permanently-installed, idempotent consumer that merges `events.jsonl`
//! content from any source (local worktree filesystems, the base branch,
//! fetched `origin/*` refs) into the home works projection. Replaces the
//! one-shot `rebuild_work_items_from_events_for_repo` migration gate.
//!
//! Contract (plan §Architecture Decisions 3):
//! - dedup is the diff against the FULL event-id set already inside
//!   works.json — deleting the intake state cache never breaks idempotence
//!   (SC-260);
//! - close kinds {Pause, Done, Discard} are never ingested from ANY source
//!   (defence against contaminated logs, #3023; close state is owned by the
//!   machine-local close log per FR-384);
//! - malformed lines are skipped leniently (warn, keep going);
//! - terminal (Done / Discarded) items never apply events stamped at or
//!   before their close time (no re-open, no `updated_at` rollback);
//! - only works.json and its close-projection proof are written — sessions / current.json / journal.jsonl
//!   are untouched (SC-261).

use crate::timestamp::UtcTimestamp;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::{GwtError, Result, WorkspaceStateLoadError, WorkspaceStateLoadErrorKind};
use crate::workspace_projection::{
    decode_workspace_work_event_line, load_workspace_work_items_from_path,
    machine_local_close_event_matches_projected_lifecycle, record_close_log_validated,
    recorded_close_log_fingerprint, resolve_workspace_work_event_container,
    validated_close_log_prefix, workspace_execution_container_same, DecodedWorkspaceWorkEvent,
    DuplicateWorkEventProvenance, WorkEvent, WorkEventApplyOutcome, WorkEventKind, WorkItem,
    WorkItemsIntakeSnapshot, WorkItemsProjection, WorkspaceExecutionContainerRef,
    WorkspaceStatusCategory,
};

/// Per-run accounting so callers (and tests) can see what happened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkEventsIntakeReport {
    pub applied: usize,
    pub skipped_duplicate: usize,
    pub skipped_close_kind: usize,
    pub skipped_opaque: usize,
    pub skipped_invalid: usize,
    pub skipped_terminal: usize,
    /// Times a loader-based rebuild re-captured Works after a concurrent
    /// writer and published the same loaded sources again. Events written
    /// after those sources were read are absent until the next intake pass.
    pub publication_retries: usize,
}

impl WorkEventsIntakeReport {
    pub fn changed(&self) -> bool {
        self.applied > 0
    }
}

/// One shared `events.jsonl` source plus its explicit worktree or ref context.
/// Only explicit event containers establish Work refs; the reader's worktree
/// or remote ref must never supply one. The raw content remains immutable and
/// may be shared across several refs that point at the same Git blob.
#[derive(Debug, Clone)]
pub struct SharedWorkEventsSource {
    content: Arc<str>,
    source_execution_container: Option<Arc<WorkspaceExecutionContainerRef>>,
}

impl SharedWorkEventsSource {
    pub fn new(
        content: impl Into<Arc<str>>,
        source_execution_container: Option<WorkspaceExecutionContainerRef>,
    ) -> Self {
        Self::with_shared_container(content, source_execution_container.map(Arc::new))
    }

    /// Keep one source context allocation for all sources in a group.
    pub fn with_shared_container(
        content: impl Into<Arc<str>>,
        source_execution_container: Option<Arc<WorkspaceExecutionContainerRef>>,
    ) -> Self {
        Self {
            content: content.into(),
            source_execution_container,
        }
    }
}

/// Outcome of a projection-only repair of one Work's portable container aliases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkEventContainersRepairReport {
    pub work_id: String,
    pub changed: bool,
    pub repaired_aliases: usize,
}

/// Refold only a Work's already accepted history using durable source roots.
/// No lifecycle event or source file is written. Missing or conflicting
/// provenance is an error, including for terminal Work and dry runs.
pub fn repair_work_event_containers(
    works_path: &Path,
    work_id: &str,
    sources: Vec<SharedWorkEventsSource>,
    close_path: Option<&Path>,
    dry_run: bool,
) -> Result<WorkEventContainersRepairReport> {
    let snapshot = WorkItemsIntakeSnapshot::capture_for_container_repair(works_path, close_path)?;
    publish_work_event_containers_repair(&snapshot, work_id, sources, dry_run)
}

fn publish_work_event_containers_repair(
    snapshot: &WorkItemsIntakeSnapshot,
    work_id: &str,
    sources: Vec<SharedWorkEventsSource>,
    dry_run: bool,
) -> Result<WorkEventContainersRepairReport> {
    let refuse = |reason: &str| {
        GwtError::Other(format!("Work {work_id} container repair refused: {reason}"))
    };
    let mut previous = snapshot
        .raw_projection()?
        .ok_or_else(|| refuse("works projection is missing"))?;
    let targets = previous
        .work_items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.id == work_id)
        .collect::<Vec<_>>();
    let [(target_index, target)] = targets.as_slice() else {
        return Err(refuse("exactly one existing target Work is required"));
    };
    let target_index = *target_index;
    let target = (*target).clone();
    if target.events.is_empty()
        || target.legacy_metadata_authoritative
        || target.legacy_metadata_snapshot.is_some()
        || target.legacy_metadata_snapshot_at.is_some()
    {
        return Err(refuse(
            "complete eventful, non-compacted history is required",
        ));
    }
    if snapshot
        .detachments()?
        .get(work_id)
        .is_some_and(|entries| !entries.is_empty())
    {
        return Err(refuse("target has explicit container detachments"));
    }
    let anchors = target
        .execution_containers
        .iter()
        .filter(|container| {
            container
                .worktree_path
                .as_deref()
                .is_some_and(Path::is_absolute)
        })
        .collect::<Vec<_>>();
    let [anchor] = anchors.as_slice() else {
        let candidates = anchors
            .iter()
            .map(|container| {
                format!(
                    "branch={}, worktree_path={}",
                    container.branch.as_deref().unwrap_or("<missing>"),
                    container.worktree_path.as_deref().unwrap().display()
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(refuse(&format!(
            "ambiguous or missing absolute container anchor; candidates: [{candidates}]"
        )));
    };
    if anchor.branch.as_deref().is_none_or(str::is_empty)
        || target.execution_containers.iter().any(|container| {
            container.branch != anchor.branch
                || (container.worktree_path != anchor.worktree_path
                    && container.worktree_path.as_deref() != Some(Path::new(".")))
        })
    {
        return Err(refuse(
            "container paths or branches do not share one absolute anchor",
        ));
    }
    let repaired_aliases = target
        .execution_containers
        .iter()
        .filter(|container| container.worktree_path.as_deref() == Some(Path::new(".")))
        .count();
    let mut retained = target.events.clone();
    for entries in target.duplicate_event_containers.values() {
        for provenance in entries {
            let Some(event) = provenance.event() else {
                return Err(refuse(
                    "duplicate container lacks complete event provenance",
                ));
            };
            retained.push(event.clone());
        }
    }
    let event_ids = target
        .events
        .iter()
        .map(|event| event.id.as_str())
        .collect::<HashSet<_>>();
    if event_ids.len() != target.events.len()
        || retained
            .iter()
            .any(|event| event.work_item_id != work_id || !event_ids.contains(event.id.as_str()))
        || previous.work_items.iter().any(|item| {
            item.id != work_id
                && item
                    .events
                    .iter()
                    .any(|event| event_ids.contains(event.id.as_str()))
        })
    {
        return Err(refuse(
            "accepted event IDs have conflicting Work provenance",
        ));
    }
    // A portable source must carry both parts of its owning context. Never
    // let the reader's CWD or a branch-less source supply that evidence.
    for source in &sources {
        for line in source.content.lines() {
            let Ok(DecodedWorkspaceWorkEvent::Known(event)) =
                decode_workspace_work_event_line(line.as_bytes())
            else {
                continue;
            };
            if event_ids.contains(event.id.as_str())
                && event.execution_container.as_ref().is_some_and(|container| {
                    container.worktree_path.as_deref() == Some(Path::new("."))
                })
                && !source
                    .source_execution_container
                    .as_ref()
                    .is_some_and(|context| {
                        context
                            .worktree_path
                            .as_deref()
                            .is_some_and(Path::is_absolute)
                            && context
                                .branch
                                .as_deref()
                                .is_some_and(|branch| !branch.is_empty())
                    })
            {
                return Err(refuse(
                    "portable event source is missing its absolute root or branch",
                ));
            }
        }
    }
    let mut intake_report = WorkEventsIntakeReport::default();
    let mut durable = collect_shared_work_event_sources(sources, &mut intake_report)?;
    if let Some(content) = snapshot.local_content()? {
        durable.extend(collect_machine_local_work_events(content)?);
    }
    durable.retain(|(event, _)| event_ids.contains(event.id.as_str()));
    for (event, _) in &durable {
        if !retained
            .iter()
            .any(|known| work_events_equal_except_path(known, event))
        {
            return Err(refuse(&format!(
                "event {} has conflicting durable payload",
                event.id
            )));
        }
    }
    let normalize = |event: &WorkEvent| -> Result<WorkEvent> {
        let matching = durable
            .iter()
            .filter(|(candidate, _)| work_events_equal_except_path(event, candidate))
            .map(|(candidate, _)| candidate)
            .collect::<Vec<_>>();
        if matching.is_empty() {
            return Err(refuse(&format!(
                "event {} is missing durable source evidence",
                event.id
            )));
        }
        let portable = event
            .execution_container
            .as_ref()
            .is_some_and(|container| container.worktree_path.as_deref() == Some(Path::new(".")));
        if !portable {
            if matching.iter().any(|candidate| *candidate != event) {
                return Err(refuse(&format!(
                    "event {} has ambiguous source paths",
                    event.id
                )));
            }
            return Ok(event.clone());
        }
        let session = event.agent_session_id.as_deref().ok_or_else(|| {
            refuse(&format!(
                "portable event {} lacks Session provenance",
                event.id
            ))
        })?;
        if target
            .agents
            .iter()
            .filter(|agent| agent.session_id == session)
            .count()
            != 1
            || !retained.iter().any(|known| {
                known.agent_session_id.as_deref() == Some(session)
                    && known.execution_container.as_ref().is_some_and(|container| {
                        container.worktree_path == anchor.worktree_path
                            && container.branch == anchor.branch
                    })
            })
            || matching.iter().any(|candidate| {
                candidate
                    .execution_container
                    .as_ref()
                    .is_none_or(|container| {
                        container.worktree_path != anchor.worktree_path
                            || container.branch != anchor.branch
                    })
            })
        {
            return Err(refuse(&format!(
                "portable event {} has ambiguous root, branch, or Session provenance",
                event.id
            )));
        }
        Ok(matching[0].clone())
    };
    let normalized = retained.iter().map(normalize).collect::<Result<Vec<_>>>()?;
    let mut replay = previous.clone();
    replay.work_items.remove(target_index);
    let incoming = normalized
        .iter()
        .map(|event| {
            serde_json::to_string(event)
                .map(|key| (event.clone(), key))
                .map_err(|error| refuse(&format!("event stable key: {error}")))
        })
        .collect::<Result<_>>()?;
    fold_work_events(&mut replay, &HashSet::new(), incoming, &mut intake_report);
    let Some(rebuilt) = replay.work_items.iter().find(|item| item.id == work_id) else {
        return Err(refuse("history replay rejected the target Work"));
    };
    let mut repaired = target.clone();
    repaired.events = normalized[..target.events.len()].to_vec();
    let mut duplicates = normalized[target.events.len()..].iter();
    for entries in repaired.duplicate_event_containers.values_mut() {
        for provenance in entries {
            *provenance =
                DuplicateWorkEventProvenance::Event(Box::new(duplicates.next().unwrap().clone()));
        }
    }
    repaired.execution_containers = rebuilt.execution_containers.clone();
    let mut replayed = rebuilt.clone();
    replayed.duplicate_event_containers = repaired.duplicate_event_containers.clone();
    if replayed != repaired {
        return Err(refuse(
            "history replay would change non-path metadata, accepted events, or lifecycle state",
        ));
    }
    let changed = repaired != target;
    if changed && repaired_aliases == 0 {
        return Err(refuse(
            "projection differs outside portable container aliases",
        ));
    }
    let prepared = if changed && !dry_run {
        previous.work_items[target_index] = repaired;
        Some(snapshot.prepare_container_repair(previous)?)
    } else {
        None
    };
    snapshot.commit_container_repair(prepared.as_ref(), dry_run)?;
    Ok(WorkEventContainersRepairReport {
        work_id: work_id.to_string(),
        changed,
        repaired_aliases,
    })
}

fn work_events_equal_except_path(left: &WorkEvent, right: &WorkEvent) -> bool {
    let mut right = right.clone();
    if let (Some(left), Some(right)) = (&left.execution_container, &mut right.execution_container) {
        right.worktree_path = left.worktree_path.clone();
    }
    *left == right
}

pub(crate) fn is_close_kind(event: &WorkEvent) -> bool {
    matches!(
        event.kind,
        WorkEventKind::Pause | WorkEventKind::Done | WorkEventKind::Discard
    ) && !event.is_successor_supersession()
}

/// The first durable terminal close instant. Metadata and heartbeat events may
/// advance `updated_at`, but must never move this cutoff.
pub(crate) fn terminal_close_time(
    item: &crate::workspace_projection::WorkItem,
) -> Option<UtcTimestamp> {
    if !item.is_terminal() {
        return None;
    }
    item.completed_at
        .into_iter()
        .chain(item.discarded_at)
        .chain(
            item.events
                .iter()
                .filter(|event| matches!(event.kind, WorkEventKind::Done | WorkEventKind::Discard))
                .map(|event| event.updated_at),
        )
        .min()
        .or(Some(item.updated_at))
}

/// Ingest one source's raw `events.jsonl` content into the works projection
/// at `work_items_path`. Pure file-paths API (#3022): no HOME resolution.
pub fn ingest_work_events_content(
    work_items_path: &Path,
    content: &str,
) -> Result<WorkEventsIntakeReport> {
    ingest_work_events_contents(work_items_path, std::iter::once(content))
}

/// Ingest multiple source logs as one globally ordered event stream. Source
/// discovery order must not decide which Work owns a session.
pub fn ingest_work_events_contents<'a>(
    work_items_path: &Path,
    contents: impl IntoIterator<Item = &'a str>,
) -> Result<WorkEventsIntakeReport> {
    ingest_work_events_sources(
        work_items_path,
        contents
            .into_iter()
            .map(|content| SharedWorkEventsSource::new(content, None)),
    )
}

/// Ingest globally ordered shared sources without rewriting their raw JSON to
/// attach source provenance.
pub fn ingest_work_events_sources(
    work_items_path: &Path,
    sources: impl IntoIterator<Item = SharedWorkEventsSource>,
) -> Result<WorkEventsIntakeReport> {
    ingest_work_event_sources_with_local_path(work_items_path, sources, None)
        .map(|(report, _)| report)
}

/// Ingest changed shared sources plus the strict machine-local lifecycle log.
/// Authoritative files are snapshotted under the writer's transaction lock;
/// decode/fold/serialize run outside it, then byte comparison fences publication.
/// This also recovers an event appended before an interrupted projection save.
pub fn ingest_work_events_with_local_path<'a>(
    work_items_path: &Path,
    shared_contents: impl IntoIterator<Item = &'a str>,
    local_path: Option<&Path>,
) -> Result<(WorkEventsIntakeReport, Option<String>)> {
    ingest_work_event_sources_with_local_path(
        work_items_path,
        shared_contents
            .into_iter()
            .map(|content| SharedWorkEventsSource::new(content, None)),
        local_path,
    )
}

/// Context-aware variant of [`ingest_work_events_with_local_path`].
pub fn ingest_work_event_sources_with_local_path(
    work_items_path: &Path,
    shared_sources: impl IntoIterator<Item = SharedWorkEventsSource>,
    local_path: Option<&Path>,
) -> Result<(WorkEventsIntakeReport, Option<String>)> {
    let snapshot = WorkItemsIntakeSnapshot::capture(work_items_path, local_path)?;
    let shared_sources = shared_sources.into_iter().collect::<Vec<_>>();
    let local_content = snapshot.local_content()?;
    // The commit below publishes only while the log still holds these bytes.
    let local_fingerprint = local_content.map(|content| {
        local_path
            .and_then(|path| recorded_close_log_fingerprint(path, content.len()))
            .unwrap_or_else(|| content_fingerprint(content))
    });
    let local_log = local_path.zip(local_content);
    let validated = local_log.map_or(0, |(path, content)| {
        validated_close_log_prefix(path, content.len())
    });
    let (report, projection) =
        prepare_ingested_work_events(&snapshot, shared_sources, local_content, validated)?;
    // Every row of this capture decoded strictly, now or in an earlier pass.
    if let Some((path, content)) = local_log {
        record_close_log_validated(path, content.as_bytes());
    }
    let prepared = projection
        .map(|projection| snapshot.prepare(projection))
        .transpose()?;
    snapshot.commit(prepared.as_ref())?;
    Ok((report, local_fingerprint))
}

fn prepare_ingested_work_events(
    snapshot: &WorkItemsIntakeSnapshot,
    sources: Vec<SharedWorkEventsSource>,
    local_content: Option<&str>,
    validated_local_prefix: usize,
) -> Result<(WorkEventsIntakeReport, Option<WorkItemsProjection>)> {
    let mut report = WorkEventsIntakeReport::default();
    let previous = snapshot
        .projection()?
        .unwrap_or_else(|| WorkItemsProjection::empty(UtcTimestamp::now()));
    if snapshot.close_projection_needs_rebuild(&previous, local_content)? {
        return Err(GwtError::Other(
            "incremental Work event intake requires a canonical complete Work event rebuild to restore close projection proof".into(),
        ));
    }
    let seen_event_ids: HashSet<String> = previous
        .work_items
        .iter()
        .flat_map(|item| item.events.iter().map(|event| event.id.clone()))
        .collect();
    let mut incoming = collect_shared_work_event_sources(sources, &mut report)?;
    // Issue #4508: an event dropped by inline-history compaction is already
    // folded into its Work item's authoritative state. Its source shard is
    // immutable and keeps offering it, so without this watermark every pass
    // would re-apply it, re-grow the truncated history, and mark the
    // projection changed — rewriting works.json on every scan for no state
    // change.
    //
    // Close kinds are exempt. Close state is owned by the machine-local
    // lifecycle log (FR-384), and a close stamped before the Work's last
    // update would otherwise be dropped and never close it. Re-applying one is
    // already guarded: a terminal item refuses events at or before its close.
    let compacted_through = previous
        .work_items
        .iter()
        .filter_map(|item| {
            item.events_compacted_through()
                .map(|through| (item.id.clone(), (through, item)))
        })
        .collect::<HashMap<_, _>>();
    if let Some(content) = local_content {
        // Issue #8121: almost every local row is already folded. Rows an
        // earlier pass decoded strictly are judged from the fields the filter
        // below reads, and only the survivors are decoded in full.
        incoming.extend(collect_unfolded_machine_local_work_events(
            content,
            validated_local_prefix,
            |id, work_item_id, updated_at| {
                !seen_event_ids.contains(id)
                    && compacted_through
                        .get(work_item_id)
                        .is_some_and(|(through, _)| updated_at <= *through)
            },
            &mut report.skipped_duplicate,
        )?);
    }
    if !compacted_through.is_empty() {
        let detachments = snapshot.detachments()?;
        incoming.retain(|(event, _)| {
            let already_folded = !is_close_kind(event)
                && !seen_event_ids.contains(&event.id)
                && compacted_through
                    .get(&event.work_item_id)
                    .is_some_and(|(through, item)| {
                        // A compacted timestamp proves folded state, but cannot
                        // prove a different host's audit was ever observed.
                        // Admit missing host provenance once; represented or
                        // explicitly detached containers still converge.
                        let unseen_host = event.is_successor_supersession()
                            && event.execution_container.as_ref().is_some_and(|container| {
                                !item.execution_containers.iter().any(|known| {
                                    known.worktree_path == container.worktree_path
                                        && workspace_execution_container_same(known, container)
                                }) && !detachments.get(&item.id).is_some_and(|removed| {
                                    removed.iter().any(|known| {
                                        workspace_execution_container_same(known, container)
                                    })
                                })
                            });
                        event.updated_at <= *through && !unseen_host
                    });
            if already_folded {
                report.skipped_duplicate += 1;
            }
            !already_folded
        });
    }
    if incoming.is_empty() {
        return Ok((report, None));
    }

    // Keep the existing per-run accounting behavior, then independently
    // materialize the canonical result from accepted history plus this batch.
    // A source discovered in a later run may contain an earlier event, so
    // applying only to the hot projection would make source arrival order
    // decide Session ownership.
    let mut incrementally_reported = previous.clone();
    fold_work_events(
        &mut incrementally_reported,
        &seen_event_ids,
        incoming.clone(),
        &mut report,
    );
    let replayable = incoming
        .into_iter()
        .filter(|(event, _)| {
            event.is_successor_supersession()
                || seen_event_ids.contains(&event.id)
                || previous
                    .work_items
                    .iter()
                    .find(|item| item.id == event.work_item_id)
                    .and_then(terminal_close_time)
                    .is_none_or(|closed_at| event.updated_at > closed_at)
        })
        .collect();
    let mut projection = refold_work_events_projection_with_keys(&previous, replayable)?;
    snapshot.apply_detachments(&mut projection)?;
    let changed = !work_item_sets_equal(&projection, &previous);
    reconcile_refold_report(
        &previous,
        &projection,
        &seen_event_ids,
        changed,
        &mut report,
    );
    if changed {
        projection.updated_at = UtcTimestamp::now();
    }
    Ok((report, changed.then_some(projection)))
}

fn work_item_sets_equal(left: &WorkItemsProjection, right: &WorkItemsProjection) -> bool {
    let mut left_items = left.work_items.iter().collect::<Vec<_>>();
    let mut right_items = right.work_items.iter().collect::<Vec<_>>();
    left_items.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    right_items.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    left_items == right_items
}

/// Deterministically replay accepted projection history together with newly
/// durable events. Used by the intake path and by terminal-write recovery so
/// both honor the same global chronology across process runs.
pub(crate) fn refold_work_events_projection(
    previous: &WorkItemsProjection,
    incoming: Vec<WorkEvent>,
) -> Result<WorkItemsProjection> {
    let incoming = incoming
        .into_iter()
        .map(|event| {
            let stable_key = serde_json::to_string(&event).map_err(|error| {
                GwtError::Other(format!("work events replay stable key: {error}"))
            })?;
            Ok((event, stable_key))
        })
        .collect::<Result<Vec<_>>>()?;
    refold_work_events_projection_with_keys(previous, incoming)
}

pub(crate) fn refold_work_events_projection_with_keys(
    previous: &WorkItemsProjection,
    incoming: Vec<(WorkEvent, String)>,
) -> Result<WorkItemsProjection> {
    let legacy_items = previous
        .work_items
        .iter()
        .filter(|item| item.events.is_empty() || item.legacy_metadata_authoritative)
        .cloned()
        .collect::<Vec<_>>();
    let mut all_events = previous
        .work_items
        .iter()
        .flat_map(|item| item.events.iter().cloned())
        .map(|event| {
            let stable_key = serde_json::to_string(&event).map_err(|error| {
                GwtError::Other(format!("work events history stable key: {error}"))
            })?;
            Ok((event, stable_key))
        })
        .collect::<Result<Vec<_>>>()?;
    all_events.extend(incoming);

    let mut rebuilt = WorkItemsProjection::empty(previous.updated_at);
    let mut replay_report = WorkEventsIntakeReport::default();
    fold_work_events(
        &mut rebuilt,
        &HashSet::new(),
        all_events,
        &mut replay_report,
    );
    for item in legacy_items {
        merge_eventless_legacy_item(&mut rebuilt, item);
    }

    // A duplicate event from another source may have contributed only an
    // execution container. Retain it only while the canonical copy of that
    // exact event remains accepted after the chronological refold.
    let previous_provenance = previous
        .work_items
        .iter()
        .flat_map(|item| {
            item.duplicate_event_containers
                .iter()
                .flat_map(move |(event_id, entries)| {
                    entries
                        .iter()
                        .cloned()
                        .map(move |entry| (item.id.clone(), event_id.clone(), entry))
                })
        })
        .collect::<Vec<_>>();
    for (work_item_id, event_id, provenance) in previous_provenance {
        let canonical_remains = rebuilt.work_items.iter().any(|item| {
            item.id == work_item_id && item.events.iter().any(|event| event.id == event_id)
        });
        if !canonical_remains {
            continue;
        }
        if provenance.event().is_some_and(|event| {
            event.work_item_id != work_item_id || rebuilt.would_reject_session_attach(event)
        }) {
            continue;
        }
        let Some(container) = provenance.container().cloned() else {
            continue;
        };
        let Some(item) = rebuilt
            .work_items
            .iter_mut()
            .find(|item| item.id == work_item_id)
        else {
            continue;
        };
        if !item
            .execution_containers
            .iter()
            .any(|existing| workspace_execution_container_same(existing, &container))
        {
            item.execution_containers.push(container.clone());
        }
        let entries = item.duplicate_event_containers.entry(event_id).or_default();
        if !entries.contains(&provenance) {
            entries.push(provenance);
        }
    }
    rebuilt
        .work_items
        .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
    Ok(rebuilt)
}

fn reconcile_refold_report(
    previous: &WorkItemsProjection,
    rebuilt: &WorkItemsProjection,
    previous_event_ids: &HashSet<String>,
    changed: bool,
    report: &mut WorkEventsIntakeReport,
) {
    if !changed {
        report.skipped_duplicate += report.applied;
        report.applied = 0;
        return;
    }

    let newly_accepted = rebuilt
        .work_items
        .iter()
        .flat_map(|item| item.events.iter())
        .filter(|event| !previous_event_ids.contains(&event.id))
        .map(|event| event.id.as_str())
        .collect::<HashSet<_>>()
        .len();
    let required_applied = newly_accepted.max(1);
    if required_applied <= report.applied {
        return;
    }
    let mut remaining = required_applied - report.applied;
    let from_duplicates = remaining.min(report.skipped_duplicate);
    report.skipped_duplicate -= from_duplicates;
    remaining -= from_duplicates;
    let from_terminal = remaining.min(report.skipped_terminal);
    report.skipped_terminal -= from_terminal;
    report.applied = required_applied;

    debug_assert_ne!(previous.work_items, rebuilt.work_items);
}

/// Rebuild the event-derived projection with the current deterministic fold.
/// Shared logs reject close kinds; the machine-local lifecycle log accepts
/// close events and their auxiliary updates, and is parsed strictly so a
/// damaged local record never gets silently dropped. Eventless legacy rows are
/// carried forward as authoritative local metadata.
pub fn rebuild_work_events_contents<'a>(
    work_items_path: &Path,
    shared_contents: impl IntoIterator<Item = &'a str>,
    close_content: Option<&str>,
) -> Result<WorkEventsIntakeReport> {
    let snapshot = WorkItemsIntakeSnapshot::capture(work_items_path, None)?;
    let shared_sources = shared_contents
        .into_iter()
        .map(|content| SharedWorkEventsSource::new(content, None))
        .collect::<Vec<_>>();
    publish_rebuilt_work_events(
        &snapshot,
        snapshot.projection(),
        shared_sources,
        close_content,
        true,
    )
}

/// Rebuild using the machine-local lifecycle log at `close_path`. The file is
/// snapshotted under the projection lock and checked again before publication,
/// so a concurrent terminal writer is never overwritten by this rebuild.
pub fn rebuild_work_events_paths<'a>(
    work_items_path: &Path,
    shared_contents: impl IntoIterator<Item = &'a str>,
    close_path: Option<&Path>,
) -> Result<WorkEventsIntakeReport> {
    rebuild_work_events_with_shared_loader(
        work_items_path,
        || {
            Ok((
                shared_contents
                    .into_iter()
                    .map(|content| SharedWorkEventsSource::new(content, None))
                    .collect(),
                (),
            ))
        },
        close_path,
        true,
    )
    .map(|(report, _, _)| report)
}

/// Publications a healthy loader-based rebuild repeats after a concurrent Works
/// writer before it gives up and leaves discovery to the caller's next pass.
pub const REBUILD_PUBLICATION_RETRIES: usize = 3;

/// Capture authoritative state before loading mutable shared sources, then run
/// the loader and heavy preparation without the Work lock. Byte comparison at
/// publication rejects concurrent writers. A healthy rebuild then captures the
/// winning state and publishes the same loaded sources again, at most
/// [`REBUILD_PUBLICATION_RETRIES`] times; the report counts those retries and
/// the caller must run another intake pass, because an event written after its
/// source was read is missing from that publication. Past the bound, and for
/// recovery, the error stands: callers must not advance fingerprints on it and
/// should retry discovery on their next poll.
/// Proof recovery must be admitted against the caller's complete source inventory;
/// otherwise proof loss discovered after the earlier decision is refused.
pub fn rebuild_work_events_with_shared_loader<F, T>(
    work_items_path: &Path,
    load_shared_contents: F,
    close_path: Option<&Path>,
    allow_close_proof_recovery: bool,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
{
    rebuild_work_events_with_publication_retries(
        work_items_path,
        load_shared_contents,
        close_path,
        allow_close_proof_recovery,
        REBUILD_PUBLICATION_RETRIES,
    )
}

/// [`rebuild_work_events_with_shared_loader`] with an explicit bound on how
/// often the loaded sources are published again after a concurrent writer.
/// Zero keeps the first conflict fatal.
pub fn rebuild_work_events_with_publication_retries<F, T>(
    work_items_path: &Path,
    load_shared_contents: F,
    close_path: Option<&Path>,
    allow_close_proof_recovery: bool,
    publication_retries: usize,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
{
    rebuild_work_events_with_admission(
        work_items_path,
        load_shared_contents,
        close_path,
        allow_close_proof_recovery,
        false,
        publication_retries,
    )
}

/// Replace the sources of a healthy projection using previously ingested
/// immutable groups. A missing or damaged captured projection needs a new
/// discovery pass with complete live sources before it can be recovered.
pub fn replace_healthy_work_events_with_shared_loader<F, T>(
    work_items_path: &Path,
    load_shared_contents: F,
    close_path: Option<&Path>,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
{
    replace_healthy_work_events_with_publication_retries(
        work_items_path,
        load_shared_contents,
        close_path,
        REBUILD_PUBLICATION_RETRIES,
    )
}

/// [`replace_healthy_work_events_with_shared_loader`] with an explicit bound on
/// how often the loaded sources are published again after a concurrent writer.
/// Zero keeps the first conflict fatal.
pub fn replace_healthy_work_events_with_publication_retries<F, T>(
    work_items_path: &Path,
    load_shared_contents: F,
    close_path: Option<&Path>,
    publication_retries: usize,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
{
    rebuild_work_events_with_admission(
        work_items_path,
        load_shared_contents,
        close_path,
        false,
        true,
        publication_retries,
    )
}

fn rebuild_work_events_with_admission<F, T>(
    work_items_path: &Path,
    load_shared_contents: F,
    close_path: Option<&Path>,
    allow_close_proof_recovery: bool,
    require_healthy: bool,
    publication_retries: usize,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
{
    let mut snapshot = WorkItemsIntakeSnapshot::capture(work_items_path, close_path)?;
    let mut previous = snapshot.projection();
    if require_healthy && !matches!(&previous, Ok(Some(_))) {
        return Err(GwtError::Other(
            "work events replacement requires a healthy Works projection; retry full discovery"
                .into(),
        ));
    }
    let (shared_contents, loaded_metadata) = load_shared_contents()?;
    let mut retries = 0;
    loop {
        match publish_rebuild_attempt(
            &snapshot,
            previous,
            &shared_contents,
            allow_close_proof_recovery,
        ) {
            Ok((mut report, close_fingerprint)) => {
                report.publication_retries = retries;
                return Ok((report, loaded_metadata, close_fingerprint));
            }
            // The sources took minutes to validate and a writer superseded only
            // the Works state. Capture that winner and fold the same validated
            // sources onto it instead of discarding them. Recovery is excluded:
            // it was admitted against the first snapshot's complete inventory.
            Err(GwtError::WorkEventsIntakeSnapshotChanged)
                if !allow_close_proof_recovery && retries < publication_retries =>
            {
                retries += 1;
                snapshot = WorkItemsIntakeSnapshot::capture(work_items_path, close_path)?;
                previous = snapshot.projection();
                if !matches!(&previous, Ok(Some(_))) {
                    return Err(GwtError::WorkEventsIntakeSnapshotChanged);
                }
                tracing::info!(
                    retries,
                    "work events rebuild: Works changed while sources loaded; republishing onto the new snapshot"
                );
            }
            Err(error) => return Err(error),
        }
    }
}

/// One publication of already loaded sources against one captured snapshot.
fn publish_rebuild_attempt(
    snapshot: &WorkItemsIntakeSnapshot,
    previous: Result<Option<WorkItemsProjection>>,
    shared_contents: &[SharedWorkEventsSource],
    allow_close_proof_recovery: bool,
) -> Result<(WorkEventsIntakeReport, Option<String>)> {
    // If a writer already superseded the snapshot, folding the stale ledger
    // buys nothing.
    if !allow_close_proof_recovery
        && matches!(&previous, Ok(Some(_)))
        && snapshot.input_length_changed()
    {
        return Err(GwtError::WorkEventsIntakeSnapshotChanged);
    }
    let close_content = snapshot.local_content()?;
    let close_fingerprint = close_content.map(content_fingerprint);
    #[cfg(test)]
    BEFORE_REBUILD_PUBLICATION.with(|slot| {
        if let Some(writer) = slot.borrow_mut().as_mut() {
            writer();
        }
    });
    let report = publish_rebuilt_work_events(
        snapshot,
        previous,
        shared_contents.iter().cloned(),
        close_content,
        allow_close_proof_recovery,
    )?;
    Ok((report, close_fingerprint))
}

#[cfg(test)]
thread_local! {
    /// Runs before every publication attempt of a loader-based rebuild.
    static BEFORE_REBUILD_PUBLICATION: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Explicit proof-only repair from the caller's complete shared-source inventory.
/// The caller authenticates the target and holds its owner/Session authority
/// lease. Candidate validation runs before compaction; publication revalidation
/// runs under the final Work writer lock after snapshot and transaction checks.
/// No lifecycle event or source file is written, and rejected close identities
/// must never acquire proof merely because they occur in the local log.
pub fn repair_work_events_with_shared_loader<F, T, V, G>(
    works_path: &Path,
    target_work_id: &str,
    load_shared_contents: F,
    close_path: Option<&Path>,
    validate_candidate: V,
    before_publication: G,
) -> Result<(WorkEventsIntakeReport, T, Option<String>)>
where
    F: FnOnce() -> Result<(Vec<SharedWorkEventsSource>, T)>,
    V: FnOnce(&WorkItemsProjection) -> Result<()>,
    G: FnOnce() -> Result<()>,
{
    let snapshot = WorkItemsIntakeSnapshot::capture_for_container_repair(works_path, close_path)?;
    let previous = snapshot.raw_projection()?.ok_or_else(|| {
        GwtError::Other("close proof repair refused: existing Works projection is required".into())
    })?;
    let was_active = unique_close_proof_repair_target(&previous, target_work_id)?.status_category
        == WorkspaceStatusCategory::Active;
    let (shared_contents, metadata) = load_shared_contents()?;
    let close_content = snapshot.local_content()?;
    let close_fingerprint = close_content.map(content_fingerprint);
    let (report, mut candidate, _) =
        prepare_rebuilt_work_events(Ok(Some(previous)), shared_contents, close_content)?;
    if report.skipped_invalid > 0 || report.skipped_opaque > 0 {
        return Err(GwtError::Other(
            "close proof repair refused: complete readable event history is required".into(),
        ));
    }
    snapshot.apply_detachments(&mut candidate)?;
    let target = unique_close_proof_repair_target(&candidate, target_work_id)?;
    if target.status_category != WorkspaceStatusCategory::Done {
        return Err(GwtError::Other(
            "close proof repair refused: complete replay must establish the exact Done Work".into(),
        ));
    }
    let mut accepted_durable_done = false;
    if let Some(content) = close_content {
        let accepted_events = target
            .events
            .iter()
            .map(|event| (event.id.as_str(), event))
            .collect::<HashMap<_, _>>();
        for (durable, _) in collect_machine_local_work_events(content)? {
            let accepted = accepted_events.get(durable.id.as_str());
            if durable.work_item_id != target_work_id && accepted.is_none() {
                continue;
            }
            if !accepted.is_some_and(|event| {
                machine_local_close_event_matches_projected_lifecycle(&durable, event)
                    && durable.source_operation == event.source_operation
                    && durable.authority_class == event.authority_class
                    && durable.execution_generation == event.execution_generation
                    && durable.recovery == event.recovery
            }) {
                return Err(GwtError::Other(format!(
                    "close proof repair refused: local event {} was not accepted by complete replay",
                    durable.id
                )));
            }
            accepted_durable_done |= durable.kind == WorkEventKind::Done;
        }
    }
    if was_active && !accepted_durable_done {
        return Err(GwtError::Other(
            "close proof repair refused: Active Work requires an accepted durable Done close"
                .into(),
        ));
    }
    validate_candidate(&candidate)?;
    let prepared = snapshot.prepare_rebuilt(candidate)?;
    snapshot.commit_repair_with_preflight(Some(&prepared), before_publication)?;
    Ok((report, metadata, close_fingerprint))
}

fn unique_close_proof_repair_target<'a>(
    projection: &'a WorkItemsProjection,
    work_id: &str,
) -> Result<&'a WorkItem> {
    let mut targets = projection
        .work_items
        .iter()
        .filter(|item| item.id == work_id);
    match (targets.next(), targets.next()) {
        (Some(target), None)
            if !target.discarded
                && matches!(
                    target.status_category,
                    WorkspaceStatusCategory::Active | WorkspaceStatusCategory::Done
                ) =>
        {
            Ok(target)
        }
        _ => Err(GwtError::Other(
            "close proof repair refused: exactly one non-Discarded Active or Done Work is required"
                .into(),
        )),
    }
}

fn publish_rebuilt_work_events(
    snapshot: &WorkItemsIntakeSnapshot,
    previous: Result<Option<WorkItemsProjection>>,
    shared_sources: impl IntoIterator<Item = SharedWorkEventsSource>,
    close_content: Option<&str>,
    allow_close_proof_recovery: bool,
) -> Result<WorkEventsIntakeReport> {
    let proof_recovery = match &previous {
        Ok(Some(projection)) => {
            snapshot.close_projection_needs_rebuild(projection, close_content)?
        }
        _ => false,
    };
    if proof_recovery && !allow_close_proof_recovery {
        return Err(GwtError::Other(
            "close projection proof recovery was not admitted against complete event sources; retry the next poll".into(),
        ));
    }
    let (report, projection, corrupt_state) =
        prepare_rebuilt_work_events(previous, shared_sources, close_content)?;
    if proof_recovery && (report.skipped_invalid > 0 || report.skipped_opaque > 0) {
        return Err(GwtError::Other(
            "close projection proof recovery refused: complete readable event history is required"
                .into(),
        ));
    }
    let prepared = snapshot.prepare_rebuilt(projection)?;
    snapshot.commit(Some(&prepared))?;
    if let Some(error) = corrupt_state {
        tracing::warn!(%error, "work events rebuild: recovered corrupt projection from complete event history");
    }
    Ok(report)
}

/// Issue #3524 (folded into #3606): fold the records of absorbed stores into
/// this store's own projection without taking the projection lock, for a
/// caller that already holds it across a wider transaction.
///
/// The store consolidation has to hold the `works.lock` of the canonical store
/// *and* of every store it quarantines for the whole move-then-fold sequence.
/// Re-entering `with_workspace_work_items_lock` from inside that transaction
/// would deadlock against the lock the caller already owns, so this entry point
/// is lock-free by contract.
///
/// The stored projection is the base, not an input to be reproduced: its events
/// live in worktree shards and the history corpus, which the caller does not
/// read. `close_content` still has to hold this store's complete machine-local
/// log, because the published close proof is built from this fold alone.
///
/// `extra_legacy_items` are eventless rows from another store's projection.
/// They merge exactly like this store's own eventless rows, which is what keeps
/// a legacy Work that never had a durable event from disappearing in the fold.
pub(crate) fn absorb_work_events_contents_locked<'a>(
    work_items_path: &Path,
    shared_contents: impl IntoIterator<Item = &'a str>,
    close_content: Option<&str>,
    extra_legacy_items: Vec<WorkItem>,
) -> Result<()> {
    let previous = load_workspace_work_items_from_path(work_items_path)?
        .unwrap_or_else(|| WorkItemsProjection::empty(UtcTimestamp::now()));
    let mut incoming = collect_shared_work_event_sources(
        shared_contents
            .into_iter()
            .map(|content| SharedWorkEventsSource::new(content, None)),
        &mut WorkEventsIntakeReport::default(),
    )?;
    if let Some(content) = close_content {
        incoming.extend(collect_machine_local_work_events(content)?);
    }
    let mut projection = refold_work_events_projection_with_keys(&previous, incoming)?;
    // This store's own eventless rows are already in, so when a consolidation
    // carries a row for the same id from another store the local snapshot is
    // the one that establishes the legacy base and the foreign row merges into
    // it.
    for item in extra_legacy_items {
        merge_eventless_legacy_item(&mut projection, item);
    }
    projection
        .work_items
        .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
    projection.updated_at = UtcTimestamp::now();
    crate::workspace_projection::apply_workspace_container_detachments(
        work_items_path,
        &mut projection,
    )?;
    crate::workspace_projection::save_workspace_work_items_projection_after_rebuild(
        work_items_path,
        &projection,
    )
}

fn prepare_rebuilt_work_events(
    previous: Result<Option<WorkItemsProjection>>,
    shared_sources: impl IntoIterator<Item = SharedWorkEventsSource>,
    close_content: Option<&str>,
) -> Result<(
    WorkEventsIntakeReport,
    WorkItemsProjection,
    Option<WorkspaceStateLoadError>,
)> {
    let mut corrupt_state = None;
    let previous = match previous {
        Ok(previous) => previous,
        Err(GwtError::WorkspaceStateLoad(error))
            if error.kind == WorkspaceStateLoadErrorKind::Malformed =>
        {
            corrupt_state = Some(error);
            None
        }
        Err(error) => return Err(error),
    };
    let previous_updated_at = previous.as_ref().map(|projection| projection.updated_at);
    let closes_beside_pr_record = previous
        .iter()
        .flat_map(|projection| &projection.work_items)
        .flat_map(closes_beside_pr_record)
        .cloned()
        .collect::<Vec<_>>();
    let eventless_items = previous
        .into_iter()
        .flat_map(|projection| projection.work_items)
        .filter(|item| item.events.is_empty() || item.legacy_metadata_authoritative)
        .collect::<Vec<_>>();

    let mut report = WorkEventsIntakeReport::default();
    let mut incoming = collect_shared_work_event_sources(shared_sources, &mut report)?;
    if let Some(content) = close_content {
        incoming.extend(collect_machine_local_work_events(content)?);
    }
    if !closes_beside_pr_record.is_empty() {
        let known = incoming
            .iter()
            .map(|(event, _)| event.id.clone())
            .collect::<HashSet<_>>();
        for close in closes_beside_pr_record {
            if known.contains(&close.id) {
                continue;
            }
            let stable_key = serde_json::to_string(&close).map_err(|error| {
                GwtError::Other(format!("stored work close stable key: {error}"))
            })?;
            incoming.push((close, stable_key));
        }
    }

    if let Some(error) = &corrupt_state {
        if incoming.is_empty() || report.skipped_invalid > 0 || report.skipped_opaque > 0 {
            let mut error = error.clone();
            error
                .message
                .push_str("; recovery refused: complete readable event history is required");
            return Err(error.into());
        }
    }

    let initial_updated_at = incoming
        .iter()
        .map(|(event, _)| event.updated_at)
        .min()
        .or(previous_updated_at)
        .unwrap_or_else(UtcTimestamp::now);
    let mut projection = WorkItemsProjection::empty(initial_updated_at);
    fold_work_events(&mut projection, &HashSet::new(), incoming, &mut report);
    for item in eventless_items {
        merge_eventless_legacy_item(&mut projection, item);
    }
    projection
        .work_items
        .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
    projection.updated_at = UtcTimestamp::now();
    Ok((report, projection, corrupt_state))
}

/// Issue #9838: the closes made here that a Work stores beside the PR record
/// of a finished host. That record used to keep the Work closed, so nobody
/// noticed when the close log lost the real close; the stored copy may be the
/// last one.
fn closes_beside_pr_record(item: &WorkItem) -> impl Iterator<Item = &WorkEvent> {
    let closed_by_pr = item.is_terminal()
        && item.events.iter().any(|event| {
            event.kind == WorkEventKind::Pr
                && event.status_category == Some(WorkspaceStatusCategory::Done)
        });
    item.events.iter().filter(move |event| {
        closed_by_pr && matches!(event.kind, WorkEventKind::Done | WorkEventKind::Discard)
    })
}

fn collect_shared_work_event_sources(
    sources: impl IntoIterator<Item = SharedWorkEventsSource>,
    report: &mut WorkEventsIntakeReport,
) -> Result<Vec<(WorkEvent, String)>> {
    collect_shared_work_event_sources_with_decoder(
        sources,
        report,
        decode_workspace_work_event_line,
    )
}

fn collect_shared_work_event_sources_with_decoder<F>(
    sources: impl IntoIterator<Item = SharedWorkEventsSource>,
    report: &mut WorkEventsIntakeReport,
    mut decode: F,
) -> Result<Vec<(WorkEvent, String)>>
where
    F: FnMut(&[u8]) -> Result<DecodedWorkspaceWorkEvent>,
{
    // A shard offered by many worktrees or refs still has one immutable payload.
    // Retain its first source for diagnostics. Only rooted contexts can change
    // the meaning of a portable "." in that payload.
    struct Shard {
        content: Arc<str>,
        first_context: Option<Arc<WorkspaceExecutionContainerRef>>,
        rooted_contexts: Vec<Arc<WorkspaceExecutionContainerRef>>,
        copies: usize,
    }
    let mut grouped = Vec::<Shard>::new();
    let mut group_by_identity = HashMap::new();
    for source in sources {
        let identity = Arc::as_ptr(&source.content) as *const ();
        let index = *group_by_identity.entry(identity).or_insert_with(|| {
            grouped.push(Shard {
                content: source.content,
                first_context: source.source_execution_container.clone(),
                rooted_contexts: Vec::new(),
                copies: 0,
            });
            grouped.len() - 1
        });
        let shard = &mut grouped[index];
        shard.copies += 1;
        if let Some(context) = source
            .source_execution_container
            .filter(|c| c.worktree_path.is_some())
        {
            shard.rooted_contexts.push(context);
        }
    }
    drop(group_by_identity);

    let mut incoming = Vec::new();
    // Issue #4371: one shard is offered once per origin ref that holds it
    // (701 refs peaked the rebuild at 4.7 GB). The fold keeps the canonical
    // event, and the first identical duplicate records its provenance; any
    // further identical copy is a no-op it would only count as a duplicate.
    let mut copies_by_stable_key = HashMap::<String, u8>::new();
    for shard in grouped {
        let multiplicity = shard.copies;
        for line in shard
            .content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            let mut event = match decode(line.as_bytes()) {
                Ok(DecodedWorkspaceWorkEvent::Known(event)) => *event,
                Ok(DecodedWorkspaceWorkEvent::Opaque) => {
                    report.skipped_opaque += multiplicity;
                    continue;
                }
                Err(error) => {
                    report.skipped_invalid += multiplicity;
                    tracing::warn!(%error, multiplicity, "work events intake: skipping malformed line");
                    continue;
                }
            };
            let mut collect = |event: WorkEvent, count| {
                // A legacy supersession id can be bound to the resolved path.
                if is_close_kind(&event) {
                    report.skipped_close_kind += count;
                    return Ok(());
                }
                if event.execution_container.is_none() {
                    warn_containerless_event_once(&event, shard.first_context.as_deref());
                }
                collect_shared_work_event_copies(
                    event,
                    count,
                    &mut copies_by_stable_key,
                    &mut incoming,
                    report,
                )
            };
            if multiplicity == 1 {
                let context = shard.first_context.as_deref();
                resolve_workspace_work_event_container(
                    &mut event,
                    context.and_then(|context| context.worktree_path.as_deref()),
                    context.and_then(|context| context.branch.as_deref()),
                );
                collect(event, 1)?;
                continue;
            }
            let Some(portable) = event
                .execution_container
                .as_ref()
                .filter(|container| container.worktree_path.as_deref() == Some(Path::new(".")))
            else {
                collect(event, multiplicity)?;
                continue;
            };
            // Group by the spelling that reaches the JSON wire. Mismatched
            // checkouts and rootless refs all resolve the marker to no path.
            // The fold orders the resulting variants by their stable JSON keys.
            let mut by_root = BTreeMap::new();
            if multiplicity > shard.rooted_contexts.len() {
                by_root.insert(None, multiplicity - shard.rooted_contexts.len());
            }
            for context in &shard.rooted_contexts {
                let root = portable.work_event_source_root(
                    context.worktree_path.as_deref(),
                    context.branch.as_deref(),
                );
                *by_root.entry(root.map(Path::as_os_str)).or_default() += 1;
            }
            let mut roots = by_root.into_iter().peekable();
            while let Some((root, count)) = roots.next() {
                event
                    .execution_container
                    .as_mut()
                    .expect("portable container")
                    .worktree_path = root.map(PathBuf::from);
                if roots.peek().is_none() {
                    collect(event, count)?;
                    break;
                }
                collect(event.clone(), count)?;
            }
        }
    }
    Ok(incoming)
}

fn collect_shared_work_event_copies(
    event: WorkEvent,
    multiplicity: usize,
    copies_by_stable_key: &mut HashMap<String, u8>,
    incoming: &mut Vec<(WorkEvent, String)>,
    report: &mut WorkEventsIntakeReport,
) -> Result<()> {
    let stable_key = serde_json::to_string(&event)
        .map_err(|error| GwtError::Other(format!("work events intake stable key: {error}")))?;
    let copies = copies_by_stable_key.get(&stable_key).copied().unwrap_or(0);
    let accepted = multiplicity.min(usize::from(2 - copies));
    report.skipped_duplicate += multiplicity - accepted;
    if accepted > 0 {
        copies_by_stable_key.insert(stable_key.clone(), copies + accepted as u8);
        if accepted == 2 {
            incoming.push((event.clone(), stable_key.clone()));
        }
        incoming.push((event, stable_key));
    }
    Ok(())
}

/// Reader aliases, retries and rebuilds may decode the same historical event.
/// Diagnose it once per process without changing the accepted history or cache.
fn warn_containerless_event_once(
    event: &WorkEvent,
    source: Option<&WorkspaceExecutionContainerRef>,
) {
    if !tracing::enabled!(tracing::Level::WARN) {
        return;
    }
    static REPORTED_EVENTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = {
        let mut reported = REPORTED_EVENTS
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reported.contains(&event.id) {
            false
        } else {
            reported.insert(event.id.clone())
        }
    };
    if first {
        tracing::warn!(
            event_id = %event.id,
            work_item_id = %event.work_item_id,
            source = ?source,
            "work events intake: event has no explicit container; retaining history without a Work ref"
        );
    }
}

fn collect_machine_local_work_events(content: &str) -> Result<Vec<(WorkEvent, String)>> {
    collect_unfolded_machine_local_work_events(content, 0, |_, _, _| false, &mut 0)
}

/// The fields that decide whether intake drops a non-close row as already
/// folded (`prepare_ingested_work_events`).
#[derive(Deserialize)]
struct LocalFoldKey<'a> {
    #[serde(borrow)]
    id: std::borrow::Cow<'a, str>,
    kind: WorkEventKind,
    #[serde(borrow)]
    work_item_id: std::borrow::Cow<'a, str>,
    updated_at: UtcTimestamp,
}

/// [`collect_machine_local_work_events`] without the rows `already_folded`
/// names, which are added to `skipped`. Only rows inside
/// `content[..validated]`, which an earlier pass decoded strictly, are judged
/// before their full decode; close kinds are never skipped.
fn collect_unfolded_machine_local_work_events(
    content: &str,
    validated: usize,
    already_folded: impl Fn(&str, &str, UtcTimestamp) -> bool,
    skipped: &mut usize,
) -> Result<Vec<(WorkEvent, String)>> {
    let at_line_end = validated == 0 || content.as_bytes().get(validated - 1) == Some(&b'\n');
    let validated = if at_line_end { validated } else { 0 };
    let (prefix, rest) = content.split_at(validated);
    let mut incoming = Vec::new();
    for (line, validated) in prefix
        .lines()
        .map(|line| (line, true))
        .chain(rest.lines().map(|line| (line, false)))
    {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if validated
            && serde_json::from_str::<LocalFoldKey<'_>>(line).is_ok_and(|key| {
                !matches!(
                    key.kind,
                    WorkEventKind::Pause | WorkEventKind::Done | WorkEventKind::Discard
                ) && already_folded(&key.id, &key.work_item_id, key.updated_at)
            })
        {
            *skipped += 1;
            continue;
        }
        let event: WorkEvent = serde_json::from_str(line)
            .map_err(|error| GwtError::Other(format!("machine-local close event json: {error}")))?;
        let stable_key = serde_json::to_string(&event)
            .map_err(|error| GwtError::Other(format!("work events intake stable key: {error}")))?;
        incoming.push((event, stable_key));
    }
    Ok(incoming)
}

fn fold_work_events(
    projection: &mut WorkItemsProjection,
    seen_event_ids: &HashSet<String>,
    mut incoming: Vec<(WorkEvent, String)>,
    report: &mut WorkEventsIntakeReport,
) {
    incoming.sort_by(|(left, left_key), (right, right_key)| {
        left.updated_at
            .cmp(&right.updated_at)
            .then_with(|| work_event_sort_rank(left.kind).cmp(&work_event_sort_rank(right.kind)))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left_key.cmp(right_key))
    });

    let mut event_groups = Vec::<Vec<WorkEvent>>::new();
    for (event, _) in incoming {
        let joins_last_tie = event_groups.last().is_some_and(|group| {
            let first = &group[0];
            first.id == event.id
                && first.updated_at == event.updated_at
                && work_event_sort_rank(first.kind) == work_event_sort_rank(event.kind)
        });
        if joins_last_tie {
            event_groups.last_mut().unwrap().push(event);
        } else {
            event_groups.push(vec![event]);
        }
    }

    // Applying events can append Works, but only finalization reorders them.
    // Index touched IDs lazily so a one-event intake still does one lookup.
    let mut work_positions = HashMap::new();
    let mut processed_event_ids = seen_event_ids.clone();
    let mut reported_applied_event_ids = HashSet::new();
    for mut events in event_groups {
        let event_id = events[0].id.clone();
        if processed_event_ids.contains(&event_id) {
            let mut repaired = false;
            for event in events {
                if projection.would_reject_session_attach(&event) {
                    warn_rejected_session_conflict(&event);
                    report.skipped_duplicate += 1;
                } else if repair_duplicate_event_container(projection, &event) {
                    repaired = true;
                } else {
                    report.skipped_duplicate += 1;
                }
            }
            if repaired && reported_applied_event_ids.insert(event_id) {
                report.applied += 1;
            }
            continue;
        }

        let event_count = events.len();
        let duplicate_count = event_count.saturating_sub(1);
        let Some(canonical_index) = events
            .iter()
            .position(|event| !projection.would_reject_session_attach(event))
        else {
            if let Some(rejected) = events.first() {
                warn_rejected_session_conflict(rejected);
            }
            report.skipped_duplicate += event_count;
            continue;
        };

        let event = events.remove(canonical_index);
        let existing_index = work_positions
            .get(&event.work_item_id)
            .copied()
            .or_else(|| {
                let index = projection
                    .work_items
                    .iter()
                    .position(|item| item.id == event.work_item_id)?;
                work_positions.insert(event.work_item_id.clone(), index);
                Some(index)
            });
        let terminal_cutoff =
            existing_index.and_then(|index| terminal_close_time(&projection.work_items[index]));
        if let Some(closed_at) = terminal_cutoff {
            // Structural lineage audits from another host may share a close
            // instant or arrive later with an earlier timestamp. They cannot
            // reopen Work and must retain both hosts' immutable provenance.
            if event.updated_at <= closed_at && !event.is_successor_supersession() {
                report.skipped_terminal += 1;
                report.skipped_duplicate += duplicate_count;
                continue;
            }
        }
        if projection.apply_event_at(event, existing_index, true) == WorkEventApplyOutcome::Applied
        {
            if existing_index.is_none() {
                let index = projection.work_items.len() - 1;
                work_positions.insert(projection.work_items[index].id.clone(), index);
            }
            if reported_applied_event_ids.insert(event_id.clone()) {
                report.applied += 1;
            }
            processed_event_ids.insert(event_id);
        } else {
            report.skipped_duplicate += event_count;
            continue;
        }
        for duplicate in events {
            if projection.would_reject_session_attach(&duplicate) {
                warn_rejected_session_conflict(&duplicate);
                report.skipped_duplicate += 1;
            } else if !repair_duplicate_event_container(projection, &duplicate) {
                report.skipped_duplicate += 1;
            }
        }
    }
    projection.finalize_event_batch();
}

fn merge_eventless_legacy_item(projection: &mut WorkItemsProjection, mut legacy: WorkItem) {
    // Issue #4508: a compacted item keeps deriving its replay base from
    // itself. Storing the copy back would re-add a duplicate of every field
    // the compaction just dropped, and a projection that gained a snapshot
    // counts as changed, so every pass would rewrite works.json without any
    // state change. Leaving the snapshot empty also preserves the watermark
    // that `WorkItem::events_compacted_through` reads back, which is what
    // stops the next intake pass from replaying the folded prefix. Read it
    // before forcing `legacy_metadata_authoritative`, which would otherwise
    // make an eventless legacy row look compacted.
    let retain_snapshot = legacy.events_compacted_through().is_none();
    legacy.legacy_metadata_authoritative = true;
    let legacy_snapshot_at = legacy
        .legacy_metadata_snapshot_at
        .unwrap_or(legacy.updated_at);
    legacy.legacy_metadata_snapshot_at = Some(legacy_snapshot_at);
    let immutable_snapshot = legacy.legacy_metadata_snapshot.clone().unwrap_or_else(|| {
        let mut snapshot = legacy.clone();
        snapshot.events.clear();
        snapshot.legacy_metadata_snapshot = None;
        snapshot.duplicate_event_containers.clear();
        Box::new(snapshot)
    });
    let mut legacy_base = (*immutable_snapshot).clone();
    legacy_base.events.clear();
    legacy_base.legacy_metadata_snapshot = retain_snapshot.then(|| immutable_snapshot.clone());
    legacy_base.legacy_metadata_authoritative = true;
    legacy_base.legacy_metadata_snapshot_at = Some(legacy_snapshot_at);
    legacy_base.duplicate_event_containers.clear();
    let Some(rebuilt) = projection
        .work_items
        .iter_mut()
        .find(|item| item.id == legacy.id)
    else {
        projection.work_items.push(legacy_base);
        return;
    };

    let rebuilt_events = std::mem::take(&mut rebuilt.events);
    let newer_events = rebuilt_events
        .iter()
        .filter(|event| event.updated_at > legacy_snapshot_at)
        .cloned()
        .collect::<Vec<_>>();
    let mut snapshot_projection = WorkItemsProjection {
        updated_at: legacy_base.updated_at,
        work_items: vec![legacy_base],
    };
    for event in newer_events {
        snapshot_projection.apply_event(event);
    }
    let mut legacy = snapshot_projection.work_items.pop().unwrap();
    legacy.legacy_metadata_snapshot = retain_snapshot.then_some(immutable_snapshot);
    legacy.legacy_metadata_authoritative = true;
    legacy.legacy_metadata_snapshot_at = Some(legacy_snapshot_at);
    legacy.events = rebuilt_events;
    for agent in std::mem::take(&mut rebuilt.agents) {
        if !legacy
            .agents
            .iter()
            .any(|existing| existing.session_id == agent.session_id)
        {
            legacy.agents.push(agent);
        }
    }
    for container in std::mem::take(&mut rebuilt.execution_containers) {
        if !legacy
            .execution_containers
            .iter()
            .any(|existing| workspace_execution_container_same(existing, &container))
        {
            legacy.execution_containers.push(container);
        }
    }
    for (event_id, provenance) in std::mem::take(&mut rebuilt.duplicate_event_containers) {
        let target = legacy
            .duplicate_event_containers
            .entry(event_id)
            .or_default();
        for entry in provenance {
            if entry.container().is_none() {
                continue;
            }
            if !target.contains(&entry) {
                target.push(entry);
            }
        }
    }
    for board_ref in std::mem::take(&mut rebuilt.board_refs) {
        if !legacy.board_refs.contains(&board_ref) {
            legacy.board_refs.push(board_ref);
        }
    }
    for related in std::mem::take(&mut rebuilt.related_work_item_ids) {
        if !legacy.related_work_item_ids.contains(&related) {
            legacy.related_work_item_ids.push(related);
        }
    }
    legacy.created_at = legacy.created_at.min(rebuilt.created_at);
    *rebuilt = legacy;
}

fn work_event_sort_rank(kind: WorkEventKind) -> u8 {
    match kind {
        WorkEventKind::Start => 0,
        WorkEventKind::Backfill => 1,
        WorkEventKind::Claim | WorkEventKind::Resume => 2,
        WorkEventKind::Update | WorkEventKind::Handoff | WorkEventKind::Pr => 3,
        WorkEventKind::Blocked | WorkEventKind::Split | WorkEventKind::Merge => 4,
        WorkEventKind::Pause | WorkEventKind::Done | WorkEventKind::Discard => 5,
    }
}

fn warn_rejected_session_conflict(event: &WorkEvent) {
    tracing::warn!(
        target: "gwt::workspace_projection",
        work_item_id = %event.work_item_id,
        session_id = event.agent_session_id.as_deref().unwrap_or_default(),
        event_kind = ?event.kind,
        "refused duplicate session attach: session already bound to a Work \
         with a conflicting git identity (Issue #3216)"
    );
}

fn repair_duplicate_event_container(
    projection: &mut WorkItemsProjection,
    event: &WorkEvent,
) -> bool {
    let Some(container) = event.execution_container.as_ref() else {
        return false;
    };
    let Some(item) = projection
        .work_items
        .iter_mut()
        .find(|item| item.id == event.work_item_id)
    else {
        return false;
    };
    if !item.events.iter().any(|existing| existing.id == event.id) {
        return false;
    }
    let mut changed = false;
    if !item
        .execution_containers
        .iter()
        .any(|existing| workspace_execution_container_same(existing, container))
    {
        item.execution_containers.push(container.clone());
        changed = true;
    }
    let provenance = DuplicateWorkEventProvenance::Event(Box::new(event.clone()));
    let entries = item
        .duplicate_event_containers
        .entry(event.id.clone())
        .or_default();
    if !entries.contains(&provenance) {
        entries.push(provenance);
        changed = true;
    }
    changed
}

/// Fingerprint cache mapping a source key (worktree path / ref name) to the
/// last-ingested source fingerprint. Callers may use a git blob oid, content
/// sha256, or immutable-file metadata bound to source/container identity.
/// Deleting the cache only costs re-reading sources; event-id dedup preserves
/// correctness.
///
/// Issue #4397: this is the logical view, and the shape of the legacy
/// single-file cache. It is persisted as a [`WorkEventsIntakeStore`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkEventsIntakeState {
    #[serde(default)]
    pub sources: BTreeMap<String, String>,
    #[serde(default)]
    pub projection_version: Option<String>,
}

impl WorkEventsIntakeState {
    /// True when `source` already ingested content with `fingerprint`.
    pub fn is_current(&self, source: &str, fingerprint: &str) -> bool {
        self.sources.get(source).map(String::as_str) == Some(fingerprint)
    }

    pub fn record(&mut self, source: impl Into<String>, fingerprint: impl Into<String>) {
        self.sources.insert(source.into(), fingerprint.into());
    }

    pub fn projection_is_current(&self, required: &str) -> bool {
        self.projection_version.as_deref() == Some(required)
    }

    pub fn record_projection_version(&mut self, version: impl Into<String>) {
        self.projection_version = Some(version.into());
    }
}

/// Load the whole intake state; a missing or corrupt store yields the default
/// state (the cache is advisory).
pub fn load_work_events_intake_state(path: &Path) -> WorkEventsIntakeState {
    WorkEventsIntakeStore::open(path)
        .to_state()
        .unwrap_or_default()
}

/// Replace the whole intake state.
pub fn save_work_events_intake_state(path: &Path, state: &WorkEventsIntakeState) -> Result<()> {
    let mut store = WorkEventsIntakeStore::open(path);
    store.clear();
    store.index.projection_version = state.projection_version.clone();
    store.index_dirty = true;
    let mut groups = BTreeMap::<&str, BTreeMap<String, String>>::new();
    for (key, fingerprint) in &state.sources {
        match work_events_intake_group_of(key) {
            Some(group) => {
                groups
                    .entry(group)
                    .or_default()
                    .insert(key.clone(), fingerprint.clone());
            }
            None => store.record(key.clone(), fingerprint.clone()),
        }
    }
    for (group, sources) in groups {
        store.set_group(group, None, sources);
    }
    store.save().map(|_| ())
}

const INTAKE_STORE_FORMAT: u32 = 2;
const WORKTREE_GROUP_PREFIX: &str = "worktree:";
const REF_GROUP_PREFIX: &str = "ref:";
const WORKTREE_EVENT_STORE_MARKERS: [&str; 2] = [".gwt/work/events", ".gwt\\work\\events"];

/// The group a source key belongs to (Issue #4397).
///
/// - `ref:<refname>:<tree path>` belongs to `ref:<refname>` (git refnames
///   cannot contain `:`);
/// - `worktree:<worktree>/.gwt/work/events…` belongs to `worktree:<worktree>`;
/// - anything else (the local lifecycle log, the source-list fingerprint) is
///   ungrouped and lives in the index.
pub fn work_events_intake_group_of(key: &str) -> Option<&str> {
    if let Some(rest) = key.strip_prefix(REF_GROUP_PREFIX) {
        let (refname, _) = rest.split_once(':')?;
        return Some(&key[..REF_GROUP_PREFIX.len() + refname.len()]);
    }
    if key.starts_with(WORKTREE_GROUP_PREFIX) {
        let marker = WORKTREE_EVENT_STORE_MARKERS
            .iter()
            .filter_map(|marker| key.rfind(marker))
            .max()?;
        let group = key[..marker].trim_end_matches(['/', '\\']);
        return (group.len() > WORKTREE_GROUP_PREFIX.len()).then_some(group);
    }
    None
}

/// One group's entry in the intake index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkEventsIntakeGroup {
    /// Identity of the scan whose sources the group holds. `None` until a
    /// scan verified them, so the next pass compares the group per source.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Number of source fingerprints the group holds.
    #[serde(default)]
    pub sources: usize,
    /// Size of the group file on disk.
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct IntakeIndex {
    format: u32,
    #[serde(default)]
    projection_version: Option<String>,
    #[serde(default)]
    ungrouped: BTreeMap<String, String>,
    #[serde(default)]
    groups: BTreeMap<String, WorkEventsIntakeGroup>,
}

#[derive(Deserialize)]
struct IntakeGroupFile {
    group: String,
    sources: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct IntakeGroupFileRef<'a> {
    group: &'a str,
    sources: &'a BTreeMap<String, String>,
}

/// What one [`WorkEventsIntakeStore::save`] wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkEventsIntakeSaveReport {
    pub groups_written: usize,
    pub bytes_written: u64,
}

/// The intake fingerprint cache, partitioned per source group (Issue #4397).
///
/// `<state>/index.json` holds each group's snapshot and size plus the
/// ungrouped keys; `<state>/groups/<sha256(group)>.json` holds one group's
/// fingerprints. A pass opens only the index, loads the groups whose snapshot
/// changed, and writes only the groups it changed, so its I/O follows the
/// changed sources instead of the whole history. The index is written last:
/// it is the commit point. A legacy flat `work-events-intake.json` is
/// migrated verbatim on open and retired by the first save.
pub struct WorkEventsIntakeStore {
    dir: PathBuf,
    legacy_path: PathBuf,
    retire_legacy: bool,
    prune_orphan_groups: bool,
    index: IntakeIndex,
    index_bytes: u64,
    index_dirty: bool,
    loaded: HashMap<String, Option<BTreeMap<String, String>>>,
    dirty_groups: BTreeSet<String>,
    removed_groups: BTreeSet<String>,
}

impl WorkEventsIntakeStore {
    /// Open the store belonging to the legacy state path `state_path`.
    pub fn open(state_path: &Path) -> Self {
        let mut store = Self {
            dir: state_path.with_extension(""),
            legacy_path: state_path.to_path_buf(),
            retire_legacy: false,
            prune_orphan_groups: false,
            index: IntakeIndex::default(),
            index_bytes: 0,
            index_dirty: false,
            loaded: HashMap::new(),
            dirty_groups: BTreeSet::new(),
            removed_groups: BTreeSet::new(),
        };
        if let Ok(body) = std::fs::read(store.index_path()) {
            match serde_json::from_slice::<IntakeIndex>(&body) {
                Ok(index) if index.format == INTAKE_STORE_FORMAT => {
                    store.index_bytes = body.len() as u64;
                    store.index = index;
                    // A legacy file beside a valid index was written by an
                    // older gwt after the migration. The index stays
                    // authoritative (dedup is event-id based), so the next
                    // save retires the leftover instead of keeping it forever.
                    store.retire_legacy = state_path.exists();
                    return store;
                }
                _ => store.prune_orphan_groups = true,
            }
        }
        let Ok(body) = std::fs::read(state_path) else {
            return store;
        };
        let Ok(legacy) = serde_json::from_slice::<WorkEventsIntakeState>(&body) else {
            return store;
        };
        let mut groups = BTreeMap::<String, BTreeMap<String, String>>::new();
        for (key, fingerprint) in legacy.sources {
            match work_events_intake_group_of(&key).map(str::to_owned) {
                Some(group) => {
                    groups.entry(group).or_default().insert(key, fingerprint);
                }
                None => {
                    store.index.ungrouped.insert(key, fingerprint);
                }
            }
        }
        for (group, sources) in groups {
            store.set_group(&group, None, sources);
        }
        store.index.projection_version = legacy.projection_version;
        store.index_dirty = true;
        store.retire_legacy = true;
        store.prune_orphan_groups = true;
        store
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn group_path(&self, group: &str) -> PathBuf {
        self.dir
            .join("groups")
            .join(format!("{}.json", content_fingerprint(group)))
    }

    pub fn projection_is_current(&self, required: &str) -> bool {
        self.index.projection_version.as_deref() == Some(required)
    }

    pub fn record_projection_version(&mut self, version: impl Into<String>) {
        let version = Some(version.into());
        if self.index.projection_version != version {
            self.index.projection_version = version;
            self.index_dirty = true;
        }
    }

    /// True when the ungrouped `key` already holds `fingerprint`.
    pub fn is_current(&self, key: &str, fingerprint: &str) -> bool {
        self.index.ungrouped.get(key).map(String::as_str) == Some(fingerprint)
    }

    /// True when the ungrouped `key` holds any fingerprint.
    pub fn contains(&self, key: &str) -> bool {
        self.index.ungrouped.contains_key(key)
    }

    /// Record an ungrouped key.
    pub fn record(&mut self, key: impl Into<String>, fingerprint: impl Into<String>) {
        let fingerprint = fingerprint.into();
        let previous = self.index.ungrouped.insert(key.into(), fingerprint.clone());
        if previous.as_deref() != Some(fingerprint.as_str()) {
            self.index_dirty = true;
        }
    }

    pub fn group(&self, group: &str) -> Option<&WorkEventsIntakeGroup> {
        self.index.groups.get(group)
    }

    pub fn group_names(&self) -> impl Iterator<Item = &str> {
        self.index.groups.keys().map(String::as_str)
    }

    /// The fingerprints `group` holds, loading its file on first use. A group
    /// the index does not know is empty; `None` means its file is unreadable,
    /// so nothing about the group's history can be trusted.
    pub fn group_sources(&mut self, group: &str) -> Option<&BTreeMap<String, String>> {
        if !self.loaded.contains_key(group) {
            let sources = if self.index.groups.contains_key(group) {
                self.read_group(group)
            } else {
                Some(BTreeMap::new())
            };
            self.loaded.insert(group.to_string(), sources);
        }
        self.loaded.get(group).and_then(Option::as_ref)
    }

    /// Release a successful read after comparison. Unsaved changes (including
    /// legacy migration) and failed reads remain authoritative for this pass.
    pub fn evict_clean_group_sources(&mut self, group: &str) -> bool {
        if self.dirty_groups.contains(group) || !matches!(self.loaded.get(group), Some(Some(_))) {
            return false;
        }
        self.loaded.remove(group).is_some()
    }

    fn read_group(&self, group: &str) -> Option<BTreeMap<String, String>> {
        let body = std::fs::read(self.group_path(group)).ok()?;
        let file = serde_json::from_slice::<IntakeGroupFile>(&body).ok()?;
        (file.group == group).then_some(file.sources)
    }

    /// Replace `group`'s fingerprints. Every key must belong to `group`.
    pub fn set_group(
        &mut self,
        group: &str,
        snapshot: Option<String>,
        sources: BTreeMap<String, String>,
    ) {
        let entry = self.index.groups.entry(group.to_string()).or_default();
        entry.snapshot = snapshot;
        entry.sources = sources.len();
        self.loaded.insert(group.to_string(), Some(sources));
        self.dirty_groups.insert(group.to_string());
        self.removed_groups.remove(group);
        self.index_dirty = true;
    }

    /// Record which scan `group`'s unchanged fingerprints were verified by.
    pub fn set_group_snapshot(&mut self, group: &str, snapshot: Option<String>) {
        if let Some(entry) = self.index.groups.get_mut(group) {
            if entry.snapshot != snapshot {
                entry.snapshot = snapshot;
                self.index_dirty = true;
            }
        }
    }

    /// Drop `keys` from `group` and clear its snapshot, so the next scan
    /// compares the remaining fingerprints per source. Returns how many
    /// fingerprints were held and dropped.
    pub fn remove_group_sources(&mut self, group: &str, keys: &[String]) -> usize {
        let Some(mut sources) = self.group_sources(group).cloned() else {
            return 0;
        };
        let held = sources.len();
        for key in keys {
            sources.remove(key);
        }
        let removed = held - sources.len();
        if removed > 0 {
            self.set_group(group, None, sources);
        }
        removed
    }

    pub fn remove_group(&mut self, group: &str) {
        if self.index.groups.remove(group).is_some() {
            self.removed_groups.insert(group.to_string());
            self.index_dirty = true;
        }
        self.loaded.remove(group);
        self.dirty_groups.remove(group);
    }

    /// Drop every fingerprint (a rebuild establishes a new source snapshot).
    pub fn clear(&mut self) {
        self.clear_except(|_| false);
    }

    /// [`Self::clear`], except that the groups `retained` accepts keep their
    /// snapshot and stored fingerprints untouched: a rebuild folded exactly
    /// what they already record.
    pub fn clear_except(&mut self, retained: impl Fn(&str) -> bool) {
        let groups = self
            .index
            .groups
            .keys()
            .filter(|group| !retained(group))
            .cloned()
            .collect::<Vec<_>>();
        for group in groups {
            self.remove_group(&group);
        }
        if !self.index.ungrouped.is_empty() {
            self.index.ungrouped.clear();
            self.index_dirty = true;
        }
    }

    /// Fingerprints held, grouped and ungrouped.
    pub fn source_count(&self) -> usize {
        self.index
            .groups
            .values()
            .map(|group| group.sources)
            .sum::<usize>()
            + self.index.ungrouped.len()
    }

    /// Bytes the store occupies on disk, as of its last open or save.
    pub fn stored_bytes(&self) -> u64 {
        self.index_bytes
            + self
                .index
                .groups
                .values()
                .map(|group| group.bytes)
                .sum::<u64>()
    }

    pub fn is_dirty(&self) -> bool {
        self.index_dirty
            || self.retire_legacy
            || !self.dirty_groups.is_empty()
            || !self.removed_groups.is_empty()
    }

    /// Assemble the logical view; `None` when a group file is unreadable.
    pub fn to_state(&mut self) -> Option<WorkEventsIntakeState> {
        let mut sources = self.index.ungrouped.clone();
        let groups = self.index.groups.keys().cloned().collect::<Vec<_>>();
        for group in groups {
            sources.extend(
                self.group_sources(&group)?
                    .iter()
                    .map(|(key, fingerprint)| (key.clone(), fingerprint.clone())),
            );
        }
        Some(WorkEventsIntakeState {
            sources,
            projection_version: self.index.projection_version.clone(),
        })
    }

    /// Write the changed groups, then the index, then retire what they
    /// replaced.
    pub fn save(&mut self) -> Result<WorkEventsIntakeSaveReport> {
        let mut report = WorkEventsIntakeSaveReport::default();
        if !self.is_dirty() {
            return Ok(report);
        }
        std::fs::create_dir_all(self.dir.join("groups"))?;
        for group in std::mem::take(&mut self.dirty_groups) {
            let Some(Some(sources)) = self.loaded.get(&group) else {
                continue;
            };
            let body = serde_json::to_vec(&IntakeGroupFileRef {
                group: &group,
                sources,
            })
            .map_err(|error| GwtError::Other(format!("work events intake group: {error}")))?;
            let path = self.group_path(&group);
            let identical = std::fs::symlink_metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() == body.len() as u64)
                && std::fs::read(&path).is_ok_and(|current| current == body);
            if !identical {
                crate::workspace_projection::write_atomic(&path, &body)?;
                report.groups_written += 1;
                report.bytes_written += body.len() as u64;
            }
            if let Some(entry) = self.index.groups.get_mut(&group) {
                entry.bytes = body.len() as u64;
            }
            // Persisted sources can be reloaded; do not retain every saved
            // group while later groups and the index are serialized.
            self.loaded.remove(&group);
        }

        self.index.format = INTAKE_STORE_FORMAT;
        let body = serde_json::to_vec(&self.index)
            .map_err(|error| GwtError::Other(format!("work events intake index: {error}")))?;
        crate::workspace_projection::write_atomic(&self.index_path(), &body)?;
        self.index_bytes = body.len() as u64;
        self.index_dirty = false;
        report.bytes_written += body.len() as u64;

        for group in std::mem::take(&mut self.removed_groups) {
            remove_file_if_present(&self.group_path(&group));
        }
        if std::mem::take(&mut self.prune_orphan_groups) {
            let kept = self
                .index
                .groups
                .keys()
                .map(|group| self.group_path(group))
                .collect::<HashSet<_>>();
            if let Ok(entries) = std::fs::read_dir(self.dir.join("groups")) {
                for entry in entries.flatten() {
                    if !kept.contains(&entry.path()) {
                        remove_file_if_present(&entry.path());
                    }
                }
            }
        }
        if std::mem::take(&mut self.retire_legacy) {
            remove_file_if_present(&self.legacy_path);
        }
        Ok(report)
    }
}

fn remove_file_if_present(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "work events intake: stale file removal failed");
        }
    }
}

/// Worktree sources an execution recovery moved out of their event store
/// (Issue #8121). The recovery appends a row before it removes the file; the
/// ingest, still the only writer of the intake cache, drops the fingerprint
/// of a listed source it no longer finds instead of rebuilding for it.
const RETIRED_SOURCES_FILE: &str = "retired-sources.jsonl";

/// One retired source: the canonical worktree and the store-relative path
/// (`/` separated) the recovery removed. An empty path stands for the whole
/// worktree, retired by a worktree removal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RetiredWorktreeSource {
    pub worktree: String,
    pub path: String,
}

impl RetiredWorktreeSource {
    pub fn new(worktree: &Path, relative: &str) -> Self {
        Self {
            worktree: worktree.display().to_string(),
            path: relative.replace('\\', "/"),
        }
    }

    /// The whole worktree is about to be removed (Issue #5767). `worktree` is
    /// the canonical path its event group is named after.
    pub fn whole_worktree(worktree: &Path) -> Self {
        Self::new(worktree, "")
    }
}

pub fn retired_worktree_sources_path(state_path: &Path) -> PathBuf {
    state_path.with_extension("").join(RETIRED_SOURCES_FILE)
}

/// Record that `source` is about to leave its store. One locked append per
/// row, so writers in several processes never interleave.
pub fn retire_worktree_source(
    state_path: &Path,
    source: &RetiredWorktreeSource,
) -> std::io::Result<()> {
    use std::io::Write;
    let path = retired_worktree_sources_path(state_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Windows grants an append-only handle no access the file lock accepts,
    // so the handle also asks to read.
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)?;
    fs2::FileExt::lock_exclusive(&file)?;
    // The row starts on its own line even after a writer died mid-row.
    let mut line = vec![b'\n'];
    serde_json::to_writer(&mut line, source).map_err(std::io::Error::other)?;
    line.push(b'\n');
    let written = file.write_all(&line).and_then(|()| file.sync_data());
    let _ = fs2::FileExt::unlock(&file);
    written
}

/// The retired sources still waiting for an ingest. A missing file is empty
/// and an unreadable row is skipped: the worst outcome is the rebuild the
/// list exists to avoid.
pub fn read_retired_worktree_sources(state_path: &Path) -> HashSet<RetiredWorktreeSource> {
    let Ok(body) = std::fs::read(retired_worktree_sources_path(state_path)) else {
        return HashSet::new();
    };
    body.split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

/// Drop the rows an ingest resolved, after its cache was saved. Rows appended
/// meanwhile are kept: the file is re-read under the writers' lock.
pub fn forget_retired_worktree_sources(
    state_path: &Path,
    resolved: &HashSet<RetiredWorktreeSource>,
) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if resolved.is_empty() {
        return Ok(());
    }
    let path = retired_worktree_sources_path(state_path);
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    fs2::FileExt::lock_exclusive(&file)?;
    let rewritten = (|| {
        let mut body = Vec::new();
        file.read_to_end(&mut body)?;
        let mut kept = Vec::with_capacity(body.len());
        for line in body.split(|byte| *byte == b'\n') {
            let Ok(row) = serde_json::from_slice::<RetiredWorktreeSource>(line) else {
                continue;
            };
            if !resolved.contains(&row) {
                kept.extend_from_slice(line);
                kept.push(b'\n');
            }
        }
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&kept)?;
        file.sync_data()
    })();
    let _ = fs2::FileExt::unlock(&file);
    rewritten
}

/// Content sha256 used as the fingerprint for filesystem sources (git blob
/// oids serve the same purpose for ref sources).
pub fn content_fingerprint(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #8121: a writer that died mid-row leaves a broken tail. It is
    /// skipped, and neither the next row nor a prune is lost to it.
    #[test]
    fn retired_source_list_survives_a_broken_tail_row() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = temp.path().join("work-events-intake.json");
        let row = |name: &str| RetiredWorktreeSource::new(Path::new("/wt"), name);
        retire_worktree_source(&state, &row("a.jsonl")).expect("first row");
        let list = retired_worktree_sources_path(&state);
        let mut body = std::fs::read(&list).expect("list");
        body.extend_from_slice(b"{\"worktree\":\"/wt\",\"pa");
        std::fs::write(&list, body).expect("broken tail");

        retire_worktree_source(&state, &row("b.jsonl")).expect("row after the broken tail");
        assert_eq!(
            read_retired_worktree_sources(&state),
            HashSet::from([row("a.jsonl"), row("b.jsonl")])
        );

        forget_retired_worktree_sources(&state, &HashSet::from([row("a.jsonl")])).expect("prune");
        assert_eq!(
            read_retired_worktree_sources(&state),
            HashSet::from([row("b.jsonl")])
        );
    }

    /// Issue #8121: judging validated rows before their full decode must keep
    /// exactly the rows the full decode followed by the same filter keeps.
    #[test]
    fn validated_local_rows_are_filtered_before_their_full_decode() {
        let at = |second: u8| {
            format!("2026-12-07T00:00:{second:02}Z")
                .parse::<UtcTimestamp>()
                .unwrap()
        };
        let row = |kind, work: &str, second| {
            let mut line = serde_json::to_string(&WorkEvent::new(kind, work, at(second))).unwrap();
            line.push('\n');
            line
        };
        let folded = [
            row(WorkEventKind::Update, "folded", 1),
            row(WorkEventKind::Pause, "folded", 2),
            row(WorkEventKind::Update, "open", 3),
            row(WorkEventKind::Discard, "folded", 4),
            row(WorkEventKind::Update, "folded", 9),
        ]
        .concat();
        let already_folded =
            |_: &str, work: &str, updated_at: UtcTimestamp| work == "folded" && updated_at <= at(5);
        let expected = collect_machine_local_work_events(&folded)
            .unwrap()
            .into_iter()
            .filter(|(event, _)| {
                is_close_kind(event)
                    || !already_folded(&event.id, &event.work_item_id, event.updated_at)
            })
            .collect::<Vec<_>>();
        assert_eq!(expected.len(), 4);
        let mut skipped = 0;
        let kept = collect_unfolded_machine_local_work_events(
            &folded,
            folded.len(),
            already_folded,
            &mut skipped,
        )
        .unwrap();
        assert_eq!(kept, expected);
        assert_eq!(skipped, 1);

        // A row an earlier pass never decoded is still decoded strictly.
        let appended = row(WorkEventKind::Update, "folded", 1).replace('{', "{\"unknown\":1,");
        let content = format!("{folded}{appended}");
        let strict = |validated| {
            collect_unfolded_machine_local_work_events(&content, validated, already_folded, &mut 0)
        };
        assert!(strict(folded.len()).is_err());
        assert_eq!(strict(content.len()).unwrap(), expected);
        // A position that is not a line end validates nothing.
        assert!(strict(content.len() - 1).is_err());
    }
    use crate::workspace_projection::save_workspace_work_items_projection_to_path;
    use crate::workspace_projection::{WorkItemsProjection, WorkspaceStatusCategory};
    use std::sync::Arc;

    #[test]
    fn late_cross_host_supersession_retains_both_audits_without_reopening() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("works.json");
        let now = UtcTimestamp::from_unix_seconds(20_000).unwrap();
        let work_id = crate::workspace_projection::successor_work_id("cross-host-parent");
        let make = |host: &str, at| {
            let mut event = WorkEvent::new(WorkEventKind::Discard, &work_id, at);
            event.id = format!("superseded-{work_id}");
            event.related_work_item_id = Some("cross-host-parent".to_string());
            event.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some("work/issue-5867".to_string()),
                worktree_path: Some(PathBuf::from(host)),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            });
            event.bind_successor_supersession_identity().unwrap();
            event
        };
        let local = make(r"E:\gwt\work\issue-5867", now);
        let incoming = make(
            "/Users/example/gwt/work/issue-5867",
            now - time::Duration::minutes(31),
        );
        ingest_work_events_content(&path, &serde_json::to_string(&local).unwrap()).unwrap();
        let mut compacted = load_workspace_work_items_from_path(&path).unwrap().unwrap();
        for index in 0..crate::workspace_projection::MAX_INLINE_WORK_EVENTS + 1 {
            compacted.apply_event(WorkEvent::new(
                WorkEventKind::Update,
                &work_id,
                now + time::Duration::seconds(index as i64 + 1),
            ));
        }
        let latest = compacted.work_items[0].updated_at;
        compacted.compact_inline_events();
        save_workspace_work_items_projection_to_path(&path, &compacted).unwrap();
        ingest_work_events_content(&path, &serde_json::to_string(&incoming).unwrap()).unwrap();
        let projection = load_workspace_work_items_from_path(&path).unwrap().unwrap();
        let item = &projection.work_items[0];
        assert!(item
            .execution_containers
            .contains(local.execution_container.as_ref().unwrap()));
        assert!(item
            .execution_containers
            .contains(incoming.execution_container.as_ref().unwrap()));
        assert!(item.is_terminal());
        assert_eq!(
            item.updated_at, latest,
            "late arrival must not roll the current state back"
        );
        let before = std::fs::read(&path).unwrap();
        ingest_work_events_content(&path, &serde_json::to_string(&incoming).unwrap()).unwrap();
        let after = std::fs::read(&path).unwrap();
        assert!(
            after == before,
            "the newly imported host must not be reapplied after compaction"
        );
        let mut stale = WorkEvent::new(WorkEventKind::Update, &work_id, incoming.updated_at);
        stale.status_category = Some(WorkspaceStatusCategory::Active);
        let report =
            ingest_work_events_content(&path, &serde_json::to_string(&stale).unwrap()).unwrap();
        assert_eq!(
            report.skipped_terminal + report.skipped_duplicate,
            1,
            "ordinary terminal cutoffs stay enforced"
        );
        assert!(load_workspace_work_items_from_path(&path)
            .unwrap()
            .unwrap()
            .work_items[0]
            .is_terminal());
    }

    /// AC-3: benchmark an isolated copy, never resolve or mutate the live HOME.
    #[test]
    #[ignore = "requires GWT_STARTUP_STORE_COPY pointing to a copied production store"]
    fn issue_5335_measure_copied_store() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let source = PathBuf::from(std::env::var("GWT_STARTUP_STORE_COPY").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let works = temp.path().join("works.json");
        let ledger = temp.path().join("work-events-closed.jsonl");
        for name in [
            "works.json",
            "work-events-closed.jsonl",
            "works.detachments.json",
        ] {
            if source.join(name).is_file() {
                std::fs::copy(source.join(name), temp.path().join(name)).unwrap();
            }
        }
        let work_count = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap()
            .work_items
            .len();
        let event_count = std::fs::read_to_string(&ledger).unwrap().lines().count();
        assert!(work_count >= 1000 && event_count >= 200_000);
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(works.with_extension("lock"))
            .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let observing = Arc::clone(&done);
        let (ready, started_observing) = std::sync::mpsc::channel();
        let observer = std::thread::spawn(move || {
            let mut held_since = None;
            let mut holds = Vec::new();
            let mut last_probe = Instant::now();
            let mut max_gap = 0.0_f64;
            ready.send(()).unwrap();
            while !observing.load(Ordering::Acquire) {
                max_gap = max_gap.max(last_probe.elapsed().as_secs_f64());
                last_probe = Instant::now();
                match fs2::FileExt::try_lock_exclusive(&lock) {
                    Ok(()) => {
                        fs2::FileExt::unlock(&lock).unwrap();
                        if let Some(started) = held_since.take() {
                            holds.push(Instant::now().duration_since(started).as_secs_f64());
                        }
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            || error.raw_os_error()
                                == fs2::lock_contended_error().raw_os_error() =>
                    {
                        held_since.get_or_insert_with(Instant::now);
                    }
                    Err(error) => panic!("observe copied store lock: {error}"),
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(started) = held_since {
                holds.push(started.elapsed().as_secs_f64());
            }
            max_gap = max_gap.max(last_probe.elapsed().as_secs_f64());
            (holds, max_gap)
        });
        started_observing.recv().unwrap();
        let mode = std::env::var("GWT_STARTUP_MEASURE_MODE").unwrap_or_else(|_| "rebuild".into());
        let started = Instant::now();
        let result = if mode == "ingest" {
            ingest_work_events_with_local_path(&works, [], Some(&ledger)).map(|result| result.0)
        } else {
            rebuild_work_events_paths(&works, [], Some(&ledger))
        };
        let elapsed = started.elapsed().as_secs_f64();
        done.store(true, Ordering::Release);
        let (holds, max_gap) = observer.join().unwrap();
        // Use observed probe gaps, including scheduling delays, to cover both
        // interval edges and any hold that fell entirely between two probes.
        let max_hold_upper_bound = holds.iter().copied().fold(0.0, f64::max) + 2.0 * max_gap;
        eprintln!("copied-store mode={mode} works={work_count} ledger_events={event_count} total_seconds={elapsed:.3} sampled_lock_holds_seconds={holds:?} max_probe_gap_seconds={max_gap:.3} max_hold_upper_bound_seconds={max_hold_upper_bound:.3}");
        result.unwrap();
    }

    fn event_json(id: &str, work_id: &str, kind: &str, updated_at: &str, extra: &str) -> String {
        format!(
            "{{\"id\":\"{id}\",\"work_item_id\":\"{work_id}\",\"kind\":\"{kind}\",\"updated_at\":\"{updated_at}\"{extra}}}"
        )
    }

    fn source_container(branch: &str) -> WorkspaceExecutionContainerRef {
        WorkspaceExecutionContainerRef {
            branch: Some(branch.to_string()),
            worktree_path: None,
            pr_number: None,
            pr_url: None,
            pr_state: None,
        }
    }

    fn poisoned_container_repair_fixture(
        directory: &Path,
    ) -> (
        PathBuf,
        PathBuf,
        Vec<SharedWorkEventsSource>,
        WorkItemsProjection,
    ) {
        let works = directory.join("works.json");
        let close = directory.join("close.jsonl");
        let mut anchor = source_container("work/issue-3590");
        anchor.worktree_path = Some(directory.join("worktree"));
        let at = UtcTimestamp::from_unix_seconds(20_000).unwrap();
        let mut start = WorkEvent::new(WorkEventKind::Start, "repair-target", at);
        start.id = "repair-start".to_string();
        start.owner = Some("Issue #3590".to_string());
        start.agent_session_id = Some("repair-session".to_string());
        start.execution_container = Some(anchor.clone());
        let mut pr = WorkEvent::new(
            WorkEventKind::Pr,
            "repair-target",
            at + time::Duration::seconds(1),
        );
        pr.id = "repair-pr".to_string();
        pr.agent_session_id = start.agent_session_id.clone();
        let mut portable = anchor.clone();
        portable.worktree_path = Some(PathBuf::from("."));
        portable.pr_number = Some(3591);
        portable.pr_url = Some("https://example.test/pull/3591".to_string());
        portable.pr_state = Some("MERGED".to_string());
        pr.execution_container = Some(portable);
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "repair-target",
            at + time::Duration::seconds(2),
        );
        done.id = "repair-done".to_string();
        done.summary = Some("delivered".to_string());
        done.execution_container = Some(anchor.clone());
        let mut projection = WorkItemsProjection::empty(at);
        for event in [&start, &pr, &done] {
            projection.apply_event(event.clone());
        }
        projection.work_items[0].duplicate_event_containers.insert(
            done.id.clone(),
            vec![DuplicateWorkEventProvenance::Event(Box::new(done.clone()))],
        );
        let mut unrelated = WorkEvent::new(WorkEventKind::Start, "untouched-work", at);
        unrelated.id = "untouched-event".to_string();
        unrelated.title = Some("Workspace untouched".to_string());
        projection.apply_event(unrelated);
        std::fs::write(&works, serde_json::to_vec_pretty(&projection).unwrap()).unwrap();
        std::fs::write(
            &close,
            format!("{}\n", serde_json::to_string(&done).unwrap()),
        )
        .unwrap();
        let shared = format!(
            "{}\n{}\n",
            serde_json::to_string(&start).unwrap(),
            serde_json::to_string(&pr).unwrap()
        );
        std::fs::write(directory.join("events.jsonl"), &shared).unwrap();
        let sources = vec![SharedWorkEventsSource::new(shared, Some(anchor))];
        (works, close, sources, projection)
    }

    #[test]
    fn container_repair_converges_poisoned_done_without_changing_other_work() {
        let temp = tempfile::tempdir().unwrap();
        let (works, close, sources, before) = poisoned_container_repair_fixture(temp.path());
        let works_bytes = std::fs::read(&works).unwrap();
        let close_bytes = std::fs::read(&close).unwrap();
        let source_path = temp.path().join("events.jsonl");
        let source_bytes = std::fs::read(&source_path).unwrap();
        let dry_run = repair_work_event_containers(
            &works,
            "repair-target",
            sources.clone(),
            Some(&close),
            true,
        )
        .unwrap();
        assert!(dry_run.changed);
        assert_eq!(dry_run.repaired_aliases, 1);
        assert_eq!(std::fs::read(&works).unwrap(), works_bytes);
        assert!(
            !works.with_extension("lock").exists(),
            "dry run must not write lock metadata"
        );
        let applied = repair_work_event_containers(
            &works,
            "repair-target",
            sources.clone(),
            Some(&close),
            false,
        )
        .unwrap();
        assert_eq!(applied, dry_run);
        let repaired: WorkItemsProjection =
            serde_json::from_slice(&std::fs::read(&works).unwrap()).unwrap();
        let target = repaired
            .work_items
            .iter()
            .find(|item| item.id == "repair-target")
            .unwrap();
        assert_eq!(
            target.execution_containers.len(),
            1,
            "the existing portable alias must converge onto its absolute anchor"
        );
        assert_eq!(target.execution_containers[0].pr_number, Some(3591));
        assert!(target.execution_containers[0]
            .worktree_path
            .as_deref()
            .unwrap()
            .is_absolute());
        let original = before
            .work_items
            .iter()
            .find(|item| item.id == "repair-target")
            .unwrap();
        let mut expected = original.clone();
        expected.execution_containers = target.execution_containers.clone();
        expected.events[1]
            .execution_container
            .as_mut()
            .unwrap()
            .worktree_path = target.execution_containers[0].worktree_path.clone();
        assert_eq!(
            *target, expected,
            "only paths and folded container metadata may change"
        );
        assert_eq!(
            repaired
                .work_items
                .iter()
                .find(|item| item.id == "untouched-work"),
            before
                .work_items
                .iter()
                .find(|item| item.id == "untouched-work")
        );
        assert_eq!(repaired.updated_at, before.updated_at);
        let applied_bytes = std::fs::read(&works).unwrap();
        let repeated =
            repair_work_event_containers(&works, "repair-target", sources, Some(&close), false)
                .unwrap();
        assert!(!repeated.changed);
        assert_eq!(repeated.repaired_aliases, 0);
        assert_eq!(std::fs::read(&works).unwrap(), applied_bytes);
        assert_eq!(std::fs::read(close).unwrap(), close_bytes);
        assert_eq!(std::fs::read(source_path).unwrap(), source_bytes);
    }

    #[test]
    fn container_repair_refuses_missing_or_ambiguous_provenance_without_writes() {
        let temp = tempfile::tempdir().unwrap();
        let (works, close, sources, mut projection) =
            poisoned_container_repair_fixture(temp.path());
        let before = std::fs::read(&works).unwrap();
        let missing =
            repair_work_event_containers(&works, "repair-target", sources.clone(), None, false)
                .unwrap_err();
        assert!(missing
            .to_string()
            .contains("repair-done is missing durable source evidence"));
        let mut ambiguous = sources.clone();
        let mut foreign = source_container("work/issue-3590");
        foreign.worktree_path = Some(temp.path().join("other-worktree"));
        ambiguous.push(SharedWorkEventsSource::new(
            Arc::clone(&sources[0].content),
            Some(foreign),
        ));
        let error =
            repair_work_event_containers(&works, "repair-target", ambiguous, Some(&close), false)
                .unwrap_err();
        assert!(error
            .to_string()
            .contains("ambiguous root, branch, or Session provenance"));
        assert_eq!(std::fs::read(&works).unwrap(), before);
        let target = projection
            .work_items
            .iter_mut()
            .find(|item| item.id == "repair-target")
            .unwrap();
        target
            .execution_containers
            .push(target.execution_containers[0].clone());
        let anchor_path = target.execution_containers[0]
            .worktree_path
            .clone()
            .unwrap();
        std::fs::write(&works, serde_json::to_vec_pretty(&projection).unwrap()).unwrap();
        let duplicated = std::fs::read(&works).unwrap();
        let error =
            repair_work_event_containers(&works, "repair-target", sources, Some(&close), false)
                .unwrap_err();
        assert!(error
            .to_string()
            .contains("ambiguous or missing absolute container anchor"));
        assert!(error.to_string().contains("work/issue-3590"), "{error}");
        assert!(
            error.to_string().contains(anchor_path.to_str().unwrap()),
            "{error}"
        );
        assert_eq!(std::fs::read(works).unwrap(), duplicated);
    }

    #[test]
    fn container_repair_cas_rejects_concurrent_terminal_writer() {
        let temp = tempfile::tempdir().unwrap();
        let (works, close, sources, _) = poisoned_container_repair_fixture(temp.path());
        let before = std::fs::read(&works).unwrap();
        let snapshot =
            WorkItemsIntakeSnapshot::capture_for_container_repair(&works, Some(&close)).unwrap();
        let mut close_bytes = std::fs::read(&close).unwrap();
        close_bytes.push(b'\n');
        std::fs::write(&close, &close_bytes).unwrap();
        let error =
            publish_work_event_containers_repair(&snapshot, "repair-target", sources, false)
                .unwrap_err();
        assert!(error.to_string().contains("snapshot changed"));
        assert_eq!(std::fs::read(works).unwrap(), before);
        assert_eq!(std::fs::read(close).unwrap(), close_bytes);
    }

    #[test]
    fn container_repair_refuses_pending_transaction_without_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let (works, close, sources, _) = poisoned_container_repair_fixture(temp.path());
        let before = std::fs::read(&works).unwrap();
        let marker = temp.path().join("pending-state-transaction.json");
        std::fs::write(&marker, b"interrupted transaction").unwrap();
        for dry_run in [true, false] {
            let error = repair_work_event_containers(
                &works,
                "repair-target",
                sources.clone(),
                Some(&close),
                dry_run,
            )
            .unwrap_err();
            assert!(error
                .to_string()
                .contains("pending workspace state transaction"));
            assert_eq!(std::fs::read(&marker).unwrap(), b"interrupted transaction");
            assert_eq!(std::fs::read(&works).unwrap(), before);
        }
    }

    #[test]
    fn issue_5380_containerless_warning_is_once_per_event_across_sources_and_rebuilds() {
        // A subscriber-free sibling can register the warning callsite first.
        // Keep its interest dynamic for this thread's scoped subscriber.
        let _interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let works = tmp.path().join("works.json");
        let log = tmp.path().join("trace.log");
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(std::fs::File::create(&log).unwrap()))
            .finish();
        let first = event_json(
            "issue-5380-warning-first",
            "issue-5380-warning-work",
            "start",
            "2026-10-20T00:00:00Z",
            "",
        );
        let second = first.replace("warning-first", "warning-second");
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..2 {
                // Separate allocations and reader contexts must still share one warning.
                let sources = ["work/one", "work/two"].map(|branch| {
                    SharedWorkEventsSource::new(first.as_str(), Some(source_container(branch)))
                });
                ingest_work_events_sources(&works, sources).unwrap();
            }
            rebuild_work_events_contents(&works, [first.as_str(), second.as_str()], None).unwrap();
        });
        let output = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            output.matches("event has no explicit container").count(),
            2,
            "one warning for each event, regardless of sources or prior intake: {output}"
        );
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert_eq!(projection.work_items.len(), 1);
        assert_eq!(projection.work_items[0].events.len(), 2);
        assert!(projection.work_items[0].execution_containers.is_empty());
    }

    /// AC-3: run this identical fixture on the control and treatment binaries.
    #[test]
    #[ignore = "paired intake timing and log-volume measurement for Issue #5380"]
    fn issue_5380_measure_replayed_containerless_events() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let works = tmp.path().join("works.json");
        let content = (0..74)
            .map(|index| {
                event_json(
                    &format!("issue-5380-probe-{index:03}"),
                    &format!("issue-5380-probe-work-{}", index % 2),
                    "start",
                    "2026-10-20T00:00:00Z",
                    "",
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let log = tmp.path().join("trace.log");
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(std::fs::File::create(&log).unwrap()))
            .finish();
        let started = std::time::Instant::now();
        tracing::subscriber::with_default(subscriber, || {
            // One day-equivalent replay count from the Issue's reported warning rate.
            for _ in 0..7_770 {
                ingest_work_events_content(&works, &content).unwrap();
            }
        });
        let elapsed = started.elapsed();
        let output = std::fs::read_to_string(&log).unwrap();
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert_eq!(projection.work_items.len(), 2);
        assert!(projection
            .work_items
            .iter()
            .all(|item| item.events.len() == 37));
        let history = serde_json::to_string(&projection.work_items).unwrap();
        eprintln!(
            "issue-5380 passes=7770 events=74 elapsed_ms={:.3} warnings={} log_bytes={} history_sha256={}",
            elapsed.as_secs_f64() * 1000.0,
            output.matches("event has no explicit container").count(),
            output.len(),
            content_fingerprint(&history)
        );
    }

    #[test]
    fn shared_source_keeps_group_container_allocation_and_owned_constructor_compatibility() {
        let container = Arc::new(source_container("work/shared"));
        let content: Arc<str> = Arc::from("shared content");
        let shared = SharedWorkEventsSource::with_shared_container(
            Arc::clone(&content),
            Some(Arc::clone(&container)),
        );
        let owned = SharedWorkEventsSource::new(content, Some(container.as_ref().clone()));
        assert!(Arc::ptr_eq(
            shared.source_execution_container.as_ref().unwrap(),
            &container
        ));
        assert_eq!(
            shared.source_execution_container,
            owned.source_execution_container
        );
    }

    #[test]
    fn contextual_shared_content_decodes_once_without_inventing_containers() {
        let content: Arc<str> = Arc::from(
            [
                event_json(
                    "evt-shared",
                    "work-shared",
                    "start",
                    "2026-07-28T10:00:00Z",
                    ",\"title\":\"shared\",\"status_category\":\"active\"",
                ),
                r#"{"id":"evt-future","work_item_id":"work-future","kind":"future-kind","updated_at":"2026-07-28T10:01:00Z"}"#.to_string(),
                "{malformed".to_string(),
            ]
            .join("\n"),
        );
        let tmp = tempfile::tempdir().unwrap();
        let sources = ["work/one", "work/two"].map(|branch| {
            let mut context = source_container(branch);
            context.worktree_path = Some(tmp.path().join(branch));
            SharedWorkEventsSource::new(Arc::clone(&content), Some(context))
        });
        let mut report = WorkEventsIntakeReport::default();
        let mut decode_calls = 0;
        let mut decoded_title = None;

        let incoming =
            collect_shared_work_event_sources_with_decoder(sources, &mut report, |line| {
                decode_calls += 1;
                let decoded = decode_workspace_work_event_line(line);
                if let Ok(DecodedWorkspaceWorkEvent::Known(event)) = &decoded {
                    decoded_title = event.title.as_ref().map(|title| title.as_ptr());
                }
                decoded
            })
            .expect("collect contextual sources");

        assert_eq!(decode_calls, 3, "one decode per unique raw-content line");
        assert_eq!(report.skipped_opaque, 2, "accounting remains per source");
        assert_eq!(report.skipped_invalid, 2, "accounting remains per source");
        assert_eq!(incoming.len(), 2);
        assert!(
            incoming.iter().any(|(event, _)| {
                event.title.as_ref().map(|title| title.as_ptr()) == decoded_title
            }),
            "the decoded event must move into the output instead of remaining in a cloned cache"
        );
        assert!(incoming
            .iter()
            .all(|(event, _)| event.execution_container.is_none()));
    }

    #[test]
    fn legacy_claim_does_not_acquire_new_launch_source_containers() {
        // The container-less #2359 claim copied into the four affected refs.
        let legacy = r#"{"id":"bff5fbd9-66be-4fb2-8505-e44f7f587437","work_item_id":"work-work-issue-2359-34a6ca7a","kind":"claim","status_category":"active","owner":"SPEC-2359","agent_session_id":"8e38a0f0-9dde-4b7e-a7fa-4852b978a308","agent_id":"codex","execution_container":null,"updated_at":"2026-08-03T05:20:28.093392Z"}"#;
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        for issue in [4595, 4558, 4557, 4554] {
            let branch = format!("work/issue-{issue}");
            let work_id = format!("work-launch-{issue}");
            let launch = event_json(
                &format!("launch-{issue}"),
                &work_id,
                "start",
                "2026-10-02T06:00:00Z",
                &format!(",\"title\":\"new launch\",\"status_category\":\"active\",\"execution_container\":{{\"branch\":\"{branch}\"}}"),
            );
            let original = format!("{legacy}\n{launch}\n");
            let content: Arc<str> = Arc::from(original.as_str());
            ingest_work_events_sources(
                &works,
                [SharedWorkEventsSource::new(
                    Arc::clone(&content),
                    Some(source_container(&branch)),
                )],
            )
            .expect("ingest legacy claim and explicit launch");
            assert_eq!(content.as_ref(), original, "source must remain unchanged");
            let projection = load_workspace_work_items_from_path(&works)
                .expect("load")
                .expect("projection");
            let legacy_work = projection
                .work_items
                .iter()
                .find(|item| item.id == "work-work-issue-2359-34a6ca7a")
                .expect("legacy history retained");
            assert!(
                legacy_work.execution_containers.is_empty(),
                "source {branch} must not become an old Work ref"
            );
            let new_work = projection
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .expect("new launch retained");
            assert_eq!(
                new_work.execution_containers,
                vec![source_container(&branch)]
            );
        }
    }

    #[test]
    fn contextual_source_never_overwrites_an_event_container() {
        let content: Arc<str> = Arc::from(event_json(
            "evt-owned",
            "work-owned",
            "start",
            "2026-07-28T10:00:00Z",
            ",\"title\":\"owned\",\"status_category\":\"active\",\"execution_container\":{\"branch\":\"work/original\"}",
        ));
        let sources = vec![SharedWorkEventsSource::new(
            content,
            Some(source_container("work/fallback")),
        )];
        let mut report = WorkEventsIntakeReport::default();

        let incoming = collect_shared_work_event_sources_with_decoder(
            sources,
            &mut report,
            decode_workspace_work_event_line,
        )
        .expect("collect contextual source");

        assert_eq!(incoming.len(), 1);
        assert_eq!(
            incoming[0]
                .0
                .execution_container
                .as_ref()
                .and_then(|container| container.branch.as_deref()),
            Some("work/original")
        );
    }

    fn event_with_own_container() -> Arc<str> {
        Arc::from(event_json(
            "evt-owned",
            "work-owned",
            "start",
            "2026-07-28T10:00:00Z",
            ",\"title\":\"owned\",\"status_category\":\"active\",\"execution_container\":{\"branch\":\"work/original\"}",
        ))
    }

    fn sources_from_refs(content: &Arc<str>, refs: usize) -> Vec<SharedWorkEventsSource> {
        (0..refs)
            .map(|index| {
                SharedWorkEventsSource::new(
                    Arc::clone(content),
                    Some(source_container(&format!("work/ref-{index}"))),
                )
            })
            .collect()
    }

    /// Issue #4371: a shard held by many origin refs reaches the rebuild once
    /// per ref. Past the canonical event and the first duplicate — the one that
    /// records duplicate provenance — further identical copies change nothing.
    #[test]
    fn identical_copies_beyond_the_first_duplicate_do_not_change_the_rebuild() {
        let content = event_with_own_container();
        let rebuild = |refs: usize| {
            let tmp = tempfile::tempdir().expect("tempdir");
            let works = tmp.path().join("works.json");
            let sources = sources_from_refs(&content, refs);
            rebuild_work_events_with_shared_loader(&works, || Ok((sources, ())), None, true)
                .expect("rebuild");
            let mut projection = load_workspace_work_items_from_path(&works)
                .expect("load projection")
                .expect("projection");
            projection.updated_at = UtcTimestamp::from_unix_seconds(0).expect("epoch");
            serde_json::to_value(&projection).expect("projection json")
        };

        assert_eq!(rebuild(5), rebuild(2));
    }

    /// Issue #4371: with 701 origin refs holding the same shards, the rebuild
    /// held one cloned event plus its JSON key per ref and peaked at 4.7 GB.
    /// The collected list must not grow with the number of refs.
    #[test]
    fn identical_copies_are_collected_at_most_twice() {
        let content = event_with_own_container();
        let mut report = WorkEventsIntakeReport::default();

        let incoming =
            collect_shared_work_event_sources(sources_from_refs(&content, 701), &mut report)
                .expect("collect sources");

        assert_eq!(incoming.len(), 2, "canonical + the provenance duplicate");
        assert_eq!(
            report.skipped_duplicate, 699,
            "dropped copies are still accounted"
        );
    }

    #[test]
    fn ingest_restores_work_skeleton_from_source_content() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let content = [
            event_json(
                "evt-1",
                "work-feature-aaaa1111",
                "start",
                "2026-06-01T10:00:00Z",
                ",\"title\":\"feature work\",\"intent\":\"build it\",\"status_category\":\"active\",\"board_entry_id\":\"board-1\",\"execution_container\":{\"branch\":\"work/feature\"}",
            ),
            event_json(
                "evt-2",
                "work-feature-aaaa1111",
                "update",
                "2026-06-02T11:00:00Z",
                ",\"summary\":\"halfway\"",
            ),
        ]
        .join("\n");

        let report = ingest_work_events_content(&works, &content).expect("ingest");
        assert_eq!(report.applied, 2);

        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection exists");
        assert_eq!(projection.work_items.len(), 1);
        let item = &projection.work_items[0];
        assert_eq!(item.id, "work-feature-aaaa1111");
        assert_eq!(item.title, "feature work");
        assert_eq!(item.intent.as_deref(), Some("build it"));
        assert_eq!(item.summary.as_deref(), Some("halfway"));
        assert_eq!(
            item.created_at,
            "2026-06-01T10:00:00Z".parse::<UtcTimestamp>().unwrap()
        );
        assert_eq!(
            item.updated_at,
            "2026-06-02T11:00:00Z".parse::<UtcTimestamp>().unwrap()
        );
        assert!(item
            .execution_containers
            .iter()
            .any(|container| container.branch.as_deref() == Some("work/feature")));
        assert!(item.board_refs.iter().any(|entry| entry == "board-1"));
    }

    /// SC-260: re-ingesting the same source is a no-op, with or without any
    /// intake state cache — dedup rides the works.json event-id set.
    #[test]
    fn double_ingest_is_idempotent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let content = event_json(
            "evt-1",
            "work-x-bbbb2222",
            "start",
            "2026-06-01T10:00:00Z",
            ",\"title\":\"x\",\"status_category\":\"active\"",
        );

        let first = ingest_work_events_content(&works, &content).expect("first ingest");
        assert_eq!(first.applied, 1);
        let second = ingest_work_events_content(&works, &content).expect("second ingest");
        assert_eq!(second.applied, 0);
        assert_eq!(second.skipped_duplicate, 1);

        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection");
        assert_eq!(projection.work_items.len(), 1);
        assert_eq!(projection.work_items[0].events.len(), 1);
    }

    #[test]
    fn duplicate_event_can_repair_missing_execution_container() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let legacy_content = event_json(
            "evt-legacy",
            "work-legacy-cccc3333",
            "update",
            "2026-06-01T10:00:00Z",
            ",\"title\":\"legacy work\",\"status_category\":\"active\"",
        );
        let repaired_content = event_json(
            "evt-legacy",
            "work-legacy-cccc3333",
            "update",
            "2026-06-01T10:00:00Z",
            ",\"title\":\"legacy work\",\"status_category\":\"active\",\"execution_container\":{\"branch\":\"work/legacy\"}",
        );

        ingest_work_events_content(&works, &legacy_content).expect("legacy ingest");
        let legacy_projection = load_workspace_work_items_from_path(&works)
            .expect("load legacy")
            .expect("legacy projection");
        assert!(
            legacy_projection.work_items[0]
                .execution_containers
                .is_empty(),
            "legacy event starts branch-less"
        );

        let repair = ingest_work_events_content(&works, &repaired_content).expect("repair ingest");
        assert_eq!(repair.applied, 1, "container repair is a projection change");

        let projection = load_workspace_work_items_from_path(&works)
            .expect("load repaired")
            .expect("repaired projection");
        assert!(projection.work_items[0]
            .execution_containers
            .iter()
            .any(|container| container.branch.as_deref() == Some("work/legacy")));

        let duplicate = ingest_work_events_content(&works, &repaired_content)
            .expect("duplicate repaired ingest");
        assert_eq!(duplicate.applied, 0);
        assert_eq!(duplicate.skipped_duplicate, 1);
    }

    #[test]
    fn accepted_event_duplicate_cannot_repair_a_conflicting_session_container() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.id = "evt-z-owner".to_string();
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(owner);

        let mut accepted = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
        accepted.id = "evt-accepted".to_string();
        accepted.agent_session_id = Some("session-target".to_string());
        accepted.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/target".to_string()),
            worktree_path: Some("/repo/feature/target".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(accepted.clone());
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();

        let mut conflicting_copy = accepted;
        conflicting_copy.updated_at = t1;
        conflicting_copy.agent_session_id = Some("session-owner".to_string());
        conflicting_copy.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let content = serde_json::to_string(&conflicting_copy).unwrap();

        let report = ingest_work_events_content(&works, &content).expect("duplicate ingest");

        assert_eq!(report.applied, 0);
        assert_eq!(report.skipped_duplicate, 1);
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert_eq!(target.execution_containers.len(), 1);
        assert!(target
            .execution_containers
            .iter()
            .all(|container| container.branch.as_deref() != Some("feature/foreign")));
    }

    #[test]
    fn single_conflicting_primary_is_counted_as_skipped() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(owner);
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();

        let mut conflicting = WorkEvent::new(WorkEventKind::Update, "work-phantom", t1);
        conflicting.id = "evt-conflict".to_string();
        conflicting.agent_session_id = Some("session-owner".to_string());
        conflicting.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });

        let content = serde_json::to_string(&conflicting).unwrap();
        let report = ingest_work_events_content(&works, &content).unwrap();

        assert_eq!(report.applied, 0);
        assert_eq!(report.skipped_duplicate, 1);
        assert_eq!(report.skipped_close_kind, 0);
        assert_eq!(report.skipped_invalid, 0);
        assert_eq!(report.skipped_terminal, 0);
    }

    /// Close kinds are never ingested from any source (#3023 defence +
    /// FR-384: close state is machine-local).
    #[test]
    fn close_kinds_are_never_ingested() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let content = [
            event_json(
                "evt-1",
                "work-x-cccc3333",
                "start",
                "2026-06-01T10:00:00Z",
                ",\"title\":\"x\",\"status_category\":\"active\"",
            ),
            event_json(
                "evt-2",
                "work-x-cccc3333",
                "pause",
                "2026-06-01T11:00:00Z",
                "",
            ),
            event_json(
                "evt-3",
                "work-x-cccc3333",
                "done",
                "2026-06-01T12:00:00Z",
                "",
            ),
            event_json(
                "evt-4",
                "work-x-cccc3333",
                "discard",
                "2026-06-01T13:00:00Z",
                "",
            ),
        ]
        .join("\n");

        let report = ingest_work_events_content(&works, &content).expect("ingest");
        assert_eq!(report.applied, 1);
        assert_eq!(report.skipped_close_kind, 3);

        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection");
        let item = &projection.work_items[0];
        assert!(!item.is_terminal(), "close kinds must not close the item");
        assert_ne!(item.status_category, WorkspaceStatusCategory::Done);
    }

    #[test]
    fn malformed_lines_are_skipped_leniently() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let content = format!(
            "not json at all\n{{\"id\":\"broken\"}}\n{}",
            event_json(
                "evt-1",
                "work-x-dddd4444",
                "start",
                "2026-06-01T10:00:00Z",
                ",\"title\":\"x\",\"status_category\":\"active\"",
            )
        );

        let report = ingest_work_events_content(&works, &content).expect("ingest");
        assert_eq!(report.applied, 1);
        assert_eq!(report.skipped_invalid, 2);
    }

    // SPEC-2359 T-820/T-821 (US-88 / FR-557): shared checkout logs use the
    // release-A compatible reader, while machine-local lifecycle state keeps
    // its strict fail-closed contract.
    #[test]
    fn shared_intake_resolves_portable_containers_only_against_each_source_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let producer = tmp.path().join("producer-clone");
        std::fs::create_dir(&producer).unwrap();
        let first = tmp.path().join("first-worktree");
        let second = tmp.path().join("second-worktree");
        let foreign = tmp.path().join("foreign-clone");
        let mut portable = WorkEvent::new(
            WorkEventKind::Start,
            "work-portable",
            "2026-10-22T00:00:00Z".parse().unwrap(),
        );
        let mut container = source_container("work/target");
        container.worktree_path = Some(producer.clone());
        portable.execution_container = Some(container);
        let mut bytes =
            crate::workspace_projection::canonical_workspace_work_event_bytes(&portable, &producer)
                .expect("serialize the producer's shard");
        let mut legacy = portable.clone();
        legacy.id = "event-legacy".to_string();
        legacy.execution_container.as_mut().unwrap().worktree_path = Some(foreign.clone());
        bytes.extend(serde_json::to_vec(&legacy).unwrap());
        // A legacy audit id is valid at one resolved root only.
        let successor = crate::workspace_projection::successor_work_id("parent-work");
        let mut audit = WorkEvent::new(WorkEventKind::Discard, &successor, legacy.updated_at);
        audit.id = format!("superseded-{successor}");
        audit.related_work_item_id = Some("parent-work".into());
        let mut anchor = source_container("work/target");
        anchor.worktree_path = Some(first.clone());
        audit.execution_container = Some(anchor);
        audit.bind_successor_supersession_identity().unwrap();
        audit.execution_container.as_mut().unwrap().worktree_path = Some(".".into());
        bytes.push(b'\n');
        bytes.extend(serde_json::to_vec(&audit).unwrap());
        let content: Arc<str> = String::from_utf8(bytes).unwrap().into();
        let copied_to_develop = tmp.path().join("develop-worktree");
        let sources = [
            (Some("work/target"), Some(first.clone())),
            (Some("work/target"), Some(second.clone())),
            (Some("develop"), Some(copied_to_develop)),
            (None, Some(tmp.path().join("detached-worktree"))),
            (Some("work/target"), None),
        ]
        .map(|(branch, root)| {
            let mut context = source_container("work/target");
            context.branch = branch.map(str::to_owned);
            context.worktree_path = root;
            SharedWorkEventsSource::new(Arc::clone(&content), Some(context))
        });
        let mut report = WorkEventsIntakeReport::default();
        let mut decodes = 0;
        let events = collect_shared_work_event_sources_with_decoder(sources, &mut report, |line| {
            decodes += 1;
            decode_workspace_work_event_line(line)
        })
        .expect("collect");
        assert_eq!(decodes, 3);
        assert_eq!(
            events.len(),
            7,
            "two accepted copies per distinct wire event at most"
        );
        assert_eq!(report.skipped_duplicate, 4);
        assert_eq!(report.skipped_close_kind, 4);
        assert!(events.iter().any(|(event, _)| event.id == audit.id));
        let portable_paths = events
            .iter()
            .filter(|(event, _)| event.id == portable.id)
            .map(|(event, _)| {
                event
                    .execution_container
                    .as_ref()
                    .unwrap()
                    .worktree_path
                    .clone()
            })
            .collect::<HashSet<_>>();
        assert_eq!(
            portable_paths,
            HashSet::from([Some(first), Some(second), None])
        );
        assert!(events
            .iter()
            .filter(|(event, _)| event.id == legacy.id)
            .all(|(event, _)| event
                .execution_container
                .as_ref()
                .unwrap()
                .worktree_path
                .as_ref()
                == Some(&foreign)));
    }

    #[test]
    fn shared_intake_applies_known_event_with_additive_fields_without_rewriting_source() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let source = tmp.path().join("events.jsonl");
        let content = concat!(
            r#"{ "id":"evt-additive", "work_item_id":"work-reader-a", "kind":"start", "title":"Release A compatible", "status_category":"active", "updated_at":"2026-07-22T02:00:00Z", "future_event_field":{"nested":[1,"two",true]} }"#,
            "\n"
        );
        std::fs::write(&source, content.as_bytes()).expect("write shared source");
        let original = std::fs::read(&source).expect("snapshot shared source");
        let shared = std::fs::read_to_string(&source).expect("read shared source");

        let report = ingest_work_events_content(&works, &shared)
            .expect("additive event fields must remain reader-compatible");

        assert_eq!(report.applied, 1);
        assert_eq!(report.skipped_opaque, 0);
        assert_eq!(report.skipped_invalid, 0);
        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection");
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-reader-a")
            .expect("known event projection");
        assert_eq!(item.title, "Release A compatible");
        assert_eq!(item.events.len(), 1);
        assert_eq!(
            std::fs::read(&source).expect("read preserved shared source"),
            original,
            "intake must never normalize or rewrite opaque source bytes"
        );
    }

    #[test]
    fn shared_intake_skips_unknown_kind_and_continues_with_subsequent_known_event() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let source = tmp.path().join("events.jsonl");
        let content = concat!(
            r#"{"id":"evt-known-start","work_item_id":"work-reader-a","kind":"start","title":"Known title","status_category":"active","updated_at":"2026-07-22T02:00:00Z"}"#,
            "\n",
            r#"{ "id":"evt-future-correction", "work_item_id":"work-reader-a", "kind":"correction", "corrects_event_ids":["evt-known-start"], "patch":{"title":"Future title"}, "updated_at":"2026-07-22T02:01:00Z" }"#,
            "\n",
            r#"{"id":"evt-known-update","work_item_id":"work-reader-a","kind":"update","summary":"Known update survives","updated_at":"2026-07-22T02:02:00Z"}"#,
            "\n"
        );
        std::fs::write(&source, content.as_bytes()).expect("write shared source");
        let original = std::fs::read(&source).expect("snapshot shared source");
        let shared = std::fs::read_to_string(&source).expect("read shared source");

        let report = ingest_work_events_content(&works, &shared)
            .expect("unknown shared kind must not abort known event intake");

        assert_eq!(report.applied, 2);
        assert_eq!(report.skipped_opaque, 1);
        assert_eq!(report.skipped_invalid, 0);
        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection");
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-reader-a")
            .expect("known event projection");
        assert_eq!(item.title, "Known title");
        assert_eq!(item.summary.as_deref(), Some("Known update survives"));
        assert_eq!(
            item.events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<Vec<_>>(),
            vec!["evt-known-start", "evt-known-update"],
            "opaque future kinds must not mutate the release-A projection"
        );
        assert_eq!(
            std::fs::read(&source).expect("read preserved shared source"),
            original
        );
    }

    #[test]
    fn shared_intake_keeps_identity_and_container_extensions_invalid() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let content = concat!(
            r#"{"id":"evt-bad-identity","work_item_id":{"future":"shape"},"kind":"update","updated_at":"2026-07-22T02:00:00Z"}"#,
            "\n",
            r#"{"id":"evt-bad-container","work_item_id":"work-reader-a","kind":"update","execution_container":{"branch":"work/reader-a","future_container_field":true},"updated_at":"2026-07-22T02:01:00Z"}"#,
            "\n",
            r#"{"id":"evt-known","work_item_id":"work-reader-a","kind":"start","title":"Strict nested schema","updated_at":"2026-07-22T02:02:00Z"}"#,
            "\n"
        );

        let report = ingest_work_events_content(&works, content).expect("lenient shared intake");

        assert_eq!(report.applied, 1);
        assert_eq!(report.skipped_opaque, 0);
        assert_eq!(report.skipped_invalid, 2);
    }

    #[test]
    fn machine_local_lifecycle_reader_rejects_unknown_or_additive_event_schema() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cases = [
            (
                "unknown-kind",
                concat!(
                    r#"{"id":"evt-local-correction","work_item_id":"work-local","kind":"correction","updated_at":"2026-07-22T02:00:00Z"}"#,
                    "\n"
                ),
            ),
            (
                "additive-field",
                concat!(
                    r#"{"id":"evt-local-done","work_item_id":"work-local","kind":"done","future_event_field":true,"updated_at":"2026-07-22T02:01:00Z"}"#,
                    "\n"
                ),
            ),
        ];

        for (label, body) in cases {
            let works = tmp.path().join(format!("{label}-works.json"));
            let local = tmp.path().join(format!("{label}-close.jsonl"));
            std::fs::write(&local, body.as_bytes()).expect("write local lifecycle log");
            let original = std::fs::read(&local).expect("snapshot local lifecycle log");

            assert!(
                ingest_work_events_with_local_path(
                    &works,
                    std::iter::empty::<&str>(),
                    Some(&local),
                )
                .is_err(),
                "machine-local {label} schema must fail closed"
            );
            assert!(
                !works.exists(),
                "failed local intake must not write projection"
            );
            assert_eq!(
                std::fs::read(&local).expect("read preserved local lifecycle log"),
                original
            );
        }
    }

    #[test]
    fn rebuild_propagates_unrelated_projection_io_errors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works-is-a-directory");
        std::fs::create_dir(&works).expect("projection directory");
        let shared = event_json(
            "evt-recovery",
            "work-recovery",
            "start",
            "2026-07-16T10:00:00Z",
            ",\"title\":\"Recovered from events\",\"status_category\":\"active\"",
        );

        assert!(
            rebuild_work_events_contents(&works, [shared.as_str()], None).is_err(),
            "unrelated projection I/O failures must remain errors"
        );
    }

    #[test]
    fn rebuild_recovers_syntactically_corrupt_projection_from_complete_event_source() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        std::fs::write(&works, b"{\"updated_at\":").expect("corrupt projection");
        let shared = event_json(
            "evt-recovered",
            "work-recovered",
            "start",
            "2026-07-16T07:00:00Z",
            ",\"title\":\"Recovered from events\",\"status_category\":\"active\"",
        );

        let report = rebuild_work_events_contents(&works, [shared.as_str()], None)
            .expect("complete event history must replace corrupt projection JSON");

        assert_eq!(report.applied, 1);
        let projection = load_workspace_work_items_from_path(&works)
            .expect("load rebuilt projection")
            .expect("rebuilt projection");
        let recovered = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-recovered")
            .expect("Work recovered from complete event history");
        assert_eq!(recovered.title, "Recovered from events");
        assert!(recovered
            .events
            .iter()
            .any(|event| event.id == "evt-recovered"));
    }

    #[test]
    fn rebuild_preserves_corrupt_projection_when_sources_are_empty_or_incomplete() {
        let tmp = tempfile::tempdir().unwrap();
        let works = tmp.path().join("works.json");
        let original = b"{\"updated_at\":";
        let valid = event_json(
            "evt-recovered",
            "work-recovered",
            "start",
            "2026-07-16T07:00:00Z",
            ",\"title\":\"Recovered\",\"status_category\":\"active\"",
        );
        let opaque = event_json(
            "evt-future",
            "work-recovered",
            "future_event",
            "2026-07-16T08:00:00Z",
            "",
        );
        for source in [
            String::new(),
            format!("{valid}\n{{"),
            format!("{valid}\n{opaque}"),
        ] {
            std::fs::write(&works, original).unwrap();
            assert!(rebuild_work_events_contents(&works, [source.as_str()], None).is_err());
            assert_eq!(std::fs::read(&works).unwrap(), original);
        }
    }

    #[test]
    fn close_proof_recovery_refuses_incomplete_shared_history() {
        let temp = tempfile::tempdir().unwrap();
        let works = temp.path().join("works.json");
        let closes = temp.path().join("work-events-closed.jsonl");
        let now = "2026-11-08T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let done = WorkEvent::new(WorkEventKind::Done, "proof-recovery", now);
        let mut full = WorkItemsProjection::empty(now);
        let pause = WorkEvent::new(
            WorkEventKind::Pause,
            "proof-recovery",
            now - time::Duration::seconds(1),
        );
        full.apply_event(pause.clone());
        full.apply_event(done.clone());
        for index in 1..=99 {
            full.apply_event(WorkEvent::new(
                WorkEventKind::Update,
                "proof-recovery",
                now + time::Duration::seconds(index),
            ));
        }
        save_workspace_work_items_projection_to_path(&works, &full).unwrap();
        std::fs::write(
            &closes,
            format!(
                "{}\n{}",
                serde_json::to_string(&pause).unwrap(),
                serde_json::to_string(&done).unwrap()
            ),
        )
        .unwrap();
        let proof = works.with_extension("close-proofs.json");
        std::fs::remove_file(&proof).unwrap();
        let before = std::fs::read(&works).unwrap();
        let close_before = std::fs::read(&closes).unwrap();
        let incremental = ingest_work_events_with_local_path(&works, [], Some(&closes))
            .expect_err("incremental intake must defer lost proof to complete recovery");
        assert!(incremental
            .to_string()
            .contains("complete Work event rebuild"));
        assert_eq!(std::fs::read(&works).unwrap(), before);
        assert_eq!(std::fs::read(&closes).unwrap(), close_before);
        assert!(!proof.exists());
        let denied = rebuild_work_events_with_shared_loader(
            &works,
            || Ok((Vec::new(), ())),
            Some(&closes),
            false,
        )
        .expect_err("late proof loss must not bypass complete-source admission");
        assert!(denied.to_string().contains("not admitted"));
        assert_eq!(std::fs::read(&works).unwrap(), before);
        assert_eq!(std::fs::read(&closes).unwrap(), close_before);
        assert!(!proof.exists());
        let error = rebuild_work_events_paths(&works, ["{"], Some(&closes))
            .expect_err("lost proof cannot be recovered from incomplete shared history");
        assert!(error
            .to_string()
            .contains("complete readable event history"));
        assert_eq!(std::fs::read(&works).unwrap(), before);
        assert_eq!(std::fs::read(&closes).unwrap(), close_before);
        assert!(!proof.exists());
    }

    #[test]
    fn rebuild_preserves_syntactically_valid_incompatible_projection() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let now = "2026-07-16T07:30:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(now);
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Start,
            "work-future-schema",
            now,
        ));
        let mut incompatible = serde_json::to_value(&projection).expect("projection json");
        incompatible["work_items"][0]
            .as_object_mut()
            .expect("Work item object")
            .insert(
                "future_schema_field".to_string(),
                serde_json::json!({ "preserve": true }),
            );
        let original = serde_json::to_vec_pretty(&incompatible).expect("incompatible json");
        std::fs::write(&works, &original).expect("write incompatible projection");
        let shared = event_json(
            "evt-known-copy",
            "work-known-copy",
            "start",
            "2026-07-16T08:00:00Z",
            ",\"title\":\"Known copy\",\"status_category\":\"active\"",
        );

        let error = rebuild_work_events_contents(&works, [shared.as_str()], None)
            .expect_err("valid incompatible projection must fail closed");

        assert!(
            !matches!(error, GwtError::Io(_)),
            "schema incompatibility must remain distinct from filesystem I/O"
        );
        assert_eq!(
            std::fs::read(&works).expect("read preserved projection"),
            original,
            "rebuild must not overwrite valid JSON written by a newer schema"
        );
    }

    #[test]
    fn conflicting_session_event_cannot_pollute_terminal_work_after_reload_or_reingest() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let done_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let stray_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-3272".to_string()),
            worktree_path: Some("/repo/work/issue-3272".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(owner);

        let mut target = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
        target.agent_session_id = Some("session-target".to_string());
        target.title = Some("Original title".to_string());
        target.progress_summary = Some("Original progress".to_string());
        target.next_action = Some("Original next".to_string());
        target.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/spec-3273".to_string()),
            worktree_path: Some("/repo/feature/spec-3273".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(target);
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-target", done_at);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(done);
        save_workspace_work_items_projection_to_path(&works, &projection).unwrap();

        let mut stray = WorkEvent::new(WorkEventKind::Update, "work-target", stray_at);
        stray.agent_session_id = Some("session-owner".to_string());
        stray.status_category = Some(WorkspaceStatusCategory::Active);
        stray.title = Some("Foreign title".to_string());
        stray.progress_summary = Some("Foreign progress".to_string());
        stray.next_action = Some("Foreign next".to_string());
        stray.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let line = serde_json::to_string(&stray).unwrap();
        let content = format!("{line}\n{line}");

        let first = ingest_work_events_content(&works, &content).unwrap();
        let second = ingest_work_events_content(&works, &content).unwrap();

        assert_eq!(first.applied, 0, "rejected event is not applied");
        assert_eq!(second.applied, 0, "rejected replay is not applied");
        assert!(!first.changed());
        assert!(!second.changed());

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert_eq!(
            projection.updated_at, done_at,
            "rejected intake must not advance projection recency"
        );
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert_eq!(target.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(target.completed_at, Some(done_at));
        assert_eq!(target.updated_at, done_at);
        assert_eq!(target.title, "Original title");
        assert_eq!(
            target.progress_summary.as_deref(),
            Some("Original progress")
        );
        assert_eq!(target.latest_next_action(), Some("Original next"));
        assert_eq!(target.execution_containers.len(), 1);
        assert_eq!(target.events.len(), 2);
    }

    #[test]
    fn healthy_replacement_retries_a_superseded_ledger_before_decoding_it() {
        let temp = tempfile::tempdir().unwrap();
        let works = temp.path().join("works.json");
        let ledger = temp.path().join("work-events-closed.jsonl");
        let original =
            serde_json::to_vec(&WorkItemsProjection::empty(UtcTimestamp::now())).unwrap();
        std::fs::write(&works, &original).unwrap();
        std::fs::write(&ledger, b"invalid row\n").unwrap();

        // The captured ledger is unreadable. Decoding it would fail the pass
        // for a reason the superseding writer already removed.
        let (report, (), _) = replace_healthy_work_events_with_shared_loader(
            &works,
            || {
                std::fs::write(&ledger, b"")?;
                Ok((Vec::new(), ()))
            },
            Some(&ledger),
        )
        .expect("the superseding ledger is captured and published");
        assert_eq!(report.publication_retries, 1);
        assert!(std::fs::read(&ledger).unwrap().is_empty());

        std::fs::write(&works, &original).unwrap();
        std::fs::write(&ledger, b"invalid row\n").unwrap();
        let error = replace_healthy_work_events_with_publication_retries(
            &works,
            || {
                std::fs::write(&ledger, b"")?;
                Ok((Vec::new(), ()))
            },
            Some(&ledger),
            0,
        )
        .unwrap_err();
        assert!(matches!(error, GwtError::WorkEventsIntakeSnapshotChanged));
        assert_eq!(std::fs::read(&works).unwrap(), original);
        assert!(std::fs::read(&ledger).unwrap().is_empty());
    }

    /// Clears the per-attempt writer even when an assertion unwinds.
    struct PublicationWriter;

    impl PublicationWriter {
        fn install(writer: impl FnMut() + 'static) -> Self {
            BEFORE_REBUILD_PUBLICATION.with(|slot| slot.replace(Some(Box::new(writer))));
            Self
        }
    }

    impl Drop for PublicationWriter {
        fn drop(&mut self) {
            BEFORE_REBUILD_PUBLICATION.with(|slot| slot.replace(None));
        }
    }

    fn append_newline(path: &Path) {
        let mut bytes = std::fs::read(path).unwrap();
        bytes.push(b'\n');
        std::fs::write(path, bytes).unwrap();
    }

    fn healthy_empty_works(dir: &Path) -> PathBuf {
        let works = dir.join("works.json");
        std::fs::write(
            &works,
            serde_json::to_vec(&WorkItemsProjection::empty(UtcTimestamp::now())).unwrap(),
        )
        .unwrap();
        works
    }

    /// Finding 60 option 1: a Works writer that lands while the sources load
    /// must not cost the pass its validated sources.
    #[test]
    fn healthy_rebuild_republishes_loaded_sources_over_a_concurrent_works_writer() {
        let temp = tempfile::tempdir().unwrap();
        let works = healthy_empty_works(temp.path());
        let sources = sources_from_refs(&event_with_own_container(), 1);

        let (report, (), _) = replace_healthy_work_events_with_shared_loader(
            &works,
            || {
                append_newline(&works);
                Ok((sources, ()))
            },
            None,
        )
        .expect("the loaded sources are folded onto the writer's state");

        assert_eq!(report.publication_retries, 1);
        assert_eq!(report.applied, 1);
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(projection
            .work_items
            .iter()
            .any(|item| item.id == "work-owned"));
    }

    #[test]
    fn healthy_rebuild_gives_up_after_the_publication_retry_bound() {
        let temp = tempfile::tempdir().unwrap();
        let works = healthy_empty_works(temp.path());
        let sources = sources_from_refs(&event_with_own_container(), 1);
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let _writer = PublicationWriter::install({
            let (attempts, works) = (std::rc::Rc::clone(&attempts), works.clone());
            move || {
                attempts.set(attempts.get() + 1);
                append_newline(&works);
            }
        });

        let error =
            replace_healthy_work_events_with_shared_loader(&works, || Ok((sources, ())), None)
                .unwrap_err();

        assert!(matches!(error, GwtError::WorkEventsIntakeSnapshotChanged));
        assert_eq!(attempts.get(), REBUILD_PUBLICATION_RETRIES + 1);
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(
            projection.work_items.is_empty(),
            "a pass that never won the lock must not publish"
        );
    }

    #[test]
    fn recovery_rebuild_is_not_republished_after_a_concurrent_writer() {
        let temp = tempfile::tempdir().unwrap();
        let works = healthy_empty_works(temp.path());
        let sources = sources_from_refs(&event_with_own_container(), 1);
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let _writer = PublicationWriter::install({
            let attempts = std::rc::Rc::clone(&attempts);
            move || attempts.set(attempts.get() + 1)
        });

        let error = rebuild_work_events_with_shared_loader(
            &works,
            || {
                append_newline(&works);
                Ok((sources, ()))
            },
            None,
            true,
        )
        .unwrap_err();

        assert!(matches!(error, GwtError::WorkEventsIntakeSnapshotChanged));
        assert_eq!(attempts.get(), 1, "recovery keeps its first snapshot");
    }

    #[test]
    fn rebuild_accepts_mixed_machine_local_lifecycle_log() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-mixed", t0);
        start.id = "evt-start".to_string();
        start.title = Some("Mixed local lifecycle".to_string());
        let mut pause = WorkEvent::new(WorkEventKind::Pause, "work-mixed", t1);
        pause.id = "evt-pause".to_string();
        let mut board_ref = WorkEvent::new(WorkEventKind::Update, "work-mixed", t1);
        board_ref.id = "evt-board-ref".to_string();
        board_ref.board_entry_id = Some("board-verified".to_string());
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-mixed", t2);
        done.id = "evt-done".to_string();
        done.status_category = Some(WorkspaceStatusCategory::Done);

        let shared = format!("{}\n", serde_json::to_string(&start).unwrap());
        let local = [pause, board_ref, done]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");

        rebuild_work_events_contents(&works, std::iter::once(shared.as_str()), Some(&local))
            .expect("valid mixed local lifecycle log must rebuild");

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-mixed")
            .unwrap();
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(item.completed_at, Some(t2));
        assert!(item
            .board_refs
            .iter()
            .any(|entry| entry == "board-verified"));
    }

    #[test]
    fn rebuild_merges_same_id_eventless_legacy_metadata_with_rebuilt_history() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut legacy_projection = WorkItemsProjection::empty(t0);
        let mut legacy = WorkEvent::new(WorkEventKind::Start, "work-legacy", t0);
        legacy.title = Some("Legacy authoritative title".to_string());
        legacy.summary = Some("Legacy summary".to_string());
        legacy.owner = Some("legacy-owner".to_string());
        legacy_projection.apply_event(legacy);
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-legacy", t1);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        legacy_projection.apply_event(done);
        legacy_projection.work_items[0].events.clear();
        save_workspace_work_items_projection_to_path(&works, &legacy_projection).unwrap();

        let shared = event_json(
            "evt-shared",
            "work-legacy",
            "start",
            "2026-07-15T07:30:00Z",
            ",\"title\":\"Shared title\",\"status_category\":\"active\",\"execution_container\":{\"branch\":\"feature/spec-3273\"}",
        );
        rebuild_work_events_contents(&works, std::iter::once(shared.as_str()), None).unwrap();
        rebuild_work_events_contents(&works, std::iter::once(shared.as_str()), None).unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy")
            .unwrap();
        assert_eq!(item.title, "Legacy authoritative title");
        assert_eq!(item.summary.as_deref(), Some("Legacy summary"));
        assert_eq!(item.owner.as_deref(), Some("legacy-owner"));
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(item.completed_at, Some(t1));
        assert!(item.events.iter().any(|event| event.id == "evt-shared"));
        assert!(item
            .execution_containers
            .iter()
            .any(|container| { container.branch.as_deref() == Some("feature/spec-3273") }));
    }

    #[test]
    fn rebuild_applies_lifecycle_events_newer_than_persisted_legacy_snapshots() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t3 = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut legacy_projection = WorkItemsProjection::empty(t0);
        for work_id in ["work-done", "work-discard", "work-reopen"] {
            let mut start = WorkEvent::new(WorkEventKind::Start, work_id, t0);
            start.title = Some(format!("Legacy {work_id}"));
            start.owner = Some("legacy-owner".to_string());
            start.status_category = Some(WorkspaceStatusCategory::Active);
            legacy_projection.apply_event(start);
        }
        let mut legacy_done = WorkEvent::new(WorkEventKind::Done, "work-reopen", t1);
        legacy_done.status_category = Some(WorkspaceStatusCategory::Done);
        legacy_projection.apply_event(legacy_done);
        for item in &mut legacy_projection.work_items {
            item.events.clear();
        }
        save_workspace_work_items_projection_to_path(&works, &legacy_projection).unwrap();

        let baseline = ["work-done", "work-discard", "work-reopen"]
            .into_iter()
            .map(|work_id| {
                event_json(
                    &format!("evt-baseline-{work_id}"),
                    work_id,
                    "start",
                    "2026-07-15T07:00:00Z",
                    ",\"status_category\":\"active\"",
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&works, std::iter::once(baseline.as_str()), None).unwrap();

        let mut done = WorkEvent::new(WorkEventKind::Done, "work-done", t2);
        done.id = "evt-new-done".to_string();
        done.status_category = Some(WorkspaceStatusCategory::Done);
        let mut discard = WorkEvent::new(WorkEventKind::Discard, "work-discard", t2);
        discard.id = "evt-new-discard".to_string();
        let mut reopen = WorkEvent::new(WorkEventKind::Resume, "work-reopen", t2);
        reopen.id = "evt-new-reopen".to_string();
        reopen.status_category = Some(WorkspaceStatusCategory::Active);
        let local = [done, discard, reopen]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");

        let mut metadata = WorkEvent::new(WorkEventKind::Update, "work-done", t3);
        metadata.id = "evt-new-metadata".to_string();
        metadata.title = Some("New title".to_string());
        metadata.summary = Some("New summary".to_string());
        metadata.owner = Some("new-owner".to_string());
        let shared = format!("{baseline}\n{}", serde_json::to_string(&metadata).unwrap());

        rebuild_work_events_contents(&works, std::iter::once(shared.as_str()), Some(&local))
            .unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let done_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-done")
            .unwrap();
        assert_eq!(done_item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(done_item.completed_at, Some(t2));
        assert_eq!(done_item.title, "New title");
        assert_eq!(done_item.summary.as_deref(), Some("New summary"));
        assert_eq!(done_item.owner.as_deref(), Some("new-owner"));
        assert!(done_item
            .events
            .iter()
            .any(|event| event.id == "evt-new-done"));

        let discarded_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-discard")
            .unwrap();
        assert!(discarded_item.discarded);
        assert!(discarded_item.is_terminal());

        let reopened_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-reopen")
            .unwrap();
        assert_eq!(
            reopened_item.status_category,
            WorkspaceStatusCategory::Active
        );
        assert!(!reopened_item.is_terminal());
        assert_eq!(reopened_item.completed_at, None);
    }

    #[test]
    fn legacy_snapshot_cutoff_does_not_advance_past_later_discovered_metadata() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t3 = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut legacy_projection = WorkItemsProjection::empty(t0);
        let mut legacy = WorkEvent::new(WorkEventKind::Start, "work-cutoff", t0);
        legacy.title = Some("Legacy title".to_string());
        legacy.owner = Some("legacy-owner".to_string());
        legacy.status_category = Some(WorkspaceStatusCategory::Active);
        legacy_projection.apply_event(legacy);
        legacy_projection.work_items[0].events.clear();
        save_workspace_work_items_projection_to_path(&works, &legacy_projection).unwrap();

        let mut baseline = WorkEvent::new(WorkEventKind::Start, "work-cutoff", t0);
        baseline.id = "evt-cutoff-baseline".to_string();
        baseline.status_category = Some(WorkspaceStatusCategory::Active);
        let mut heartbeat = WorkEvent::new(WorkEventKind::Update, "work-cutoff", t3);
        heartbeat.id = "evt-cutoff-heartbeat".to_string();
        let first_shared = [baseline.clone(), heartbeat.clone()]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&works, std::iter::once(first_shared.as_str()), None).unwrap();

        let mut discovered = WorkEvent::new(WorkEventKind::Update, "work-cutoff", t2);
        discovered.id = "evt-cutoff-discovered".to_string();
        discovered.title = Some("Discovered title".to_string());
        discovered.owner = Some("discovered-owner".to_string());
        let second_shared = [baseline, discovered, heartbeat]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&works, std::iter::once(second_shared.as_str()), None)
            .unwrap();
        rebuild_work_events_contents(&works, std::iter::once(second_shared.as_str()), None)
            .unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-cutoff")
            .unwrap();
        assert_eq!(item.title, "Discovered title");
        assert_eq!(item.owner.as_deref(), Some("discovered-owner"));
        assert!(item
            .events
            .iter()
            .any(|event| event.id == "evt-cutoff-discovered"));
    }

    #[test]
    fn later_duplicate_is_evaluated_after_intervening_session_owner_event() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut primary = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
        primary.id = "evt-duplicate".to_string();
        primary.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/target".to_string()),
            worktree_path: Some("/repo/feature/target".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t1);
        owner.id = "evt-owner".to_string();
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut later_copy = primary.clone();
        later_copy.updated_at = t2;
        later_copy.agent_session_id = Some("session-owner".to_string());
        later_copy.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let content = [primary, owner, later_copy]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");

        let report = ingest_work_events_content(&works, &content).unwrap();

        assert_eq!(report.applied, 2);
        assert_eq!(report.skipped_duplicate, 1);
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert!(target
            .execution_containers
            .iter()
            .all(|container| { container.branch.as_deref() != Some("feature/foreign") }));
        assert!(target
            .agents
            .iter()
            .all(|agent| agent.session_id != "session-owner"));
    }

    #[test]
    fn rejected_same_id_copy_does_not_hide_later_valid_timestamp_copy() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let t0 = "2026-07-16T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-16T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-16T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.id = "evt-owner".to_string();
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut conflicting = WorkEvent::new(WorkEventKind::Update, "work-target", t1);
        conflicting.id = "evt-retried-copy".to_string();
        conflicting.title = Some("Rejected copy".to_string());
        conflicting.agent_session_id = Some("session-owner".to_string());
        conflicting.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut valid = conflicting.clone();
        valid.updated_at = t2;
        valid.title = Some("Accepted later copy".to_string());
        valid.agent_session_id = Some("session-target".to_string());
        valid.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/target".to_string()),
            worktree_path: Some("/repo/feature/target".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let shared = [owner, conflicting, valid]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");

        let report = rebuild_work_events_contents(&works, [shared.as_str()], None).unwrap();

        assert_eq!(report.applied, 2, "owner and later valid copy must apply");
        assert_eq!(report.skipped_duplicate, 1, "only the conflict is skipped");
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .expect("later valid copy must create the target Work");
        assert_eq!(target.title, "Accepted later copy");
        assert!(target
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-target"));
        assert!(target
            .events
            .iter()
            .any(|event| event.id == "evt-retried-copy" && event.updated_at == t2));
    }

    #[test]
    fn cross_source_duplicate_conflict_keeps_deterministic_canonical_in_both_source_orders() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let forward_works = tmp.path().join("forward-works.json");
        let reverse_works = tmp.path().join("reverse-works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut seed = WorkItemsProjection::empty(t0);

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        seed.apply_event(owner);
        save_workspace_work_items_projection_to_path(&forward_works, &seed).unwrap();
        save_workspace_work_items_projection_to_path(&reverse_works, &seed).unwrap();

        let mut compatible = WorkEvent::new(WorkEventKind::Update, "work-target", t1);
        compatible.id = "evt-duplicate".to_string();
        compatible.agent_session_id = Some("session-owner".to_string());
        compatible.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut conflicting = compatible.clone();
        conflicting.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });

        let compatible_line = serde_json::to_string(&compatible).unwrap();
        let conflicting_line = serde_json::to_string(&conflicting).unwrap();
        let forward = [compatible_line.as_str(), conflicting_line.as_str()];
        let reverse = [conflicting_line.as_str(), compatible_line.as_str()];

        let forward_report =
            ingest_work_events_contents(&forward_works, forward).expect("forward ingest");
        let reverse_report =
            ingest_work_events_contents(&reverse_works, reverse).expect("reverse ingest");

        assert_eq!(forward_report.applied, 1);
        assert_eq!(reverse_report.applied, 1);
        let forward_projection = load_workspace_work_items_from_path(&forward_works)
            .unwrap()
            .unwrap();
        let reverse_projection = load_workspace_work_items_from_path(&reverse_works)
            .unwrap()
            .unwrap();
        assert_eq!(forward_projection.work_items, reverse_projection.work_items);
        let target = forward_projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .expect("the compatible canonical copy must survive full rebuild");
        assert!(target
            .execution_containers
            .iter()
            .any(|container| { container.branch.as_deref() == Some("work/owner") }));
        assert!(target
            .execution_containers
            .iter()
            .all(|container| { container.branch.as_deref() != Some("feature/foreign") }));
    }

    #[test]
    fn duplicate_conflict_incremental_and_full_rebuild_converge() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let incremental_path = tmp.path().join("incremental.json");
        let rebuilt_path = tmp.path().join("rebuilt.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.id = "evt-owner".to_string();
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut compatible = WorkEvent::new(WorkEventKind::Update, "work-target", t1);
        compatible.id = "evt-duplicate".to_string();
        compatible.agent_session_id = Some("session-owner".to_string());
        compatible.execution_container = owner.execution_container.clone();
        let mut conflicting = compatible.clone();
        conflicting.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });

        for event in [&owner, &compatible, &conflicting] {
            ingest_work_events_content(&incremental_path, &serde_json::to_string(event).unwrap())
                .unwrap();
        }
        let full_content = [&owner, &compatible, &conflicting]
            .into_iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&rebuilt_path, [full_content.as_str()], None).unwrap();

        let incremental = load_workspace_work_items_from_path(&incremental_path)
            .unwrap()
            .unwrap();
        let rebuilt = load_workspace_work_items_from_path(&rebuilt_path)
            .unwrap()
            .unwrap();
        assert_eq!(incremental.work_items, rebuilt.work_items);
        assert!(incremental
            .work_items
            .iter()
            .any(|item| item.id == "work-target"));
    }

    /// Terminal items never apply events stamped at or before their close
    /// time: no re-open, no `updated_at` rollback (re-ingest of a Backfill
    /// committed elsewhere after the local close, FR-380 note).
    #[test]
    fn terminal_items_skip_events_at_or_before_close_time() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let closed_at = "2026-06-05T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(closed_at);
        let mut done = crate::workspace_projection::WorkEvent::new(
            WorkEventKind::Done,
            "work-x-eeee5555",
            closed_at,
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        done.title = Some("closed work".to_string());
        projection.apply_event(done);
        save_workspace_work_items_projection_to_path(&works, &projection).expect("seed");

        let content = [
            // Before the close: must be skipped.
            event_json(
                "evt-old",
                "work-x-eeee5555",
                "update",
                "2026-06-04T10:00:00Z",
                ",\"summary\":\"stale\"",
            ),
            // After the close: applies through normal apply_event semantics.
            event_json(
                "evt-new",
                "work-x-eeee5555",
                "update",
                "2026-06-06T10:00:00Z",
                ",\"summary\":\"fresh\"",
            ),
        ]
        .join("\n");

        let report = ingest_work_events_content(&works, &content).expect("ingest");
        assert_eq!(report.skipped_terminal, 1);
        assert_eq!(report.applied, 1);

        let projection = load_workspace_work_items_from_path(&works)
            .expect("load")
            .expect("projection");
        let item = &projection.work_items[0];
        assert!(
            item.updated_at >= closed_at,
            "updated_at must never roll back behind the close time"
        );
        assert_ne!(item.summary.as_deref(), Some("stale"));
    }

    /// Union-merge artifacts: the same event id appearing twice within one
    /// source content applies once.
    #[test]
    fn duplicate_event_ids_within_one_source_dedup() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let line = event_json(
            "evt-1",
            "work-x-ffff6666",
            "start",
            "2026-06-01T10:00:00Z",
            ",\"title\":\"x\",\"status_category\":\"active\"",
        );
        let content = format!("{line}\n{line}");

        let report = ingest_work_events_content(&works, &content).expect("ingest");
        assert_eq!(report.applied, 1);
        assert_eq!(report.skipped_duplicate, 1);
    }

    /// SC-261: intake writes works.json only — sibling state files are
    /// untouched byte-for-byte.
    #[test]
    fn ingest_leaves_sessions_current_and_journal_untouched() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let works = tmp.path().join("works.json");
        let current = tmp.path().join("current.json");
        let journal = tmp.path().join("journal.jsonl");
        std::fs::write(&current, b"{\"current\":true}").expect("seed current");
        std::fs::write(&journal, b"{\"entry\":1}\n").expect("seed journal");

        let content = event_json(
            "evt-1",
            "work-x-aaaa7777",
            "start",
            "2026-06-01T10:00:00Z",
            ",\"title\":\"x\",\"status_category\":\"active\"",
        );
        ingest_work_events_content(&works, &content).expect("ingest");

        assert_eq!(
            std::fs::read(&current).expect("current"),
            b"{\"current\":true}"
        );
        assert_eq!(
            std::fs::read(&journal).expect("journal"),
            b"{\"entry\":1}\n"
        );
    }

    #[test]
    fn intake_state_roundtrip_and_lenient_load() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("work-events-intake.json");

        // Missing file → default.
        assert_eq!(
            load_work_events_intake_state(&path),
            WorkEventsIntakeState::default()
        );

        let mut state = WorkEventsIntakeState::default();
        state.record("origin/work/x", "blob-oid-1");
        save_work_events_intake_state(&path, &state).expect("save");
        let loaded = load_work_events_intake_state(&path);
        assert!(loaded.is_current("origin/work/x", "blob-oid-1"));
        assert!(!loaded.is_current("origin/work/x", "blob-oid-2"));

        // Corrupt index → default (advisory cache).
        std::fs::write(
            tmp.path().join("work-events-intake").join("index.json"),
            b"{ not json",
        )
        .expect("corrupt");
        assert_eq!(
            load_work_events_intake_state(&path),
            WorkEventsIntakeState::default()
        );
    }

    #[test]
    fn intake_group_of_partitions_worktree_and_ref_keys() {
        assert_eq!(
            work_events_intake_group_of("ref:refs/remotes/origin/a/b:.gwt/work/events/ab/x.jsonl"),
            Some("ref:refs/remotes/origin/a/b")
        );
        assert_eq!(
            work_events_intake_group_of("worktree:/r/wt/.gwt/work/events.jsonl"),
            Some("worktree:/r/wt")
        );
        assert_eq!(
            work_events_intake_group_of(r"worktree:E:\r\wt\.gwt/work/events\ab\x.jsonl"),
            Some(r"worktree:E:\r\wt")
        );
        assert_eq!(work_events_intake_group_of("local-lifecycle:/x"), None);
        assert_eq!(work_events_intake_group_of("source-list:v1"), None);
    }

    fn grouped_state() -> WorkEventsIntakeState {
        let mut state = WorkEventsIntakeState::default();
        for branch in 0..3 {
            for shard in 0..4 {
                state.record(
                    format!("ref:refs/remotes/origin/b{branch}:.gwt/work/events/aa/{shard}.jsonl"),
                    format!("fp-{branch}-{shard}"),
                );
            }
        }
        state.record("worktree:/r/wt/.gwt/work/events.jsonl", "fp-legacy");
        state.record("local-lifecycle:/home/closed.jsonl", "fp-local");
        state.record("source-list:v1", "fp-list");
        state.record_projection_version("v-test");
        state
    }

    #[test]
    fn intake_store_evicts_only_clean_successful_groups() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("work-events-intake.json");
        let expected = grouped_state();
        std::fs::write(&path, serde_json::to_vec(&expected).unwrap()).unwrap();
        let group = "ref:refs/remotes/origin/b0";
        let mut store = WorkEventsIntakeStore::open(&path);
        assert!(
            !store.evict_clean_group_sources(group),
            "migration is not saved yet"
        );
        assert!(store.loaded.contains_key(group));
        store.save().unwrap();
        assert!(
            store.loaded.is_empty(),
            "successfully persisted groups must release their source maps"
        );
        assert!(!store.loaded.contains_key(group));
        assert_eq!(store.group_sources(group).unwrap().len(), 4);
        assert_eq!(store.to_state().unwrap(), expected);

        assert!(store.evict_clean_group_sources(group));
        let group_path = store.group_path(group);
        let original = std::fs::read(&group_path).unwrap();
        std::fs::write(&group_path, b"{ invalid").unwrap();
        assert!(store.group_sources(group).is_none());
        assert!(!store.evict_clean_group_sources(group));
        std::fs::write(&group_path, original).unwrap();
        assert!(
            store.group_sources(group).is_none(),
            "a failed read stays fail-closed for this pass"
        );
    }

    /// Issue #4397 AC-1: a trigger that changed one group rewrites that group
    /// and the index, not every fingerprint.
    #[test]
    fn intake_store_save_writes_only_changed_groups() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("work-events-intake.json");
        save_work_events_intake_state(&path, &grouped_state()).expect("seed");

        let mut store = WorkEventsIntakeStore::open(&path);
        assert_eq!(store.source_count(), 15);
        assert!(store.stored_bytes() > 0);
        let group = "ref:refs/remotes/origin/b1";
        let mut sources = store.group_sources(group).expect("readable group").clone();
        assert_eq!(sources.len(), 4);
        let added = format!("{group}:.gwt/work/events/bb/new.jsonl");
        sources.insert(added.clone(), "fp-new".to_string());
        store.set_group(group, Some("snapshot".to_string()), sources);
        let report = store.save().expect("save");

        assert_eq!(report.groups_written, 1);
        let reopened = WorkEventsIntakeStore::open(&path);
        assert_eq!(
            reopened
                .group(group)
                .and_then(|group| group.snapshot.as_deref()),
            Some("snapshot")
        );
        let mut expected = grouped_state();
        expected.record(added.clone(), "fp-new");
        assert_eq!(load_work_events_intake_state(&path), expected);

        let mut unchanged = WorkEventsIntakeStore::open(&path);
        assert!(!unchanged.is_dirty());
        assert_eq!(unchanged.save().expect("noop save").groups_written, 0);

        // A full rebuild replaces all groups. The snapshot lives in the index.
        let mut rebuilt = unchanged.group_sources(group).unwrap().clone();
        unchanged.clear();
        unchanged.set_group(group, Some("rebuilt".into()), rebuilt.clone());
        assert_eq!(unchanged.save().unwrap().groups_written, 0);
        rebuilt.insert(added.clone(), "fp-NEW".into());
        unchanged.set_group(group, None, rebuilt);
        assert_eq!(unchanged.save().unwrap().groups_written, 1);
        assert!(WorkEventsIntakeStore::open(&path)
            .group_sources(group)
            .is_some_and(|rows| rows[&added] == "fp-NEW"));
    }

    /// Issue #4397 AC-5: the legacy flat file migrates verbatim, and the
    /// legacy file is removed only once the grouped store is written.
    #[test]
    fn intake_store_migrates_legacy_flat_state_without_losing_fingerprints() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("work-events-intake.json");
        let legacy = grouped_state();
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).expect("legacy");

        assert_eq!(load_work_events_intake_state(&path), legacy);
        assert!(path.exists(), "reading never discards the legacy file");

        let mut store = WorkEventsIntakeStore::open(&path);
        assert!(store.is_dirty(), "migration must be persisted");
        assert!(store.group("worktree:/r/wt").is_some());
        assert_eq!(
            store
                .group("ref:refs/remotes/origin/b0")
                .map(|group| group.snapshot.clone()),
            Some(None),
            "migrated groups are unverified until the next scan"
        );
        store.save().expect("save migrated");

        assert!(!path.exists(), "legacy file removed after migration");
        assert_eq!(load_work_events_intake_state(&path), legacy);

        // An older gwt writing the legacy file again does not override the
        // index; the leftover is retired by the next save.
        std::fs::write(&path, b"{\"sources\":{}}").expect("downgrade leftover");
        let mut store = WorkEventsIntakeStore::open(&path);
        assert!(store.is_dirty());
        store.save().expect("retire leftover");
        assert!(!path.exists());
        assert_eq!(load_work_events_intake_state(&path), legacy);
    }

    #[test]
    fn intake_store_reports_unreadable_group_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("work-events-intake.json");
        save_work_events_intake_state(&path, &grouped_state()).expect("seed");
        let groups_dir = tmp.path().join("work-events-intake").join("groups");
        for entry in std::fs::read_dir(&groups_dir).expect("groups") {
            std::fs::write(entry.expect("entry").path(), b"{ not json").expect("corrupt");
        }

        let mut store = WorkEventsIntakeStore::open(&path);
        assert!(store.group_sources("ref:refs/remotes/origin/b0").is_none());
        assert_eq!(
            load_work_events_intake_state(&path),
            WorkEventsIntakeState::default()
        );
    }

    #[test]
    fn content_fingerprint_is_stable_sha256() {
        assert_eq!(content_fingerprint("abc"), content_fingerprint("abc"));
        assert_ne!(content_fingerprint("abc"), content_fingerprint("abd"));
        assert_eq!(content_fingerprint("abc").len(), 64);
    }

    #[test]
    fn incremental_intake_refolds_late_earlier_events_with_accepted_history() {
        let temp = tempfile::tempdir().expect("tempdir");
        let incremental_path = temp.path().join("incremental.json");
        let one_pass_path = temp.path().join("one-pass.json");
        let later = event_json(
            "evt-later-owner",
            "work-later",
            "start",
            "2026-07-15T09:00:00Z",
            ",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"work/later\",\"worktree_path\":\"/repo/work/later\"}",
        );
        let earlier = event_json(
            "evt-earlier-owner",
            "work-earlier",
            "start",
            "2026-07-15T08:00:00Z",
            ",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"work/earlier\",\"worktree_path\":\"/repo/work/earlier\"}",
        );

        ingest_work_events_content(&incremental_path, &later).expect("later event first");
        let second = ingest_work_events_content(&incremental_path, &earlier)
            .expect("late discovery of earlier event");
        assert_eq!(second.applied, 1);

        ingest_work_events_contents(&one_pass_path, [later.as_str(), earlier.as_str()])
            .expect("globally ordered one-pass intake");
        let incremental = load_workspace_work_items_from_path(&incremental_path)
            .unwrap()
            .unwrap();
        let one_pass = load_workspace_work_items_from_path(&one_pass_path)
            .unwrap()
            .unwrap();
        assert_eq!(
            incremental.work_items, one_pass.work_items,
            "source arrival across runs must not change canonical Session ownership"
        );
        assert!(incremental
            .work_items
            .iter()
            .any(|item| item.id == "work-earlier"));
        assert!(incremental
            .work_items
            .iter()
            .all(|item| item.id != "work-later"));
    }

    #[test]
    fn late_owner_refold_restores_eventless_legacy_snapshot_without_rejected_metadata() {
        let temp = tempfile::tempdir().expect("tempdir");
        let incremental_path = temp.path().join("incremental.json");
        let one_pass_path = temp.path().join("one-pass.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut legacy = WorkItemsProjection::empty(t0);
        let mut legacy_start = WorkEvent::new(WorkEventKind::Start, "work-later", t0);
        legacy_start.title = Some("Trusted legacy title".to_string());
        legacy_start.owner = Some("trusted-owner".to_string());
        legacy_start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/later".to_string()),
            worktree_path: Some("/repo/work/later".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        legacy.apply_event(legacy_start);
        legacy.work_items[0].events.clear();
        save_workspace_work_items_projection_to_path(&incremental_path, &legacy).unwrap();
        save_workspace_work_items_projection_to_path(&one_pass_path, &legacy).unwrap();

        let later = event_json(
            "evt-later",
            "work-later",
            "update",
            "2026-07-15T09:00:00Z",
            ",\"title\":\"Rejected event title\",\"owner\":\"rejected-owner\",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"work/later\",\"worktree_path\":\"/repo/work/later\"}",
        );
        let earlier = event_json(
            "evt-earlier",
            "work-owner",
            "start",
            "2026-07-15T08:00:00Z",
            ",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"work/owner\",\"worktree_path\":\"/repo/work/owner\"}",
        );

        ingest_work_events_content(&incremental_path, &later).unwrap();
        ingest_work_events_content(&incremental_path, &earlier).unwrap();
        ingest_work_events_contents(&one_pass_path, [later.as_str(), earlier.as_str()]).unwrap();

        let incremental = load_workspace_work_items_from_path(&incremental_path)
            .unwrap()
            .unwrap();
        let one_pass = load_workspace_work_items_from_path(&one_pass_path)
            .unwrap()
            .unwrap();
        assert_eq!(incremental.work_items, one_pass.work_items);
        let restored = incremental
            .work_items
            .iter()
            .find(|item| item.id == "work-later")
            .unwrap();
        assert_eq!(restored.title, "Trusted legacy title");
        assert_eq!(restored.owner.as_deref(), Some("trusted-owner"));
        assert!(restored.events.is_empty());
        assert!(restored
            .agents
            .iter()
            .all(|agent| agent.session_id != "session-shared"));
    }

    #[test]
    fn late_owner_refold_drops_container_from_newly_rejected_event() {
        let temp = tempfile::tempdir().expect("tempdir");
        let works = temp.path().join("works.json");
        let target = event_json(
            "evt-target",
            "work-target",
            "start",
            "2026-07-15T07:00:00Z",
            ",\"execution_container\":{\"branch\":\"work/target\",\"worktree_path\":\"/repo/work/target\"}",
        );
        let later = event_json(
            "evt-later",
            "work-target",
            "update",
            "2026-07-15T09:00:00Z",
            ",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"feature/foreign\",\"worktree_path\":\"/repo/feature/foreign\"}",
        );
        let earlier = event_json(
            "evt-earlier",
            "work-owner",
            "start",
            "2026-07-15T08:00:00Z",
            ",\"agent_session_id\":\"session-shared\",\"execution_container\":{\"branch\":\"work/owner\",\"worktree_path\":\"/repo/work/owner\"}",
        );

        ingest_work_events_contents(&works, [target.as_str(), later.as_str()]).unwrap();
        ingest_work_events_content(&works, &earlier).unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert!(target
            .execution_containers
            .iter()
            .all(|container| container.branch.as_deref() != Some("feature/foreign")));
        assert!(target.events.iter().all(|event| event.id != "evt-later"));
    }

    #[test]
    fn discarded_close_cutoff_is_stable_after_later_updates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let incremental_path = temp.path().join("incremental.json");
        let rebuilt_path = temp.path().join("rebuilt.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t3 = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-discarded", t0);
        start.id = "evt-start".to_string();
        let mut discard = WorkEvent::new(WorkEventKind::Discard, "work-discarded", t1);
        discard.id = "evt-discard".to_string();
        let mut discovered = WorkEvent::new(WorkEventKind::Update, "work-discarded", t2);
        discovered.id = "evt-discovered".to_string();
        discovered.summary = Some("late-discovered metadata".to_string());
        let mut heartbeat = WorkEvent::new(WorkEventKind::Update, "work-discarded", t3);
        heartbeat.id = "evt-heartbeat".to_string();

        let mut incremental = WorkItemsProjection::empty(t0);
        for event in [start.clone(), discard.clone(), heartbeat.clone()] {
            incremental.apply_event(event);
        }
        save_workspace_work_items_projection_to_path(&incremental_path, &incremental).unwrap();
        ingest_work_events_content(
            &incremental_path,
            &serde_json::to_string(&discovered).unwrap(),
        )
        .unwrap();

        let shared = [start, discovered, heartbeat]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let local = serde_json::to_string(&discard).unwrap();
        rebuild_work_events_contents(&rebuilt_path, [shared.as_str()], Some(&local)).unwrap();

        let incremental = load_workspace_work_items_from_path(&incremental_path)
            .unwrap()
            .unwrap();
        let rebuilt = load_workspace_work_items_from_path(&rebuilt_path)
            .unwrap()
            .unwrap();
        assert_eq!(
            incremental.work_items, rebuilt.work_items,
            "incremental intake and full rebuild must use the original Discard instant"
        );
        let item = &incremental.work_items[0];
        assert!(item.discarded);
        assert!(item.events.iter().any(|event| event.id == "evt-discovered"));
    }

    #[test]
    fn late_session_owner_rechecks_duplicate_event_provenance() {
        let temp = tempfile::tempdir().expect("tempdir");
        let works = temp.path().join("works.json");
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut primary = WorkEvent::new(WorkEventKind::Update, "work-target", t2);
        primary.id = "evt-duplicate".to_string();
        primary.title = Some("A canonical copy".to_string());
        primary.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/target".to_string()),
            worktree_path: Some("/repo/work/target".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut duplicate = primary.clone();
        duplicate.title = Some("Z duplicate copy".to_string());
        duplicate.agent_session_id = Some("session-shared".to_string());
        duplicate.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("feature/foreign".to_string()),
            worktree_path: Some("/repo/feature/foreign".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let first = [primary, duplicate]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        ingest_work_events_content(&works, &first).unwrap();

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t1);
        owner.id = "evt-owner".to_string();
        owner.agent_session_id = Some("session-shared".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        ingest_work_events_content(&works, &serde_json::to_string(&owner).unwrap()).unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let target = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert!(target
            .execution_containers
            .iter()
            .all(|container| container.branch.as_deref() != Some("feature/foreign")));
        assert!(target
            .agents
            .iter()
            .all(|agent| agent.session_id != "session-shared"));
    }

    #[test]
    fn incremental_intake_retains_all_provenance_for_the_same_duplicate_container() {
        let temp = tempfile::tempdir().expect("tempdir");
        let incremental_path = temp.path().join("incremental.json");
        let rebuilt_path = temp.path().join("rebuilt.json");
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut canonical = WorkEvent::new(WorkEventKind::Update, "work-target", t2);
        canonical.id = "evt-duplicate".to_string();
        canonical.title = Some("A canonical copy".to_string());
        let duplicate_container = WorkspaceExecutionContainerRef {
            branch: Some("feature/shared".to_string()),
            worktree_path: Some("/repo/feature/shared".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let mut conflicting_duplicate = canonical.clone();
        conflicting_duplicate.title = Some("B conflicting duplicate".to_string());
        conflicting_duplicate.agent_session_id = Some("session-shared".to_string());
        conflicting_duplicate.execution_container = Some(duplicate_container.clone());
        let mut valid_duplicate = canonical.clone();
        valid_duplicate.title = Some("C valid duplicate".to_string());
        valid_duplicate.execution_container = Some(duplicate_container.clone());

        let initial = [&canonical, &conflicting_duplicate, &valid_duplicate]
            .into_iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let initial_report = ingest_work_events_content(&incremental_path, &initial).unwrap();
        assert_eq!(
            initial_report.applied, 1,
            "multiple provenance variants for one event id count as one applied event"
        );

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t1);
        owner.id = "evt-owner".to_string();
        owner.agent_session_id = Some("session-shared".to_string());
        owner.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/owner".to_string()),
            worktree_path: Some("/repo/work/owner".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        ingest_work_events_content(&incremental_path, &serde_json::to_string(&owner).unwrap())
            .unwrap();

        let full_content = [&canonical, &conflicting_duplicate, &valid_duplicate, &owner]
            .into_iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&rebuilt_path, [full_content.as_str()], None).unwrap();

        let incremental = load_workspace_work_items_from_path(&incremental_path)
            .unwrap()
            .unwrap();
        let rebuilt = load_workspace_work_items_from_path(&rebuilt_path)
            .unwrap()
            .unwrap();
        assert_eq!(incremental.work_items, rebuilt.work_items);
        let target = incremental
            .work_items
            .iter()
            .find(|item| item.id == "work-target")
            .unwrap();
        assert!(target
            .execution_containers
            .iter()
            .any(|container| workspace_execution_container_same(container, &duplicate_container)));
    }

    #[test]
    fn incremental_intake_counts_one_applied_event_across_timestamp_variants() {
        let temp = tempfile::tempdir().expect("tempdir");
        let works = temp.path().join("works.json");
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut canonical = WorkEvent::new(WorkEventKind::Update, "work-target", t1);
        canonical.id = "evt-duplicate".to_string();
        canonical.title = Some("Canonical copy".to_string());

        let duplicate_container = WorkspaceExecutionContainerRef {
            branch: Some("feature/shared".to_string()),
            worktree_path: Some("/repo/feature/shared".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let mut later_duplicate = canonical.clone();
        later_duplicate.updated_at = t2;
        later_duplicate.execution_container = Some(duplicate_container.clone());

        let content = [&canonical, &later_duplicate]
            .into_iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let report = ingest_work_events_content(&works, &content).unwrap();

        assert_eq!(
            report.applied, 1,
            "one event id counts once even when provenance variants use different timestamps"
        );
        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        assert!(projection.work_items[0]
            .execution_containers
            .iter()
            .any(|container| workspace_execution_container_same(container, &duplicate_container)));
    }

    #[test]
    fn eventless_legacy_merge_retains_duplicate_event_provenance() {
        let temp = tempfile::tempdir().expect("tempdir");
        let works = temp.path().join("works.json");
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut legacy = WorkItemsProjection::empty(t0);
        let mut legacy_start = WorkEvent::new(WorkEventKind::Start, "work-legacy", t0);
        legacy_start.title = Some("Legacy title".to_string());
        legacy.apply_event(legacy_start);
        legacy.work_items[0].events.clear();
        save_workspace_work_items_projection_to_path(&works, &legacy).unwrap();

        let mut primary = WorkEvent::new(WorkEventKind::Update, "work-legacy", t1);
        primary.id = "evt-duplicate".to_string();
        primary.title = Some("A canonical copy".to_string());
        primary.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/legacy".to_string()),
            worktree_path: Some("/repo/work/legacy".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut duplicate = primary.clone();
        duplicate.title = Some("Z duplicate copy".to_string());
        duplicate.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("origin/work/legacy".to_string()),
            worktree_path: Some("/other-machine/work/legacy".into()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let shared = [primary, duplicate]
            .into_iter()
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        rebuild_work_events_contents(&works, [shared.as_str()], None).unwrap();

        let mut unrelated = WorkEvent::new(WorkEventKind::Start, "work-unrelated", t2);
        unrelated.id = "evt-unrelated".to_string();
        ingest_work_events_content(&works, &serde_json::to_string(&unrelated).unwrap()).unwrap();

        let projection = load_workspace_work_items_from_path(&works)
            .unwrap()
            .unwrap();
        let legacy = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy")
            .unwrap();
        assert!(legacy.execution_containers.iter().any(|container| {
            container.worktree_path.as_deref()
                == Some(std::path::Path::new("/other-machine/work/legacy"))
        }));
        assert!(
            !legacy.duplicate_event_containers.is_empty(),
            "legacy merge must carry duplicate provenance into the next refold"
        );
    }

    fn worktree_container(branch: &str, worktree_path: &str) -> WorkspaceExecutionContainerRef {
        WorkspaceExecutionContainerRef {
            branch: Some(branch.to_string()),
            worktree_path: Some(std::path::PathBuf::from(worktree_path)),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        }
    }

    /// Issue #3524 (folded into #3606): the legacy-metadata merge decides for
    /// itself which containers are already present. Consolidating a pre-#3466
    /// store split is exactly when two views of one origin, each holding a
    /// worktree on the same branch name, first meet in one projection — so this
    /// path must key on the worktree path too, or the legacy row silently
    /// absorbs and erases the rebuilt row's worktree.
    #[test]
    fn eventless_legacy_merge_keeps_two_worktrees_on_one_branch() {
        let at = "2026-08-16T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(at);
        let mut rebuilt = WorkEvent::new(WorkEventKind::Start, "work-two-worktrees", at);
        rebuilt.status_category = Some(WorkspaceStatusCategory::Active);
        rebuilt.execution_container =
            Some(worktree_container("work/shared", "/layout-b/work/shared"));
        projection.apply_event(rebuilt);

        let legacy = WorkItem {
            id: "work-two-worktrees".to_string(),
            title: "work/shared".to_string(),
            intent: None,
            summary: None,
            progress_summary: None,
            status_category: WorkspaceStatusCategory::Idle,
            owner: None,
            created_at: at,
            updated_at: at,
            completed_at: None,
            agents: Vec::new(),
            execution_containers: vec![worktree_container("work/shared", "/layout-a/work/shared")],
            board_refs: Vec::new(),
            related_work_item_ids: Vec::new(),
            events: Vec::new(),
            legacy_metadata_snapshot: None,
            legacy_metadata_authoritative: false,
            legacy_metadata_snapshot_at: None,
            duplicate_event_containers: BTreeMap::new(),
            discarded: false,
            discarded_at: None,
        };
        merge_eventless_legacy_item(&mut projection, legacy);

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-two-worktrees")
            .expect("merged item");
        let mut paths: Vec<_> = item
            .execution_containers
            .iter()
            .filter_map(|container| container.worktree_path.clone())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                std::path::PathBuf::from("/layout-a/work/shared"),
                std::path::PathBuf::from("/layout-b/work/shared"),
            ],
            "distinct worktrees on one branch survive the legacy merge"
        );
    }
}
