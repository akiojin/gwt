//! How slow may the reader of notify's events be before the system drops some?
//! One process for each reader, so that none slows another.
use notify::Watcher;
use std::{
    path::Path,
    process::Command,
    sync::{atomic::{AtomicU64, Ordering::Relaxed}, mpsc, Arc},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Seen { events: AtomicU64, drops: AtomicU64, inside: AtomicU64 }

fn spin(micros: u64) {
    let from = Instant::now();
    while from.elapsed() < Duration::from_micros(micros) { std::hint::spin_loop(); }
}

fn cpu() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    s(u.ru_utime) + s(u.ru_stime)
}

fn write_worktree(at: &Path) {
    for bucket in 0..256 {
        let folder = at.join(format!("{bucket:02x}"));
        std::fs::create_dir_all(&folder).unwrap();
        for n in 0..100 { std::fs::write(folder.join(format!("{n:062}.jsonl")), "{}\n").unwrap(); }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args[1].as_str() {
        "write" => return write_worktree(Path::new(&args[2])),
        "burn" => loop { std::hint::spin_loop() },
        _ => {}
    }
    let root = std::fs::canonicalize(&args[2]).unwrap();
    let (way, micros, busy, worktrees): (&str, u64, usize, usize) =
        (&args[3], args[4].parse().unwrap(), args[5].parse().unwrap(), args[6].parse().unwrap());
    let seen = Arc::new(Seen::default());
    let handle = { let seen = seen.clone(); move |event: notify::Result<notify::Event>| {
        if event.as_ref().map_or(true, |event| event.need_rescan()) { seen.drops.fetch_add(1, Relaxed); }
        seen.events.fetch_add(1, Relaxed);
        spin(micros);
    }};
    let (send, receive) = mpsc::channel();
    let handoff = way == "handoff";
    if handoff { let handle = handle.clone(); std::thread::spawn(move || for event in receive { handle(event) }); }
    let inner = seen.clone();
    let mut watcher = notify::recommended_watcher(move |event| {
        let from = Instant::now();
        if handoff { let _ = send.send(event); } else { handle(event); }
        inner.inside.fetch_add(from.elapsed().as_nanos() as u64, Relaxed);
    }).unwrap();
    watcher.watch(&root, notify::RecursiveMode::Recursive).unwrap();
    let me = std::env::current_exe().unwrap();
    let mut burners: Vec<_> = (0..busy).map(|_| Command::new(&me).arg("burn").spawn().unwrap()).collect();
    std::thread::sleep(Duration::from_secs(2));
    let (before, from) = (cpu(), Instant::now());
    let writers: Vec<_> = (0..worktrees)
        .map(|n| Command::new(&me).arg("write").arg(root.join(format!("{way}-{micros}-{busy}-{n}"))).spawn().unwrap()).collect();
    for mut writer in writers { writer.wait().unwrap(); }
    let written = from.elapsed().as_secs_f64();
    for burner in &mut burners { let _ = burner.kill(); let _ = burner.wait(); }
    // Until nothing more comes.
    let mut last = u64::MAX;
    while last != seen.events.load(Relaxed) { last = seen.events.load(Relaxed); std::thread::sleep(Duration::from_secs(4)); }
    let events = seen.events.load(Relaxed);
    println!("{way:8} {micros:3} us, {busy} busy, {worktrees} at once in {written:5.1} s: {events:7} events, {:4} DROPS, reader {:5.1} us/event, process {:5.1} us/event",
        seen.drops.load(Relaxed), seen.inside.load(Relaxed) as f64 / 1e3 / events as f64, (cpu() - before) * 1e6 / events as f64);
}
