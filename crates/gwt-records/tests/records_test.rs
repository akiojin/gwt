//! Acceptance tests for the spec `records-foundation`. A crash is acted
//! out by putting on disk what it would have left there.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use gwt_records::{OpenError, Opened, Repair, Settings, Store};
use tempfile::TempDir;

fn open(directory: &Path) -> Opened {
    try_open(directory).unwrap()
}

fn try_open(directory: &Path) -> Result<Opened, OpenError> {
    Store::open(directory, Settings::default())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The state is the list of everything saved, so losing, repeating or
/// reordering a record shows.
fn state(opened: &Opened) -> Vec<String> {
    let mut state: Vec<String> = opened
        .snapshot
        .as_deref()
        .map(|state| text(state).split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    state.extend(opened.records.iter().map(|record| text(record)));
    state
}

fn save(store: &mut Store, records: &[&str]) {
    store.append(records).unwrap();
}

type Files = BTreeMap<String, Vec<u8>>;

fn files(directory: &Path) -> Files {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn put(files: &Files) -> TempDir {
    let directory = TempDir::new().unwrap();
    for (name, bytes) in files {
        fs::write(directory.path().join(name), bytes).unwrap();
    }
    directory
}

/// The newest file of a kind.
fn newest(files: &Files, kind: &str) -> String {
    let mut names = files.keys().filter(|name| name.starts_with(kind));
    names.next_back().unwrap().clone()
}

/// Opening twice must give the same, and the store must take records again.
fn goes_on(directory: &Path, expected: &[&str]) {
    let mut opened = open(directory);
    assert_eq!(state(&opened), expected);
    save(&mut opened.store, &["next"]);
    drop(opened);
    let again = open(directory);
    assert_eq!(again.repairs, []);
    let expected: Vec<_> = expected.iter().copied().chain(["next"]).collect();
    assert_eq!(state(&again), expected);
}

#[test]
fn saved_records_are_there_after_opening_again() {
    let directory = TempDir::new().unwrap();
    let mut opened = open(&directory.path().join("not/yet/there"));
    assert_eq!(state(&opened), [""; 0]);
    save(&mut opened.store, &["a", "b"]);
    save(&mut opened.store, &[]);
    save(&mut opened.store, &["c"]);
    drop(opened);
    goes_on(&directory.path().join("not/yet/there"), &["a", "b", "c"]);
}

#[test]
fn opening_starts_from_the_snapshot() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a", "b"]);
    store.snapshot(b"a,b").unwrap();
    save(&mut store, &["c"]);
    let opened = open(directory.path());
    assert_eq!(opened.snapshot.as_deref(), Some(&b"a,b"[..]));
    assert_eq!(opened.records, [b"c"]);
    goes_on(directory.path(), &["a", "b", "c"]);
}

#[test]
fn a_log_cut_off_anywhere_keeps_every_whole_record() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["first"]);
    save(&mut store, &["second", "third"]);
    let whole = files(directory.path());
    let log = newest(&whole, "log");
    let bytes = &whole[&log];
    let ends: Vec<_> = (0..bytes.len())
        .filter(|at| bytes[*at] == b'\n')
        .map(|at| at + 1)
        .collect();

    for length in 0..=bytes.len() {
        let mut cut = whole.clone();
        cut.insert(log.clone(), bytes[..length].to_vec());
        let directory = put(&cut);
        let kept = ends.iter().skip(1).filter(|end| **end <= length).count();
        let opened = open(directory.path());
        let clean = length == 0 || ends.contains(&length);
        assert_eq!(opened.repairs.is_empty(), clean, "cut at {length}");
        if let [Repair::CutOffLog { kept_in }] = &opened.repairs[..] {
            let from = ends.iter().rev().find(|end| **end <= length).unwrap_or(&0);
            assert_eq!(fs::read(kept_in).unwrap(), bytes[*from..length]);
        }
        drop(opened);
        goes_on(directory.path(), &["first", "second", "third"][..kept]);
    }
}

