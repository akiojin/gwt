#[cfg(test)]
mod tests {
/// macOS is asked for all buckets of a store in one go, and says what each of
/// them says on its own (FR-005g).
#[test]
fn the_buckets_of_a_store_are_the_same_however_they_are_asked() {
    use super::super::{buckets_stand_as, settled_buckets, shard_buckets_digest};

    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("events");
    let both = |expected: Option<usize>| {
        let buckets = settled_buckets(&store);
        #[cfg(target_os = "macos")]
        assert!(buckets == super::super::settled_buckets_in_one_go(&store));
        assert_eq!(buckets.as_ref().map(|buckets| buckets.len()), expected);
        let digest = buckets.map(|buckets| shard_buckets_digest(&buckets));
        assert!(digest.is_none_or(|digest| buckets_stand_as(&digest, &store)));
    };
    both(None);
    for bucket in 0..256 {
        std::fs::create_dir_all(store.join(format!("{bucket:02x}"))).unwrap();
    }
    for shard in 0..300 {
        std::fs::write(store.join("0a").join(format!("{shard}.jsonl")), "{}\n").unwrap();
    }
    both(None);
    std::thread::sleep(super::super::SHARD_DIR_MEMO_SETTLE);
    both(Some(256));
    std::fs::write(store.join("出来事 'の' 控え.txt"), "").unwrap();
    both(Some(256));
    let before = shard_buckets_digest(&settled_buckets(&store).unwrap());
    std::fs::remove_dir(store.join("ff")).unwrap();
    both(Some(255));
    assert!(!buckets_stand_as(&before, &store));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("0a", store.join("ff")).unwrap();
        both(None);
        std::fs::remove_file(store.join("ff")).unwrap();
        both(Some(255));
    }
    std::fs::create_dir(store.join("not-a-bucket")).unwrap();
    both(None);
}

}
