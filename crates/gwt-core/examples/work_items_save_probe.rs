//! Issue #8111: time loading and saving a Work items projection of the scale
//! measured on a long-lived host, so a control and a treatment build can be
//! compared on the same fixture (`docs/perf/issue-8111/README.md` §5).
//!
//! ```text
//! work_items_save_probe generate <dir>/project-state/works.json
//! work_items_save_probe measure  <dir>/project-state/works.json [rounds]
//! work_items_save_probe update   <dir>/project-state/works.json [rounds] [overlay]
//! work_items_save_probe transact <dir>/project-state/works.json [rounds] [overlay]
//! ```
//!
//! `update` (Issue #8121) applies one Update event to a busy Work per round
//! and also reports the CPU time of each round. `transact` runs the whole
//! Work state transaction a `workspace.update` runs: preconditions, close
//! recovery, marker, Works and current projection. With `overlay` the process
//! appends its updates as a host does.

use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use gwt_core::{
    timestamp::UtcTimestamp,
    workspace_projection::{
        load_workspace_work_items_from_path, save_workspace_work_items_projection_to_path,
        WorkEvent, WorkEventKind, WorkItemsProjection,
    },
};

const WORKS: i64 = 2_700;
/// Works whose inline history was compacted and that carry inherited proof.
const BUSY_WORKS: i64 = 300;
const INHERITED_IDENTITIES_PER_BUSY_WORK: usize = 2_130;

/// About 2,700 Works, 44k inline events of roughly 1 KB, and 640k accepted
/// close identities held by the Works whose history was compacted.
fn generate(path: &Path) {
    let base = 1_700_000_000i64;
    let at = |seconds: i64| UtcTimestamp::from_unix_seconds(base + seconds).expect("timestamp");
    let mut items = WorkItemsProjection::empty(at(0));
    let filler = "x".repeat(900);
    for index in 0..WORKS {
        let id = format!("work-{index:05}");
        let events = if index < BUSY_WORKS { 60 } else { 12 };
        for step in 0..events {
            let kind = if step == 0 {
                WorkEventKind::Start
            } else {
                WorkEventKind::Update
            };
            let mut event = WorkEvent::new(kind, id.clone(), at(index * 100 + step));
            event.title = Some(format!("Work {index}"));
            event.progress_summary = Some(format!("{step} {filler}"));
            items.apply_event(event);
        }
    }
    save_workspace_work_items_projection_to_path(path, &items).expect("save fixture");

    // The inherited identities belong to events that compaction already
    // dropped, so they only exist in the proof of the published projection.
    let proofs_path = path.with_extension("close-proofs.json");
    let mut proofs: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&proofs_path).expect("read proofs"))
            .expect("proofs json");
    let snapshot = proofs["snapshots"]
        .as_array_mut()
        .and_then(|snapshots| snapshots.last_mut())
        .expect("published snapshot");
    for index in 0..BUSY_WORKS {
        let events = snapshot["events"][format!("work-{index:05}")]
            .as_object_mut()
            .expect("busy Work proof");
        for extra in 0..INHERITED_IDENTITIES_PER_BUSY_WORK {
            events.insert(
                format!("{extra:08x}-0000-4000-8000-{extra:012x}"),
                serde_json::Value::String("d".repeat(64)),
            );
        }
    }
    std::fs::write(
        &proofs_path,
        serde_json::to_vec_pretty(&proofs).expect("proofs json"),
    )
    .expect("write proofs");
}

fn measure(path: &Path, rounds: usize) {
    let mut loads = Vec::with_capacity(rounds);
    let mut saves = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let started = Instant::now();
        let mut items = load_workspace_work_items_from_path(path)
            .expect("load")
            .expect("fixture exists");
        loads.push(started.elapsed().as_secs_f64() * 1000.0);
        // A summary-sized change to one Work, as `workspace.update` makes.
        let last = items.work_items.last_mut().expect("Work");
        last.summary = Some(format!("probe round {round} {:?}", Instant::now()));
        let started = Instant::now();
        save_workspace_work_items_projection_to_path(path, &items).expect("save");
        saves.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    for (name, mut values) in [("load", loads), ("save", saves)] {
        values.sort_by(f64::total_cmp);
        // Nearest-rank, as `docs/perf/README.md` reports percentiles.
        let rank = |p: f64| values[((p * values.len() as f64).ceil() as usize).max(1) - 1];
        println!(
            "{name}: n={} p50={:.1} p95={:.1} max={:.1} (ms)",
            values.len(),
            rank(0.5),
            rank(0.95),
            values[values.len() - 1]
        );
    }
}