#[test]
fn any_changed_byte_is_noticed() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["first"]);
    save(&mut store, &["second"]);
    save(&mut store, &["third"]);
    let whole = files(directory.path());
    let log = newest(&whole, "log");
    let last = whole[&log].len() - "3 2 00000000 third\n".len();

    for at in 0..whole[&log].len() {
        let mut changed = whole.clone();
        changed.get_mut(&log).unwrap()[at] ^= 1;
        let directory = put(&changed);
        match try_open(directory.path()) {
            // Only the last record can be taken for one that was never confirmed.
            Ok(opened) => {
                assert!(at >= last, "byte {at} went unnoticed");
                assert_eq!(state(&opened), ["first", "second"]);
                assert_eq!(opened.repairs.len(), 1);
            }
            Err(OpenError::Damaged { .. } | OpenError::Newer { .. }) => {
                assert!(at < last);
                assert_eq!(files(directory.path()), changed);
            }
            Err(other) => panic!("{other}"),
        }
    }
}

#[test]
fn a_crash_may_leave_a_later_part_of_one_write_without_the_earlier() {
    // A disk may write the pieces of one `append` in any order.
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a"]);
    save(&mut store, &["bbbb", "cccc", "dddd"]);
    let mut left = files(directory.path());
    let log = newest(&left, "log");
    let bytes = left.get_mut(&log).unwrap();
    let hole = bytes.windows(4).position(|four| four == b"cccc").unwrap();
    bytes[hole - 5..hole + 4].fill(0);
    let directory = put(&left);
    goes_on_after_repair(directory.path(), &["a", "bbbb"]);

    // The same for the first write into a new log.
    let directory = TempDir::new().unwrap();
    save(&mut open(directory.path()).store, &["a", "b"]);
    let mut left = files(directory.path());
    let log = newest(&left, "log");
    left.get_mut(&log).unwrap()[..20].fill(0);
    let directory = put(&left);
    goes_on_after_repair(directory.path(), &[]);
}

fn goes_on_after_repair(directory: &Path, expected: &[&str]) {
    assert_eq!(open(directory).repairs.len(), 1);
    goes_on(directory, expected);
}

/// Two snapshots and records after each of them.
fn long_lived() -> (TempDir, Files) {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a", "b"]);
    store.snapshot(b"a,b").unwrap();
    save(&mut store, &["c"]);
    save(&mut store, &["d"]);
    store.snapshot(b"a,b,c,d").unwrap();
    save(&mut store, &["e"]);
    let files = files(directory.path());
    (directory, files)
}

#[test]
fn an_unreadable_snapshot_costs_nothing() {
    let (_directory, whole) = long_lived();
    let snapshot = newest(&whole, "snapshot");
    let bytes = &whole[&snapshot];
    let cut = (0..bytes.len()).map(|length| bytes[..length].to_vec());
    let changed = (0..bytes.len()).map(|at| {
        let mut bytes = bytes.clone();
        bytes[at] ^= 1;
        bytes
    });
    for unreadable in cut.chain(changed) {
        let mut left = whole.clone();
        left.insert(snapshot.clone(), unreadable.clone());
        let directory = put(&left);
        let opened = open(directory.path());
        let [Repair::UsedOlderSnapshot { kept_in }] = &opened.repairs[..] else {
            panic!("{:?}", opened.repairs);
        };
        assert_eq!(fs::read(kept_in).unwrap(), unreadable);
        drop(opened);
        goes_on(directory.path(), &["a", "b", "c", "d", "e"]);

        // The unreadable one does not count as the one to fall back on.
        let mut store = open(directory.path()).store;
        store.snapshot(b"a,b,c,d,e,next").unwrap();
        let mut left = files(directory.path());
        let snapshot = newest(&left, "snapshot");
        left.insert(snapshot, Vec::new());
        let directory = put(&left);
        assert_eq!(
            state(&open(directory.path())),
            ["a", "b", "c", "d", "e", "next"]
        );
    }
}

