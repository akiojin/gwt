//! Issue #8150: time one Work event ingest against a real checkout, so the
//! same scenario can be compared between two builds.
//!
//! ```text
//! work_events_ingest_probe <checkout> <dir>/project-state/works.json [passes] [full|incremental]
//! ```
//!
//! Each pass is one intake, exactly as the host runs it. Change the checkout
//! between two runs (add a shard, remove a worktree, move a ref) to measure
//! what that change costs. Run it with an isolated `HOME`.

use std::{path::PathBuf, time::Instant};

/// CPU time of this process and of the children it waited for, in ms.
#[cfg(unix)]
fn cpu_ms() -> (f64, f64) {
    let usage = |who| {
        // SAFETY: getrusage only writes the zeroed struct it is given.
        let usage = unsafe {
            let mut usage: libc::rusage = std::mem::zeroed();
            libc::getrusage(who, &mut usage);
            usage
        };
        let ms = |time: libc::timeval| time.tv_sec as f64 * 1000.0 + time.tv_usec as f64 / 1000.0;
        ms(usage.ru_utime) + ms(usage.ru_stime)
    };
    (usage(libc::RUSAGE_SELF), usage(libc::RUSAGE_CHILDREN))
}

#[cfg(not(unix))]
fn cpu_ms() -> (f64, f64) {
    (0.0, 0.0)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(checkout), Some(works)) = (args.next(), args.next()) else {
        eprintln!(
            "usage: work_events_ingest_probe <checkout> <works.json> [passes] [full|incremental]"
        );
        std::process::exit(2);
    };
    let passes = args
        .next()
        .map_or(1, |value| value.parse().expect("passes"));
    let engine = match args.next().as_deref() {
        Some("full") => gwt_config::WorkHistoryEngine::Full,
        _ => gwt_config::WorkHistoryEngine::Incremental,
    };
    // Like the host: small updates are appended beside `works.json`.
    gwt_core::workspace_projection::enable_work_items_overlay_writes();
    let (checkout, works) = (PathBuf::from(checkout), PathBuf::from(works));
    let state = works.with_file_name("work-events-intake.json");
    for pass in 1..=passes {
        let (started, before) = (Instant::now(), cpu_ms());
        let summary = gwt::project_work_events::ingest_project_work_events(
            &checkout, &works, &state, None, engine,
        );
        let after = cpu_ms();
        println!(
            "pass={pass} wall_ms={:.0} cpu_ms={:.0} child_cpu_ms={:.0} applied={} rebuilt={} \
             trigger={} ingested={} skipped={} rederived={} state_mb={:.1} written_kb={} error={}",
            started.elapsed().as_secs_f64() * 1000.0,
            after.0 - before.0,
            after.1 - before.1,
            summary.events_applied,
            summary.projection_rebuilt,
            summary
                .rebuild_trigger
                .as_ref()
                .map_or("-", |trigger| trigger.cause.as_str()),
            summary.sources_ingested,
            summary.sources_skipped,
            summary.sources_rederived,
            summary.state_bytes as f64 / 1_048_576.0,
            summary.state_bytes_written / 1024,
            summary
                .load_error
                .map_or_else(|| "-".to_string(), |error| error.to_string()),
        );
    }
}
