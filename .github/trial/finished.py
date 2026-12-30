# Says how many event stores a pass looks at on macOS where most worktrees are
# of finished work. In a build of the tests that is never merged.
def edit(p, pairs):
    s = open(p).read()
    for a, b in pairs:
        assert s.count(a) == 1, (p, a, s.count(a))
        s = s.replace(a, b)
    open(p, 'w').write(s)
edit('crates/gwt/src/project_work_events/incremental.rs', [('''    if looked_at <= MANY_STORES {
''', '''    eprintln!("REAL   {stores} stores, {looked_at} looked at {doubts:?}, wide {wide:?}");
    if looked_at <= MANY_STORES {
''')])
edit('crates/gwt/src/app_runtime/work_scans.rs', [('''&worktrees_listed(project_root))''', '''&if std::env::var_os("AS_BEFORE").is_some() { Default::default() } else { worktrees_listed(project_root) })''')])
p = 'crates/gwt/src/app_runtime/work_scans.rs'
s = open(p).read(); i = s.rindex('}')
s = s[:i] + r'''
    #[test]
    fn trial_of_finished_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let _home = ScopedGwtHome::set(&root.join("dot"));
        let home = root.join("people/person/code/home");
        fs::create_dir_all(&home).unwrap();
        let sh = |line: &str| {
            let out = std::process::Command::new("sh").args(["-ec", line]).current_dir(&root).output().unwrap();
            assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
        };
        sh("mkdir -p seed/.gwt/work && cp -R \"$EVENTS\" seed/.gwt/work/events && cd seed && git init -q -b develop && git add -A && git -c user.name=a -c user.email=a@b.invalid commit -qm one");
        sh("ln -s people/person/code/home home; git clone -q --bare seed home/gwt.git && cd home/gwt.git && git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*' && git fetch -q");
        let add = |place: &str, name: &str| sh(&format!("cd home/gwt.git && git worktree add -q --no-track -b {name} {}/{place}{name} origin/develop", home.display()));
        let number = |name: &str| std::env::var(name).unwrap().parse::<usize>().unwrap();
        for n in 0..number("OPEN") { add("work/", &format!("open-{n:03}")); }
        for n in 0..number("DONE") { add(["", "work/", "", "", ""][n % 5], &format!("done-{n:03}")); }
        add("feature/", "done-f"); add("gwt.git/.claude/worktrees/", "done-n");
        let project = home.clone();
        let state = root.join("state"); fs::create_dir_all(&state).unwrap();
        let mut inputs = WorkScanInputs::default();
        let cpu = || { let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 }; unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) }; t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6 };
        let mut pass = |say: &str| {
            let entries = gwt::worktree_inventory::enumerate_worktrees(&project, None).unwrap();
            let (from, used) = (Instant::now(), cpu());
            let summary = gwt::project_work_events::ingest_project_work_events(&project, &state.join("works.json"),
                &state.join("work-events-intake.json"), Some(&entries), gwt_config::WorkHistoryEngine::Incremental);
            let (took, used) = (from.elapsed(), cpu() - used);
            let open: Vec<_> = entries.iter().map(|entry| entry.path.clone())
                .filter(|path| path.file_name().is_some_and(|name| { let name = name.to_string_lossy(); name.starts_with("open") || name.starts_with("new") })).collect();
            let from = Instant::now();
            let watched = inputs.observe(&project, &open).is_some();
            eprintln!("REAL {say}: {took:.2?}, CPU {used:.0} ms, taken {}, unfinished {}; {} open; watched={watched} observe {:.0?} watching {:?}\n",
                summary.sources_ingested, summary.unfinished, open.len(), from.elapsed(),
                inputs.watching.iter().map(|it| it.path.strip_prefix(&root).unwrap_or(&it.path)).collect::<Vec<_>>());
            thread::sleep(Duration::from_secs(5));
        };
        thread::sleep(Duration::from_secs(5));
        for say in ["first, nothing watched", "second", "third, nothing happened"] { pass(say); }
        add("work/", "new-1"); pass("right after a new worktree"); pass("five seconds later"); pass("nothing happened");
        let event = |worktree: PathBuf, n: u32| {
            let id = format!("{n:064x}");
            let folder = worktree.join(".gwt/work/events").join(&id[..2]);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("{id}.jsonl")), format!("{{\"id\":\"evt-{n}\",\"work_item_id\":\"work-{n}\",\"kind\":\"start\",\"updated_at\":\"2026-12-30T10:00:00Z\",\"title\":\"t\",\"status_category\":\"active\"}}\n")).unwrap();
            thread::sleep(Duration::from_secs(4));
        };
        event(home.join("done-000"), 7); pass("an event in a finished worktree"); pass("nothing happened");
        event(home.join("work/done-001"), 8); pass("an event in a finished one in work");
        event(home.join("gwt.git/.claude/worktrees/done-n"), 9); pass("an event in the one below the repository");
        sh("cd home/gwt.git && git worktree remove --force ../done-002"); add("", "again-1");
        pass("one removed, one new that nobody names"); pass("five seconds later"); pass("nothing happened");
    }
}
'''
open(p, 'w').write(s)
