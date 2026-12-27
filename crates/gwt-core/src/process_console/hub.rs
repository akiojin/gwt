//! `ProcessConsoleHub` — ephemeral ring-buffer + broadcast for process console lines.
//!
//! The hub is the single in-memory surface that the Logs window's Process
//! facet reads from. It is owned by `LoggingHandles` (set up in `gwt-core`
//! during `logging::init`) and handed to the GUI runtime so the WebSocket
//! dispatcher can subscribe.
//!
//! Storage strategy (SPEC-1924 FR-038 / NFR-006):
//!
//! - One bounded `VecDeque<ProcessLine>` per [`ProcessKind`]
//! - Default capacity 5000 lines / kind; the oldest line is dropped on overflow
//! - A `tokio::sync::broadcast::Sender<ProcessLine>` with a small capacity for
//!   live forwarding. Slow subscribers may lag and miss intermediate lines —
//!   the ring buffer is the durable replay surface.
//!
//! The hub is `Clone` cheap (it wraps `Arc<Mutex<...>>`) so any caller can
//! grab a handle without coordination.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;

use super::kind::ProcessKind;
use super::line::ProcessLine;

/// Process-wide hub installed by `gwt_core::logging::init`. Used by
/// synchronous callers (gh / git / docker / runner wrappers) that do
/// not have a direct handle to `LoggingHandles`.
///
/// `set_global` returns an error if a hub was already installed; this
/// is intentional so that double-init in tests is loud rather than
/// silently leaking.
static GLOBAL_HUB: OnceLock<ProcessConsoleHub> = OnceLock::new();

/// Default capacity per kind. Mirrors SPEC-1924 NFR-006.
pub const DEFAULT_RING_CAPACITY: usize = 5000;

/// Broadcast channel capacity. Slow subscribers may receive `Lagged`
/// errors; the ring buffer is the durable replay surface.
const DEFAULT_BROADCAST_CAPACITY: usize = 1024;

/// Cheap `Clone` handle to the process console.
///
/// All clones share the same ring buffers and broadcast sender.
#[derive(Clone)]
pub struct ProcessConsoleHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    capacity: usize,
    rings: [Mutex<Ring>; ProcessKind::ALL.len()],
    /// Where the numbers of this run start: when it started, in microseconds.
    /// So a number of an earlier run is never one of this run.
    first_seq: u64,
    last_seq: AtomicU64,
    sender: broadcast::Sender<ProcessLine>,
}

#[derive(Default)]
struct Ring {
    lines: VecDeque<ProcessLine>,
    /// The newest line that had to go.
    dropped: u64,
}

/// What a reader that knows the hub up to one line has not seen yet.
#[derive(Debug, Clone, Default)]
pub struct ProcessConsoleNews {
    /// The line these come after. 0 means that these are all there are, also
    /// when the reader asked with a number of an earlier run of gwt.
    pub after: u64,
    /// In the order they were pushed.
    pub lines: Vec<ProcessLine>,
    /// Ask for what comes after this one next.
    pub last_seq: u64,
    /// Kinds of which some of these lines are gone.
    pub cut: Vec<ProcessKind>,
}

