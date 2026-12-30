# Says which event stores a pass still looks at on macOS, and why. In a build of
# the tests that is never merged.
import re
def edit(p, pairs):
    s = open(p).read()
    for a, b in pairs:
        assert s.count(a) == 1, (p, a, s.count(a))
        s = s.replace(a, b)
    open(p, 'w').write(s)

edit('crates/gwt/src/project_work_events/store_watch.rs', [
('''        if moved.is_empty() {
            return;
        }
''', '''        if moved.is_empty() {
            return;
        }
        if moved.len() > 1 {
            eprintln!("REAL moved {} by {:?} rescan={} {:?}", moved.len(), event.kind, event.need_rescan(), event.paths);
        }
'''),
('''        let looked_at = state.looked_at.get(name)?;
''', '''        let Some(looked_at) = state.looked_at.get(name) else {
            NEVER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return None;
        };
'''),
('''        stood_still.then(|| looked_at.revision.clone())
''', '''        if !stood_still { MOVED.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }
        stood_still.then(|| looked_at.revision.clone())
'''),
('''        // Watched before it was read, and still as it was read.
''', '''        if !state.stood_still_since(&worktree, position) {
            UNKEPT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        // Watched before it was read, and still as it was read.
'''),
('''impl StoreWatch {
''', '''pub static NEVER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static MOVED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static UNKEPT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl StoreWatch {
'''),
])
edit('crates/gwt/src/project_work_events/incremental.rs', [
('''        limit.looked_at += 1;
        round.insert(name.clone(), false);
''', '''        limit.looked_at += 1;
        round.insert(name.clone(), false);
        let from_here = Instant::now();
        struct Took(Instant, String);
        impl Drop for Took {
            fn drop(&mut self) {
                let took = self.0.elapsed().as_millis();
                if took >= 50 { eprintln!("REAL   {took} ms for {}", self.1); }
            }
        }
        let _took = Took(from_here, entry.path.file_name().unwrap_or_default().to_string_lossy().into_owned());
'''),
('''    for name in vanished {
        history.remove_source(&name);
        let sidecar = shard_snapshot_path(&scans_dir, &name);
''', '''    {
        use super::store_watch::{MOVED, NEVER, UNKEPT};
        let take = |n: &std::sync::atomic::AtomicUsize| n.swap(0, std::sync::atomic::Ordering::SeqCst);
        eprintln!("REAL pass: {} stores, {} looked at, watch={} position={position:?} never={} moved={} not kept={}",
            entries.len(), limit.looked_at, watch.is_some(), take(&NEVER), take(&MOVED), take(&UNKEPT));
    }
    for name in vanished {
        history.remove_source(&name);
        let sidecar = shard_snapshot_path(&scans_dir, &name);
'''),
])
p = 'crates/gwt/src/app_runtime/work_scans.rs'
s = open(p).read(); i = s.rindex('}')
s = s[:i] + '''
    #[test]
    fn trial_of_what_a_pass_looks_at() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let _home = ScopedGwtHome::set(&root.join("dot"));
        let home = root.join("home");
        let sh = |line: &str| {
            let out = std::process::Command::new("sh").args(["-ec", line]).current_dir(&root).output().unwrap();
            assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
        };
        sh("mkdir -p home/work seed/.gwt/work && cp -R \\"$EVENTS\\" seed/.gwt/work/events && cd seed && git init -q -b develop && git add -A && git -c user.name=a -c user.email=a@b.invalid commit -qm one");
        sh("git clone -q --bare seed home/gwt.git && cd home/gwt.git && git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*' && git fetch -q && git worktree add -q ../develop develop");
        let add = |name: &str| sh(&format!("cd home/gwt.git && git worktree add -q --no-track -b work/{name} ../work/{name} origin/develop"));
        for n in 0..16 { add(&format!("old-{n:02}")); }
        let project = if std::env::var_os("AT_DEVELOP").is_some() { home.join("develop") } else { home.clone() };
        let state = root.join("state"); fs::create_dir_all(&state).unwrap();
        let mut inputs = WorkScanInputs::default();
        let started = Instant::now();
        let pass = |say: &str| {
            let entries = gwt::worktree_inventory::enumerate_worktrees(&project, None).unwrap();
            let from = Instant::now();
            let summary = gwt::project_work_events::ingest_project_work_events(&project, &state.join("works.json"),
                &state.join("work-events-intake.json"), Some(&entries), gwt_config::WorkHistoryEngine::Incremental);
            eprintln!("REAL {say} at {:.0?}: {:.2?}, skipped {}, taken {}, unfinished {}\\n", started.elapsed(), from.elapsed(), summary.sources_skipped, summary.sources_ingested, summary.unfinished);
            let paths: Vec<_> = entries.iter().map(|entry| entry.path.clone()).collect();
            paths
        };
        let rest = |secs| thread::sleep(Duration::from_secs(secs));
        rest(5);
        let paths = pass("before the watch");
        assert!(inputs.observe(&project, &paths).is_some(), "watched");
        rest(3);
        pass("first with the watch"); rest(3);
        pass("nothing happened"); rest(3);
        add("new-1");
        let paths = pass("right after a new worktree");
        eprintln!("REAL observe {:?}", inputs.observe(&project, &paths)); rest(3);
        pass("three seconds later"); rest(3);
        pass("nothing happened"); rest(3);
        let event = |worktree: &str, n: u32| {
            let id = format!("{n:064x}");
            let folder = home.join("work").join(worktree).join(".gwt/work/events").join(&id[..2]);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("{id}.jsonl")), format!("{{\\"id\\":\\"evt-{n}\\",\\"work_item_id\\":\\"work-{n}\\",\\"kind\\":\\"start\\",\\"updated_at\\":\\"2026-12-30T10:00:00Z\\",\\"title\\":\\"t\\",\\"status_category\\":\\"active\\"}}\\n")).unwrap();
        };
        event("new-1", 7); rest(3);
        pass("one event in the new worktree"); rest(3);
        pass("nothing happened"); rest(3);
        event("old-03", 8); rest(3);
        pass("one event in an old worktree"); rest(3);
        add("new-2"); add("new-3");
        let paths = pass("right after two new worktrees");
        eprintln!("REAL observe {:?}", inputs.observe(&project, &paths)); rest(3);
        pass("three seconds later"); rest(3);
        pass("nothing happened");
    }
}
'''
open(p, 'w').write(s)
