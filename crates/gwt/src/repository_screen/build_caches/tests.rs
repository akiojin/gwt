use super::super::tests::{git, write, Fixture};
use super::super::BranchAgent;
use super::*;
use crate::worktree::saved_work::set_clearing;

const APP: usize = 64 * 1024;

/// A worktree that Cargo built in, as `cargo build` leaves it.
fn built(fixture: &Fixture, branch: &str) -> (PathBuf, String) {
    let worktree = fixture.worktree(branch);
    write(worktree.join("target/CACHEDIR.TAG"), "Signature: …");
    write(worktree.join("target/debug/app"), vec![7; APP]);
    let listed = fixture.listed(&worktree);
    (worktree, listed)
}

fn fixture() -> Fixture {
    let fixture = Fixture::new();
    write(fixture.repo.join(".git/info/exclude"), "/target/\n");
    fixture
}

fn kept(caches: &BuildCaches, listed: &str) -> Option<String> {
    caches
        .caches
        .iter()
        .find(|cache| cache.worktree == listed)
        .unwrap_or_else(|| panic!("{listed} is listed"))
        .kept
        .clone()
}

/// AC-062, AC-063: the cache goes, and the work beside it does not.
#[test]
fn a_picked_build_cache_goes_and_unfinished_work_stays() {
    let fixture = fixture();
    let (worktree, listed) = built(&fixture, "work/issue-41");
    let (other, other_listed) = built(&fixture, "work/issue-42");
    fixture.worktree("work/issue-43");
    write(worktree.join("notes.txt"), "not committed\n");
    write(worktree.join("README.md"), "changed\n");

    let caches = list(&fixture.repo, &[]).expect("listed");
    assert_eq!(caches.caches.len(), 2, "only what has a cache: {caches:?}");
    assert_eq!(kept(&caches, &listed), None);
    assert!(caches.free_bytes.is_some_and(|free| free > 0));
    let frees = check(&fixture.repo, &listed, &[], true)
        .expect("can go")
        .expect("measured");
    assert!(frees >= APP as u64, "{frees}");
    assert_eq!(check(&fixture.repo, &listed, &[], false), Ok(None));

    let refused = clear(&fixture.repo, &listed, &[]).unwrap_err();
    assert!(refused.contains("switched off"), "{refused}");
    assert!(worktree.join("target/debug/app").exists());

    set_clearing(Some(true), None).expect("allowed");
    let cleared = clear(&fixture.repo, &listed, &[]).expect("cleared");
    assert_eq!((cleared.kept, cleared.bytes), (None, frees));
    assert!(!worktree.join("target").exists());
    assert_eq!(
        std::fs::read_to_string(worktree.join("notes.txt")).unwrap(),
        "not committed\n"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("README.md")).unwrap(),
        "changed\n"
    );
    assert!(other.join("target/debug/app").exists());
    assert_eq!(
        clear(&fixture.repo, &listed, &[]).expect("answered").kept,
        Some("Its build cache is no longer there".to_string())
    );
    assert_eq!(
        kept(&list(&fixture.repo, &[]).unwrap(), &other_listed),
        None
    );
}

