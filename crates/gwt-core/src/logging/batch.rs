//! Fewer, larger writes for the canonical log (Issue #8624).
//!
//! Each write takes the lock of the log directory, looks at every daily file
//! and opens the current one, whether it carries one record or a thousand.
//! The worker thread behind the log therefore collects what arrives within a
//! short time. Only records whose loss in a crash matters go out at once.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// How long records may wait for others. Also the longest a tail of the log is
/// behind, and what a hard crash can lose besides the queue.
const INTERVAL: Duration = Duration::from_millis(250);
/// A command that ends soon must not wait for records that never come.
const SHORT_LIFE: Duration = Duration::from_secs(5);
/// Write without waiting for the interval once this much is collected.
const FULL: usize = 256 * 1024;
/// The same warning again after this pause is news.
const REPEAT_PAUSE: Duration = Duration::from_secs(60);
/// Different warnings remembered at a time.
const REMEMBERED: usize = 256;

struct Repeat {
    count: u64,
    last: Instant,
}

/// The records of one log that were not written yet.
pub(super) struct Batch {
    bytes: Vec<u8>,
    records: u64,
    urgent: bool,
    next_write: Instant,
    warnings: HashMap<u64, Repeat>,
}

impl Batch {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            bytes: Vec::new(),
            records: 0,
            urgent: false,
            next_write: now,
            warnings: HashMap::new(),
        }
    }

    /// Collect one complete record. `true` when the batch is full.
    pub(super) fn push(&mut self, record: &[u8], now: Instant) -> bool {
        // An unescaped key cannot be part of a logged text.
        if contains(record, br#""level":"ERROR""#) {
            self.urgent = true;
        } else if contains(record, br#""level":"WARN""#) {
            match self.count_warning(record, now) {
                1 => {}
                // 2, 4, 8, …: the number is never more than half behind, and
                // nothing has to be written when the process ends.
                count if count.is_power_of_two() => {
                    self.take(&with_count(record, count));
                    return self.bytes.len() >= FULL;
                }
                _ => return false,
            }
        }
        self.take(record);
        self.bytes.len() >= FULL
    }

    fn take(&mut self, record: &[u8]) {
        self.bytes.extend_from_slice(record);
        self.records += 1;
    }

    /// How often this warning came without a longer pause, this one included.
    fn count_warning(&mut self, record: &[u8], now: Instant) -> u64 {
        let mut hasher = DefaultHasher::new();
        let (before, after) = around_timestamp(record);
        before.hash(&mut hasher);
        after.hash(&mut hasher);
        let key = hasher.finish();
        if self.warnings.len() >= REMEMBERED && !self.warnings.contains_key(&key) {
            self.warnings
                .retain(|_, repeat| now.saturating_duration_since(repeat.last) < REPEAT_PAUSE);
            if self.warnings.len() >= REMEMBERED {
                self.warnings.clear();
            }
        }
        let repeat = self.warnings.entry(key).or_insert(Repeat {
            count: 0,
            last: now,
        });
        if now.saturating_duration_since(repeat.last) >= REPEAT_PAUSE {
            repeat.count = 0;
        }
        repeat.count += 1;
        repeat.last = now;
        repeat.count
    }

    /// How long the caller waits before it writes, or `None` when there is
    /// nothing to write.
    pub(super) fn wait(&self, started: Instant, now: Instant) -> Option<Duration> {
        if self.bytes.is_empty() {
            return None;
        }
        if self.urgent || now.saturating_duration_since(started) < SHORT_LIFE {
            return Some(Duration::ZERO);
        }
        Some(self.next_write.saturating_duration_since(now))
    }

    /// The collected records, how many they are, and an empty batch again.
    pub(super) fn drain(&mut self, now: Instant) -> (Vec<u8>, u64) {
        self.urgent = false;
        self.next_write = now + INTERVAL;
        (
            std::mem::take(&mut self.bytes),
            std::mem::take(&mut self.records),
        )
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn contains(record: &[u8], needle: &[u8]) -> bool {
    find(record, needle).is_some()
}

/// The record without its time, which is all that tells repeats apart.
fn around_timestamp(record: &[u8]) -> (&[u8], &[u8]) {
    const KEY: &[u8] = br#""timestamp":""#;
    let Some(start) = find(record, KEY).map(|at| at + KEY.len()) else {
        return (record, &[]);
    };
    let end = record[start..]
        .iter()
        .position(|byte| *byte == b'"')
        .map_or(record.len(), |length| start + length);
    (&record[..start], &record[end..])
}

/// The record with `repeated` among its fields.
fn with_count(record: &[u8], count: u64) -> Vec<u8> {
    const KEY: &[u8] = br#""fields":{"#;
    let Some(at) = find(record, KEY).map(|at| at + KEY.len()) else {
        return record.to_vec();
    };
    let more = if record.get(at) == Some(&b'}') {
        ""
    } else {
        ","
    };
    let mut counted = record[..at].to_vec();
    counted.extend_from_slice(format!(r#""repeated":{count}{more}"#).as_bytes());
    counted.extend_from_slice(&record[at..]);
    counted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(level: &str, second: u32, message: &str) -> Vec<u8> {
        format!(
            r#"{{"timestamp":"2026-12-26T00:00:{second:02}Z","level":"{level}","fields":{{"message":"{message}"}},"target":"t"}}"#
        )
        .into_bytes()
        .into_iter()
        .chain([b'\n'])
        .collect()
    }

    fn lines(batch: &mut Batch, now: Instant) -> Vec<serde_json::Value> {
        let (bytes, records) = batch.drain(now);
        let lines: Vec<_> = String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len() as u64, records);
        lines
    }

    #[test]
    fn records_wait_for_each_other_but_an_error_does_not() {
        let start = Instant::now();
        let mut batch = Batch::new(start);
        assert_eq!(batch.wait(start, start), None);
        batch.push(&record("INFO", 0, "early"), start);
        assert_eq!(
            batch.wait(start, start),
            Some(Duration::ZERO),
            "a process that just started may end at once"
        );
        let late = start + SHORT_LIFE;
        assert_eq!(batch.wait(start, late), Some(Duration::ZERO));
        assert_eq!(lines(&mut batch, late).len(), 1);

        batch.push(&record("INFO", 1, "a"), late);
        batch.push(&record("DEBUG", 1, "b"), late);
        assert_eq!(batch.wait(start, late), Some(INTERVAL));
        batch.push(&record("ERROR", 1, "c"), late);
        assert_eq!(batch.wait(start, late), Some(Duration::ZERO));
        assert_eq!(lines(&mut batch, late).len(), 3);
        batch.push(&record("INFO", 2, r#"\"level\":\"ERROR\""#), late);
        assert_eq!(batch.wait(start, late), Some(INTERVAL), "a text, no level");
        assert_eq!(batch.wait(start, late + INTERVAL), Some(Duration::ZERO));
    }

    #[test]
    fn a_full_batch_does_not_wait() {
        let start = Instant::now();
        let mut batch = Batch::new(start);
        let long = "x".repeat(FULL / 2);
        assert!(!batch.push(&record("INFO", 0, &long), start));
        assert!(batch.push(&record("INFO", 0, &long), start));
    }

    #[test]
    fn the_same_warning_is_counted_instead_of_written_again() {
        let start = Instant::now();
        let mut batch = Batch::new(start);
        for second in 0..20 {
            batch.push(&record("WARN", second, "broken"), start);
            batch.push(&record("INFO", second, "fine"), start);
        }
        batch.push(&record("WARN", 0, "another"), start);
        let all = lines(&mut batch, start);
        let of = |message: &str| {
            all.iter()
                .filter(|line| line["fields"]["message"] == message)
                .map(|line| line["fields"]["repeated"].as_u64())
                .collect::<Vec<_>>()
        };
        assert_eq!(of("broken"), [None, Some(2), Some(4), Some(8), Some(16)]);
        assert_eq!(of("fine").len(), 20, "only warnings are counted");
        assert_eq!(of("another"), [None]);

        // Still the same series just before the pause, a new one after it.
        let soon = start + REPEAT_PAUSE - Duration::from_millis(1);
        batch.push(&record("WARN", 1, "broken"), soon);
        assert!(lines(&mut batch, soon).is_empty());
        let later = soon + REPEAT_PAUSE;
        batch.push(&record("WARN", 2, "broken"), later);
        let written = lines(&mut batch, later);
        assert_eq!(written.len(), 1);
        assert!(written[0]["fields"].get("repeated").is_none());
    }

    #[test]
    fn the_order_of_the_keys_does_not_matter_and_memory_is_bounded() {
        let start = Instant::now();
        let mut batch = Batch::new(start);
        // The records of a project are written with sorted keys.
        for second in 0..2 {
            let line = format!(
                r#"{{"fields":{{}},"level":"WARN","project_scope":"p","timestamp":"0{second}"}}"#
            ) + "\n";
            batch.push(line.as_bytes(), start);
        }
        let written = lines(&mut batch, start);
        assert_eq!(written[1]["fields"], serde_json::json!({"repeated": 2}));
        for number in 0..REMEMBERED * 3 {
            batch.push(&record("WARN", 0, &number.to_string()), start);
            assert!(batch.warnings.len() <= REMEMBERED);
        }
    }
}