#[test]
fn an_unreadable_first_snapshot_needs_its_records() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a"]);
    store.snapshot(b"a").unwrap();
    let mut left = files(directory.path());
    let snapshot = newest(&left, "snapshot");
    left.insert(snapshot, b"?".to_vec());
    goes_on_after_repair(put(&left).path(), &["a"]);

    left.retain(|name, _| !name.starts_with("log"));
    let damaged = try_open(put(&left).path());
    assert!(matches!(damaged, Err(OpenError::Damaged { .. })));

    // A state taken over from elsewhere is in no record.
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    store.snapshot(b"old").unwrap();
    save(&mut store, &["a"]);
    goes_on(directory.path(), &["old", "a"]);
    let mut left = files(directory.path());
    let snapshot = newest(&left, "snapshot");
    left.insert(snapshot, b"?".to_vec());
    let damaged = try_open(put(&left).path());
    assert!(matches!(damaged, Err(OpenError::Damaged { .. })));
}

#[test]
fn a_crash_at_any_step_of_a_snapshot_costs_nothing() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a"]);
    store.snapshot(b"a").unwrap();
    save(&mut store, &["b"]);
    store.snapshot(b"a,b").unwrap();
    save(&mut store, &["c"]);
    let before = files(directory.path());
    store.snapshot(b"a,b,c").unwrap();
    let after = files(directory.path());

    // Still writing it: the name is not there yet.
    let snapshot = newest(&after, "snapshot");
    let mut unfinished = before.clone();
    unfinished.insert("unfinished".into(), after[&snapshot][..9].to_vec());
    let left = put(&unfinished);
    goes_on(left.path(), &["a", "b", "c"]);
    assert!(!left.path().join("unfinished").exists());

    // Named, and none or some of the old files removed.
    let mut named = before.clone();
    named.insert(snapshot.clone(), after[&snapshot].clone());
    let old: Vec<_> = before
        .keys()
        .filter(|name| !after.contains_key(*name))
        .collect();
    assert_eq!(old.len(), 2, "{old:?}");
    for removed in 0..1 << old.len() {
        let mut left = named.clone();
        for (index, name) in old.iter().enumerate() {
            if removed & 1 << index != 0 {
                left.remove(*name);
            }
        }
        goes_on(put(&left).path(), &["a", "b", "c"]);
    }
}

#[test]
fn a_missing_file_is_noticed() {
    let (_directory, whole) = long_lived();
    let logs: Vec<_> = whole
        .keys()
        .filter(|name| name.starts_with("log"))
        .collect();
    let snapshot = newest(&whole, "snapshot");
    // Without the newest snapshot all of its records are needed.
    for log in &logs[logs.len() - 2..logs.len() - 1] {
        let mut left = whole.clone();
        left.remove(&snapshot);
        left.remove(*log);
        let damaged = try_open(put(&left).path());
        assert!(matches!(damaged, Err(OpenError::Damaged { .. })));
    }
}

#[test]
fn whole_lines_and_files_in_the_wrong_place_are_noticed() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    for record in ["a", "b", "c"] {
        save(&mut store, &[record]);
    }
    let whole = files(directory.path());
    let log = newest(&whole, "log");
    let lines: Vec<_> = whole[&log].split_inclusive(|byte| *byte == b'\n').collect();
    for order in [&[0, 1, 3][..], &[0, 2, 1, 3], &[0, 1, 2, 2, 3]] {
        let bytes = order.iter().flat_map(|line| lines[*line].to_vec());
        let left = put(&BTreeMap::from([(log.clone(), bytes.collect())]));
        let damaged = try_open(left.path());
        assert!(
            matches!(damaged, Err(OpenError::Damaged { .. })),
            "{order:?}"
        );
    }

    let (_directory, mut left) = long_lived();
    let older = left
        .keys()
        .find(|name| name.starts_with("snapshot"))
        .unwrap();
    let (older, newer) = (older.clone(), newest(&left, "snapshot"));
    left.insert(newer, left[&older].clone());
    goes_on_after_repair(put(&left).path(), &["a", "b", "c", "d", "e"]);
}