/// AC-063: a cache somebody uses, and what is not surely a cache, stays, also
/// when it is asked for directly.
#[test]
fn a_build_cache_in_use_or_in_doubt_stays() {
    let fixture = fixture();
    set_clearing(Some(true), None).expect("allowed");
    let (busy, busy_listed) = built(&fixture, "work/issue-51");
    let (unmarked, unmarked_listed) = built(&fixture, "work/issue-52");
    std::fs::remove_file(unmarked.join("target/CACHEDIR.TAG")).unwrap();
    let (tracked, tracked_listed) = built(&fixture, "work/issue-53");
    git(&tracked, &["add", "-f", "target/debug/app"]);
    let (building, building_listed) = built(&fixture, "work/issue-54");
    write(building.join("target/debug/.cargo-lock"), "");
    let (starting, starting_listed) = built(&fixture, "work/issue-55");
    let (verified, verified_listed) = built(&fixture, "work/issue-56");
    write(fixture.repo.join("target/CACHEDIR.TAG"), "");
    let main = fixture.listed(&fixture.repo);
    let running = [RunningAgent {
        branch: "work/issue-51".to_string(),
        worktree: busy.clone(),
        agent: BranchAgent {
            window_id: "tab-1::agent-1".to_string(),
            name: "Hana".to_string(),
        },
    }];
    let stays = |listed: &str| {
        let cleared = clear(&fixture.repo, listed, &running).expect("answered");
        assert_eq!(cleared.bytes, 0);
        cleared.kept.expect("a reason")
    };

    let caches = list(&fixture.repo, &running).expect("listed");
    assert_eq!(
        kept(&caches, &busy_listed).as_deref(),
        Some("In use by Hana")
    );
    assert_eq!(stays(&busy_listed), "In use by Hana");
    assert_eq!(stays(&main), "The repository's main folder");
    assert!(stays(&unmarked_listed).contains("no mark of Cargo"));
    assert!(stays(&tracked_listed).contains("Git tracks files"));

    let lock = std::fs::File::open(building.join("target/debug/.cargo-lock")).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    assert_eq!(stays(&building_listed), "A build is running in it");
    drop(lock);

    let launch = crate::launch_runtime::hold_launch_worktree(&canonical(&starting)).unwrap();
    assert_eq!(stays(&starting_listed), "An agent is being started in it");
    drop(launch);

    let cache = canonical(&verified).join("target");
    let verification = worktree_gc::try_lock_gc_build_artifacts(&cache).unwrap();
    assert!(matches!(verification, GcArtifactAccess::Available(_)));
    assert_eq!(stays(&verified_listed), "A verification uses it right now");
    drop(verification);

    for worktree in [&busy, &unmarked, &tracked, &building, &starting, &verified] {
        assert!(worktree.join("target/debug/app").exists());
    }
    assert!(clear(&fixture.repo, &building_listed, &running)
        .expect("cleared")
        .kept
        .is_none());

    let outside = fixture.tmp.path().display().to_string();
    assert!(check(&fixture.repo, &outside, &[], true).is_err());
}

/// FR-107: a process that works in the folder keeps its cache.
#[cfg(unix)]
#[test]
fn a_build_cache_under_a_running_process_stays() {
    let fixture = fixture();
    let (worktree, listed) = built(&fixture, "work/issue-61");
    let mut shell = std::process::Command::new("sleep")
        .arg("600")
        .current_dir(&worktree)
        .spawn()
        .expect("a process");
    let caches = list(&fixture.repo, &[]);
    let checked = check(&fixture.repo, &listed, &[], true);
    shell.kill().expect("stopped");
    shell.wait().expect("stopped");
    let reason = kept(&caches.expect("listed"), &listed).expect("stays");
    assert!(reason.starts_with("active process: "), "{reason}");
    assert!(checked.unwrap_err().starts_with("active process: "));
    assert!(check(&fixture.repo, &listed, &[], false).is_ok());
}

/// FR-108: a file with two names counts once, and one that is also elsewhere
/// frees nothing. A link is not followed.
#[cfg(unix)]
#[test]
fn a_size_is_what_deleting_the_folder_frees() {
    let fixture = fixture();
    let (worktree, _) = built(&fixture, "work/issue-71");
    let root = canonical(&worktree);
    let cache = root.join("target");
    let before = size_of(&cache, Pace::Full);
    std::fs::hard_link(cache.join("debug/app"), cache.join("debug/app-1a2b")).unwrap();
    assert_eq!(size_of(&cache, Pace::Full), before, "one file, two names");
    write(fixture.tmp.path().join("elsewhere"), vec![1; APP]);
    std::fs::hard_link(fixture.tmp.path().join("elsewhere"), cache.join("shared")).unwrap();
    std::os::unix::fs::symlink(fixture.tmp.path(), cache.join("link")).unwrap();
    let after = size_of(&cache, Pace::Full).bytes;
    assert!(after < before.bytes + APP as u64, "{after}");

    let folder = size_of_folder(&root);
    assert_eq!(folder.build_cache, after);
    assert!(folder.bytes > folder.build_cache, "{folder:?}");
}
