#[cfg(target_os = "macos")]
use super::{buckets_stand_as, settled_buckets, settled_buckets_in_one_go, shard_buckets_digest};
#[cfg(target_os = "macos")]
use std::{path::Path, time::{Duration, SystemTime, UNIX_EPOCH}};

/// No bytes whatever make the reading panic.
#[test]
fn any_bytes_are_read_or_refused() {
    use std::panic::catch_unwind;
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state };
    let mut good: Vec<u8> = Vec::new();
    let body: Vec<u8> = [super::folder_listing::ASKED, 0, 0, 0, 0, 56, 3, 7, 2].iter().flat_map(|w| w.to_ne_bytes())
        .chain([100_i64, 5, 200, 6, 42].iter().flat_map(|w| w.to_ne_bytes())).chain(*b"0a\0\0").collect();
    good.extend((body.len() as u32 + 4).to_ne_bytes()); good.extend(body);
    let mut read = 0;
    for _ in 0..3_000_000 {
        let mut bytes = [good.clone(), good.clone()].concat();
        for _ in 0..(next() % 4) { let at = (next() as usize) % bytes.len(); bytes[at] = [0, 1, 0x7f, 0x80, 0xff, next() as u8][(next() % 6) as usize]; }
        bytes.truncate((next() as usize % (bytes.len() * 2)).min(bytes.len()));
        let count = (next() % 4) as usize;
        let mut entries = Vec::new();
        let shown = bytes.clone();
        match catch_unwind(move || super::folder_listing::read(&bytes, count, &mut entries).is_some()) {
            Ok(ok) => read += usize::from(ok),
            Err(_) => panic!("{shown:?}"),
        }
    }
    eprintln!("read {read}");
}

#[cfg(target_os = "macos")]
fn store(at: &Path) {
    for bucket in 0..256 {
        let bucket = at.join(format!("{bucket:02x}"));
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(bucket.join("a.jsonl"), "x").unwrap();
    }
    for bucket in 0..256 { rest(&at.join(format!("{bucket:02x}"))); }
}
#[cfg(target_os = "macos")]
const OLD: SystemTime = UNIX_EPOCH;
#[cfg(target_os = "macos")]
fn rest(folder: &Path) {
    std::fs::File::open(folder).unwrap().set_modified(OLD + Duration::new(1_000_000_000, 5)).unwrap();
}
#[cfg(target_os = "macos")]
fn digest(at: &Path) -> String { shard_buckets_digest(&settled_buckets(at).unwrap()) }

/// Each change is seen at once, though the time of the folder is put back.
#[cfg(target_os = "macos")]
#[test]
fn every_change_in_a_bucket_is_seen_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path().join("events");
    store(&at);
    let mut answered = 0;
    let mut missed = Vec::new();
    let mut before = digest(&at);
    for round in 0..1500 {
        let bucket = at.join(format!("{:02x}", (round * 37) % 256));
        let what = round % 6;
        match what {
            0 => std::fs::write(bucket.join(format!("n{round}.jsonl")), "x").unwrap(),
            1 => { let _ = std::fs::remove_file(bucket.join("a.jsonl")); std::fs::write(bucket.join("a.jsonl"), "x").unwrap() }
            2 => { std::fs::write(at.with_file_name("t"), "y").unwrap(); std::fs::rename(at.with_file_name("t"), bucket.join("a.jsonl")).unwrap() }
            3 => { // another folder with the same names in its place
                let other = at.with_file_name("other"); std::fs::create_dir(&other).unwrap(); std::fs::write(other.join("a.jsonl"), "x").unwrap();
                rest(&other); std::fs::rename(&bucket, at.with_file_name(format!("gone{round}"))).unwrap(); std::fs::rename(&other, &bucket).unwrap() }
            4 => { std::fs::rename(&bucket, at.with_file_name("away")).unwrap(); assert!(!buckets_stand_as(&before, &at)); std::fs::rename(at.with_file_name("away"), &bucket).unwrap(); }
            _ => { std::process::Command::new("/usr/bin/touch").arg(bucket.join(format!("p{round}.jsonl"))).status().unwrap(); }
        }
        rest(&bucket);
        if let Some(buckets) = settled_buckets_in_one_go(&at) { answered += 1; if shard_buckets_digest(&buckets) == before { missed.push((round, what, "one go")); } }
        if buckets_stand_as(&before, &at) { missed.push((round, what, "stands")); }
        before = digest(&at);
        assert!(settled_buckets_in_one_go(&at).is_some_and(|b| shard_buckets_digest(&b) == before), "one go agrees");
    }
    eprintln!("answered {answered} of 1500, missed {missed:?}");
    assert_eq!(missed, vec![]);
}

/// Without putting the time back, a fresh change is never said to stand.
#[cfg(target_os = "macos")]
#[test]
fn a_fresh_change_never_stands() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path().join("events");
    store(&at);
    let before = digest(&at);
    for round in 0..256 {
        let bucket = at.join(format!("{round:02x}"));
        std::fs::write(bucket.join("b.jsonl"), "x").unwrap();
        assert!(settled_buckets_in_one_go(&at).is_none());
        assert!(!buckets_stand_as(&before, &at));
        std::fs::remove_file(bucket.join("b.jsonl")).unwrap();
        assert!(!buckets_stand_as(&before, &at));
        rest(&bucket);
        assert!(!buckets_stand_as(&before, &at));
    }
}

/// Changes made by many threads are all there once the threads are done.
#[cfg(target_os = "macos")]
#[test]
fn many_writers_at_once_are_seen() {
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path().join("events");
    store(&at);
    let mut wrong = 0;
    for round in 0..150 {
        std::thread::scope(|scope| for t in 0..8 { let at = &at; scope.spawn(move || for b in (t..256).step_by(8) {
            std::fs::write(at.join(format!("{b:02x}/r{round}.jsonl")), "x").unwrap(); }); });
        let listed = super::folder_listing::list(&at).unwrap();
        assert_eq!(listed.len(), 256);
        for e in listed { let m = std::fs::symlink_metadata(at.join(&e.name)).unwrap();
            if (e.modified, e.changed, e.inode, e.device) != (m.modified().unwrap(), (m.ctime(), m.ctime_nsec()), m.ino(), m.dev()) { wrong += 1; } }
    }
    assert_eq!(wrong, 0);
}

/// A store whose names need many answers, with a stranger at the far end.
#[cfg(target_os = "macos")]
#[test]
fn an_answer_in_many_pieces_is_whole() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path().join("events");
    store(&at);
    for n in 0..30_000 { std::fs::write(at.join(format!("{n:064}.jsonl")), "").unwrap(); }
    assert_eq!(super::folder_listing::list(&at).unwrap().len(), 30_256);
    let before = digest(&at);
    assert_eq!(settled_buckets_in_one_go(&at).unwrap().len(), 256);
    assert!(buckets_stand_as(&before, &at));
    for name in ["zz-folder", "0-folder"] {
        std::fs::create_dir(at.join(name)).unwrap(); rest(&at.join(name));
        assert!(settled_buckets_in_one_go(&at).is_none()); assert!(!buckets_stand_as(&before, &at));
        std::fs::remove_dir(at.join(name)).unwrap();
    }
    assert!(std::process::Command::new("mkfifo").arg(at.join("pipe")).status().unwrap().success());
    assert!(settled_buckets_in_one_go(&at).is_none()); assert!(!buckets_stand_as(&before, &at));
}