/// CPU time this process has used, in milliseconds.
#[cfg(unix)]
fn cpu_ms() -> f64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call only writes the timespec it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
    time.tv_sec as f64 * 1000.0 + time.tv_nsec as f64 / 1_000_000.0
}

#[cfg(not(unix))]
fn cpu_ms() -> f64 {
    0.0
}

fn report(name: &str, mut values: Vec<f64>) {
    values.sort_by(f64::total_cmp);
    let rank = |p: f64| values[((p * values.len() as f64).ceil() as usize).max(1) - 1];
    println!(
        "{name}: n={} p50={:.1} p95={:.1} max={:.1} (ms)",
        values.len(),
        rank(0.5),
        rank(0.95),
        values[values.len() - 1]
    );
}

/// One Update event on a Work whose inline history is at its cap, per round.
fn update(path: &Path, rounds: usize, overlay: bool) {
    if overlay {
        gwt_core::workspace_projection::enable_work_items_overlay_writes();
    }
    // A host has the projection decoded before an update arrives.
    load_workspace_work_items_from_path(path)
        .expect("load")
        .expect("fixture exists");
    let (mut wall, mut cpu) = (Vec::new(), Vec::new());
    for round in 0..rounds {
        let (started, cpu_started) = (Instant::now(), cpu_ms());
        let mut items = load_workspace_work_items_from_path(path)
            .expect("load")
            .expect("fixture exists");
        let mut event = WorkEvent::new(
            WorkEventKind::Update,
            "work-00000",
            UtcTimestamp::from_unix_seconds(1_800_000_000 + round as i64).expect("timestamp"),
        );
        event.progress_summary = Some(format!("probe round {round}"));
        items.apply_event(event);
        save_workspace_work_items_projection_to_path(path, &items).expect("save");
        wall.push(started.elapsed().as_secs_f64() * 1000.0);
        cpu.push(cpu_ms() - cpu_started);
    }
    report("update wall", wall);
    report("update cpu", cpu);
}

/// One Work state transaction per round, as a host runs for each update.
fn transact(path: &Path, rounds: usize, overlay: bool) {
    use gwt_core::workspace_projection::{
        save_workspace_projection_to_path, transact_workspace_state_at, WorkspaceProjection,
    };
    if overlay {
        gwt_core::workspace_projection::enable_work_items_overlay_writes();
    }
    let state = path.parent().expect("project-state");
    let current = state.join("current.json");
    let events = state.join("probe-events.jsonl");
    let root = state.join("repo");
    let projection = WorkspaceProjection::default_for_project(&root);
    let work_id = projection.id.clone();
    save_workspace_projection_to_path(&current, &projection).expect("current");
    let (mut wall, mut cpu) = (Vec::new(), Vec::new());
    // The first round creates the Work and warms the host's caches.
    for round in 0..=rounds {
        let (started, cpu_started) = (Instant::now(), cpu_ms());
        transact_workspace_state_at(&current, path, &events, &root, |_, _, _| {
            let kind = if round == 0 {
                WorkEventKind::Start
            } else {
                WorkEventKind::Update
            };
            let mut event = WorkEvent::new(
                kind,
                work_id.clone(),
                UtcTimestamp::from_unix_seconds(1_900_000_000 + round as i64).expect("timestamp"),
            );
            event.progress_summary = Some(format!("probe round {round}"));
            Ok(((), vec![event]))
        })
        .expect("transaction");
        if round > 0 {
            wall.push(started.elapsed().as_secs_f64() * 1000.0);
            cpu.push(cpu_ms() - cpu_started);
        }
    }
    report("transaction wall", wall);
    report("transaction cpu", cpu);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(mode), Some(path)) = (args.next(), args.next().map(PathBuf::from)) else {
        eprintln!(
            "usage: work_items_save_probe <generate|measure|update|transact> <works.json> [rounds] [overlay]"
        );
        std::process::exit(2);
    };
    match mode.as_str() {
        "generate" => generate(&path),
        "measure" => measure(
            &path,
            args.next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(20),
        ),
        "transact" => transact(
            &path,
            args.next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(20),
            args.next().as_deref() == Some("overlay"),
        ),
        "update" => update(
            &path,
            args.next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(20),
            args.next().as_deref() == Some("overlay"),
        ),
        other => {
            eprintln!("unknown mode: {other}");
            std::process::exit(2);
        }
    }
}