#[test]
fn only_what_is_needed_to_fall_back_is_kept() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    let mut all = Vec::new();
    for round in 0..20 {
        let record = format!("r{round}");
        save(&mut store, &[&record]);
        all.push(record);
        store.snapshot(all.join(",").as_bytes()).unwrap();
    }
    save(&mut store, &["last"]);
    let names: Vec<_> = files(directory.path()).into_keys().collect();
    let count = |kind: &str| names.iter().filter(|name| name.starts_with(kind)).count();
    assert_eq!((count("snapshot"), count("log")), (2, 2), "{names:?}");
    assert_eq!(open(directory.path()).records.len(), 1);
}

#[test]
fn a_snapshot_is_due_once_the_log_outgrows_it() {
    let directory = TempDir::new().unwrap();
    let settings = Settings {
        log_before_snapshot: 1000,
    };
    let mut store = Store::open(directory.path(), settings.clone())
        .unwrap()
        .store;
    assert!(!store.snapshot_is_due());
    let record = "x".repeat(400);
    let until_due = |store: &mut Store| {
        let mut appended = 0;
        while !store.snapshot_is_due() {
            store.append(&[&record]).unwrap();
            appended += 1;
        }
        appended
    };
    assert_eq!(until_due(&mut store), 3);
    // Known after opening again too.
    drop(store);
    let mut store = Store::open(directory.path(), settings.clone())
        .unwrap()
        .store;
    assert!(store.snapshot_is_due());
    store.snapshot("y".repeat(4000).as_bytes()).unwrap();
    drop(store);
    let mut store = Store::open(directory.path(), settings).unwrap().store;
    assert_eq!(until_due(&mut store), 10);
}

#[test]
fn records_of_a_newer_version_are_left_alone() {
    for kind in ["log", "snapshot"] {
        let (_directory, mut left) = long_lived();
        let name = newest(&left, kind);
        let newer = text(&left[&name]).replacen("gwt-records 1", "gwt-records 2", 1);
        left.insert(name, newer.into_bytes());
        let directory = put(&left);
        let refused = try_open(directory.path());
        assert!(matches!(refused, Err(OpenError::Newer { .. })), "{kind}");
        assert_eq!(files(directory.path()), left);
    }
}

#[test]
fn a_line_break_is_refused_and_nothing_is_saved() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    assert!(store.append(&["a", "b\nc"]).is_err());
    assert!(store.snapshot(b"a\nb").is_err());
    save(&mut store, &["d"]);
    goes_on(directory.path(), &["d"]);
}

#[cfg(target_os = "linux")]
#[test]
fn after_a_failed_write_nothing_more_is_taken() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a"]);
    store.snapshot(b"a").unwrap();
    // Every write to this device fails as on a full disk.
    let log = directory.path().join(format!("log-{:020}", 2));
    std::os::unix::fs::symlink("/dev/full", &log).unwrap();
    assert!(store.append(&["b"]).is_err());
    fs::remove_file(&log).unwrap();
    assert!(store.append(&["c"]).is_err());
    assert!(store.snapshot(b"a,b,c").is_err());
    drop(store);
    goes_on(directory.path(), &["a"]);
}

#[cfg(unix)]
#[test]
fn a_snapshot_that_cannot_be_named_stops_the_store() {
    let directory = TempDir::new().unwrap();
    let mut store = open(directory.path()).store;
    save(&mut store, &["a"]);
    let snapshot = directory.path().join(format!("snapshot-{:020}", 1));
    fs::create_dir_all(snapshot.join("in the way")).unwrap();
    assert!(store.snapshot(b"a").is_err());
    assert!(store.append(&["b"]).is_err());
    fs::remove_dir_all(&snapshot).unwrap();
    drop(store);
    goes_on(directory.path(), &["a"]);
}