impl ProcessConsoleHub {
    /// Build a hub with the default 5000-line ring buffer per kind.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_RING_CAPACITY)
    }

    /// Build a hub with a custom ring buffer capacity (test-only knob).
    pub fn with_capacity(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(DEFAULT_BROADCAST_CAPACITY);
        let rings = std::array::from_fn(|_| Mutex::new(Ring::default()));
        let first_seq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |since| since.as_micros() as u64);
        Self {
            inner: Arc::new(HubInner {
                capacity,
                rings,
                first_seq,
                last_seq: AtomicU64::new(first_seq),
                sender,
            }),
        }
    }

    /// Push a line into the kind's ring buffer and broadcast it.
    ///
    /// The broadcast is best-effort; if there are no live subscribers the
    /// send returns an error which we silently drop. The ring buffer is
    /// always updated so the next subscriber can replay history.
    pub fn push(&self, mut line: ProcessLine) {
        let idx = kind_index(line.kind);
        if let Ok(mut ring) = self.inner.rings[idx].lock() {
            // Under the lock: a reader that knows of this number waits here
            // for the line itself.
            line.seq = self.inner.last_seq.fetch_add(1, Ordering::SeqCst) + 1;
            if ring.lines.len() == self.inner.capacity {
                if let Some(old) = ring.lines.pop_front() {
                    ring.dropped = old.seq;
                }
            }
            ring.lines.push_back(line.clone());
        }
        let _ = self.inner.sender.send(line);
    }

    /// Snapshot the ring buffer for one kind, oldest first.
    pub fn snapshot_kind(&self, kind: ProcessKind) -> Vec<ProcessLine> {
        let idx = kind_index(kind);
        self.inner.rings[idx]
            .lock()
            .map(|ring| ring.lines.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Snapshot every ring buffer merged into a single time-sorted vec.
    pub fn snapshot_all(&self) -> Vec<ProcessLine> {
        let mut out: Vec<ProcessLine> = ProcessKind::ALL
            .iter()
            .flat_map(|kind| self.snapshot_kind(*kind))
            .collect();
        out.sort_by_key(|line| line.timestamp);
        out
    }

    /// The lines after `seq`. One that is not of this run counts as 0, which
    /// asks for everything.
    pub fn news_after(&self, seq: u64) -> ProcessConsoleNews {
        let last_seq = self.inner.last_seq.load(Ordering::SeqCst);
        let this_run = self.inner.first_seq..=last_seq;
        let seq = if this_run.contains(&seq) { seq } else { 0 };
        let mut cut = Vec::new();
        let mut lines = Vec::new();
        for (ring, kind) in self.inner.rings.iter().zip(ProcessKind::ALL) {
            let Ok(ring) = ring.lock() else { continue };
            if ring.dropped > seq {
                cut.push(*kind);
            }
            let newer = ring.lines.iter().rev();
            lines.extend(
                newer
                    .skip_while(|line| line.seq > last_seq)
                    .take_while(|line| line.seq > seq)
                    .cloned(),
            );
        }
        lines.sort_unstable_by_key(|line| line.seq);
        ProcessConsoleNews {
            after: seq,
            lines,
            last_seq,
            cut,
        }
    }

    /// Subscribe to the live broadcast stream.
    ///
    /// The returned receiver yields every line pushed AFTER subscription.
    /// Use [`snapshot_kind`](Self::snapshot_kind) or
    /// [`snapshot_all`](Self::snapshot_all) to replay history.
    pub fn subscribe(&self) -> broadcast::Receiver<ProcessLine> {
        self.inner.sender.subscribe()
    }

    /// Ring buffer capacity per kind.
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }
}

/// Install the process-wide hub. Called once by `logging::init`.
///
/// Returns `false` when a hub was already installed (which happens in
/// tests that run multiple init sequences in the same process).
pub fn set_global(hub: ProcessConsoleHub) -> bool {
    GLOBAL_HUB.set(hub).is_ok()
}

/// Borrow the process-wide hub if one was installed by
/// [`set_global`]. Synchronous gh / git / docker / runner wrappers
/// fall back to a freshly allocated hub (orphan instance, ring buffer
/// only) when no global was installed — this keeps unit tests of those
/// crates working without bringing the full logging init along.
pub fn global() -> ProcessConsoleHub {
    if let Some(hub) = GLOBAL_HUB.get() {
        hub.clone()
    } else {
        ProcessConsoleHub::new()
    }
}

impl Default for ProcessConsoleHub {
    fn default() -> Self {
        Self::new()
    }
}

fn kind_index(kind: ProcessKind) -> usize {
    ProcessKind::ALL
        .iter()
        .position(|candidate| *candidate == kind)
        .expect("ProcessKind::ALL is exhaustive")
}

#[cfg(test)]
mod tests {
    use super::super::line::ProcessStream;
    use super::*;

    fn line(kind: ProcessKind, message: &str) -> ProcessLine {
        ProcessLine::new(kind, 1, ProcessStream::Stdout, message)
    }

    #[test]
    fn push_and_snapshot_round_trip_per_kind() {
        let hub = ProcessConsoleHub::new();
        hub.push(line(ProcessKind::Gh, "gh one"));
        hub.push(line(ProcessKind::Git, "git one"));
        hub.push(line(ProcessKind::Gh, "gh two"));

        let gh = hub.snapshot_kind(ProcessKind::Gh);
        assert_eq!(gh.len(), 2);
        assert_eq!(gh[0].message, "gh one");
        assert_eq!(gh[1].message, "gh two");

        let git = hub.snapshot_kind(ProcessKind::Git);
        assert_eq!(git.len(), 1);
        assert_eq!(git[0].message, "git one");

        let docker = hub.snapshot_kind(ProcessKind::Docker);
        assert!(docker.is_empty());
    }

    #[test]
    fn ring_buffer_overflows_oldest_first() {
        let hub = ProcessConsoleHub::with_capacity(3);
        for i in 0..5 {
            hub.push(line(ProcessKind::Gh, &format!("line {i}")));
        }
        let gh = hub.snapshot_kind(ProcessKind::Gh);
        assert_eq!(gh.len(), 3);
        assert_eq!(gh[0].message, "line 2");
        assert_eq!(gh[1].message, "line 3");
        assert_eq!(gh[2].message, "line 4");
    }

