# Counts what gwt's own reader of the notices costs and how often macOS drops
# some, in a build of the tests that is never merged.
p = 'crates/gwt/src/app_runtime/work_scans.rs'
s = open(p).read()

def put(a, b):
    global s
    assert s.count(a) == 1, a
    s = s.replace(a, b)

put('''/// Takes each notice from the system at once''', '''#[cfg(test)]
static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Takes each notice from the system at once''')
# What is inside the call of the system is timed, and what the reader does.
put('''                if sieve.keeps(&notice) {
                    aside.handle_event(notice);
                }
''', '''                let from = std::time::Instant::now();
                #[cfg(test)]
                if notice.as_ref().map_or(true, |event| event.need_rescan()) {
                    SEEN[2].fetch_add(1, Ordering::SeqCst);
                }
                let env = |name: &str| std::env::var_os(name).is_some();
                static WAYS: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
                let (sieved, queued) = *WAYS.get_or_init(|| (env("SIEVE"), env("QUEUE")));
                if !sieved || sieve.keeps(&notice) {
                    #[cfg(test)]
                    SEEN[3].fetch_add(1, Ordering::SeqCst);
                    if queued { aside.handle_event(notice); } else { direct.read(notice); }
                }
                #[cfg(test)]
                {
                    SEEN[0].fetch_add(1, Ordering::SeqCst);
                    SEEN[1].fetch_add(from.elapsed().as_nanos() as u64, Ordering::SeqCst);
                }
''')
put('''            notify::recommended_watcher(move |notice| {''', '''            notify::recommended_watcher(move |notice: notify::Result<notify::Event>| {''')
put('''        let reader = self.reader();
        let mut sieve''', '''        let reader = self.reader();
        let direct = self.reader();
        let mut sieve''')
i = s.rindex('}')
s = s[:i] + '''
    #[test]
    fn trial_of_the_real_reader() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let repo = repository(temp.path());
        let folder = temp.path().join("a-home/of-worktrees/work");
        let worktrees: Vec<PathBuf> = (0..668).map(|n| {
            let worktree = folder.join(format!("20261230-{n:04}"));
            let git_dir = repo.join(format!(".git/worktrees/{n:04}"));
            fs::create_dir_all(worktree.join(".gwt/work/events/0a")).unwrap();
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\\n").unwrap();
            fs::write(git_dir.join("commondir"), "../..\\n").unwrap();
            fs::write(worktree.join(".git"), format!("gitdir: {}\\n", git_dir.display())).unwrap();
            worktree
        }).collect();
        let mut inputs = WorkScanInputs::default();
        assert!(inputs.observe_roots(&repo, &worktrees).is_some());
        thread::sleep(Duration::from_secs(5));
        let write = "import os,sys\\nfor b in range(256):\\n d=sys.argv[1]+'/.gwt/work/events/%02x'%b\\n os.makedirs(d)\\n for f in range(100):\\n  h=os.open(d+'/%062d.jsonl'%f,os.O_CREAT|os.O_WRONLY); os.write(h,b'{}'); os.close(h)";
        for at_once in [1, 3, 6] {
            SEEN.iter().for_each(|seen| seen.store(0, Ordering::SeqCst));
            let from = Instant::now();
            let writers: Vec<_> = (0..at_once).map(|n| {
                std::process::Command::new("python3").args(["-c", write])
                    .arg(folder.join(format!("new-{at_once}-{n}"))).spawn().unwrap()
            }).collect();
            for mut writer in writers { assert!(writer.wait().unwrap().success()); }
            let written = from.elapsed();
            let mut last = u64::MAX;
            while last != SEEN[0].load(Ordering::SeqCst) {
                last = SEEN[0].load(Ordering::SeqCst);
                thread::sleep(Duration::from_secs(4));
            }
            let seen = |n: usize| SEEN[n].load(Ordering::SeqCst);
            eprintln!("REAL sieve={} queue={} {at_once} at once in {written:.1?}: {} events, {} kept, {} DROPS, taken in {:.1} us/event",
                std::env::var_os("SIEVE").is_some(), std::env::var_os("QUEUE").is_some(), seen(0), seen(3), seen(2), seen(1) as f64 / 1e3 / seen(0).max(1) as f64);
        }
    }
}
'''
open(p, 'w').write(s)