    #[test]
    fn snapshot_all_is_time_sorted() {
        let hub = ProcessConsoleHub::new();
        // Explicit timestamps instead of sleeping between `now()` calls, and
        // the earlier line on the kind that comes later in `ProcessKind::ALL`
        // so the assertion proves time ordering rather than kind order.
        let mut l1 = ProcessLine::new(ProcessKind::Docker, 1, ProcessStream::Stdout, "first");
        l1.timestamp = crate::timestamp::UtcTimestamp::from_timestamp(1_000, 0).unwrap();
        let mut l2 = ProcessLine::new(ProcessKind::Git, 2, ProcessStream::Stdout, "second");
        l2.timestamp = crate::timestamp::UtcTimestamp::from_timestamp(1_000, 1).unwrap();
        hub.push(l2.clone());
        hub.push(l1.clone());
        let merged = hub.snapshot_all();
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].message, "first");
        assert_eq!(merged[1].message, "second");
    }

    #[tokio::test]
    async fn subscribe_receives_live_lines() {
        let hub = ProcessConsoleHub::new();
        let mut rx = hub.subscribe();
        hub.push(line(ProcessKind::Gh, "live one"));
        let received = rx.recv().await.unwrap();
        assert_eq!(received.message, "live one");
        assert_eq!(received.kind, ProcessKind::Gh);
    }

    #[test]
    fn a_reader_gets_only_what_is_new_and_hears_what_it_missed() {
        let hub = ProcessConsoleHub::with_capacity(3);
        let texts = |news: &ProcessConsoleNews| {
            let texts = news.lines.iter().map(|line| line.message.clone());
            texts.collect::<Vec<_>>()
        };
        hub.push(line(ProcessKind::Gh, "gh 1"));
        hub.push(line(ProcessKind::Git, "git 1"));
        let first = hub.news_after(0);
        assert_eq!(texts(&first), ["gh 1", "git 1"]);
        assert_eq!((first.after, first.cut.len()), (0, 0));
        assert_eq!(first.last_seq, first.lines[1].seq);

        // Nothing new, then five lines of Git where three are kept.
        let none = hub.news_after(first.last_seq);
        assert_eq!((texts(&none).len(), none.last_seq), (0, first.last_seq));
        for number in 2..=6 {
            hub.push(line(ProcessKind::Git, &format!("git {number}")));
        }
        let news = hub.news_after(first.last_seq);
        assert_eq!(texts(&news), ["git 4", "git 5", "git 6"]);
        assert_eq!(
            (news.last_seq, news.after),
            (first.last_seq + 5, first.last_seq)
        );
        assert_eq!(news.cut, [ProcessKind::Git]);
        // The lines this reader has seen may go without a word.
        assert!(hub.news_after(news.last_seq).cut.is_empty());
    }

    /// A page that stayed open while gwt started again asks with the number
    /// it had. The new run may have more lines than that by then.
    #[test]
    fn a_number_of_an_earlier_run_asks_for_everything() {
        let earlier = ProcessConsoleHub::new();
        earlier.push(line(ProcessKind::Gh, "gone"));
        let known = earlier.news_after(0).last_seq;
        std::thread::sleep(std::time::Duration::from_millis(1));

        let hub = ProcessConsoleHub::new();
        for number in 0..5 {
            hub.push(line(ProcessKind::Gh, &format!("line {number}")));
        }
        for not_ours in [0, 1, known, u64::MAX] {
            let news = hub.news_after(not_ours);
            assert_eq!((news.after, news.lines.len()), (0, 5), "{not_ours}");
        }
        // The page has asked while the hub was still empty.
        let empty = ProcessConsoleHub::new();
        let start = empty.news_after(0).last_seq;
        empty.push(line(ProcessKind::Gh, "first"));
        let news = empty.news_after(start);
        assert_eq!((news.after, news.lines.len()), (start, 1));
    }

    #[test]
    fn clone_shares_ring_buffer() {
        let hub = ProcessConsoleHub::new();
        let clone = hub.clone();
        hub.push(line(ProcessKind::Gh, "shared"));
        assert_eq!(clone.snapshot_kind(ProcessKind::Gh).len(), 1);
    }

    #[test]
    fn default_capacity_matches_spec() {
        let hub = ProcessConsoleHub::new();
        assert_eq!(hub.capacity(), DEFAULT_RING_CAPACITY);
    }
}
