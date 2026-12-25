//! Measure what a seat host costs against a PTY this process owns (Issue #9064).
//!
//! Usage: `seat_host_cost <gwtd> <empty scratch directory>`
//!
//! It starts only shells in seats of its own, writes only below the scratch
//! directory, and ends every seat it started. It never looks for a running gwt.

#[cfg(not(unix))]
fn main() {
    eprintln!("seat hosts are not used on this system");
}

#[cfg(unix)]
fn main() {
    let mut args = std::env::args().skip(1).map(std::path::PathBuf::from);
    let (Some(gwtd), Some(scratch)) = (args.next(), args.next()) else {
        eprintln!("usage: seat_host_cost <gwtd> <empty scratch directory>");
        std::process::exit(2);
    };
    let mut bench = unix::Bench {
        gwtd,
        scratch,
        seats: 0,
    };
    for hosted in [false, true] {
        println!("== hosted: {hosted}");
        bench.starts(hosted);
        bench.idle(hosted);
        bench.redraw(hosted);
        bench.bulk(hosted);
        bench.echo(hosted);
    }
}

#[cfg(unix)]
mod unix {
    use gwt_terminal::{
        pty::{PtyHandle, PtySpawn, SpawnConfig},
        seat_host::{SeatHostLaunch, SEAT_HOST_ARG},
    };
    use std::{
        io::Read,
        path::PathBuf,
        sync::mpsc::{channel, Receiver},
        thread::sleep,
        time::{Duration, Instant},
    };

    const GUARD: Duration = Duration::from_secs(60);
    const IDLE_SEATS: usize = 10;
    const IDLE_FOR: Duration = Duration::from_secs(20);
    const REDRAW_FOR: Duration = Duration::from_secs(12);

    #[derive(Clone, Copy, Default)]
    struct Usage {
        cpu: Duration,
        wakeups: u64,
        memory: u64,
    }

    #[cfg(target_os = "macos")]
    #[allow(deprecated)]
    fn usage(pid: u32) -> Usage {
        // SAFETY: both calls only fill the buffers passed to them.
        unsafe {
            let mut timebase = std::mem::zeroed::<libc::mach_timebase_info>();
            libc::mach_timebase_info(&mut timebase);
            let mut info = std::mem::zeroed::<libc::rusage_info_v4>();
            let status = libc::proc_pid_rusage(
                pid as i32,
                libc::RUSAGE_INFO_V4,
                std::ptr::addr_of_mut!(info).cast(),
            );
            assert_eq!(status, 0, "usage of process {pid}");
            // The times are Mach ticks, which are not nanoseconds on Apple silicon.
            let ticks = u128::from(info.ri_user_time + info.ri_system_time);
            let nanos = ticks * u128::from(timebase.numer) / u128::from(timebase.denom);
            Usage {
                cpu: Duration::from_nanos(nanos as u64),
                wakeups: info.ri_pkg_idle_wkups + info.ri_interrupt_wkups,
                memory: info.ri_phys_footprint,
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn usage(pid: u32) -> Usage {
        let read = |name: &str| std::fs::read_to_string(format!("/proc/{pid}/{name}")).unwrap();
        let stat = read("stat");
        let ticks: u64 = stat
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .skip(11)
            .take(2)
            .map(|field| field.parse::<u64>().unwrap())
            .sum();
        let mut wakeups = 0;
        for task in std::fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
            let status = std::fs::read_to_string(task.unwrap().path().join("status"));
            for line in status.unwrap_or_default().lines() {
                if line.contains("ctxt_switches") {
                    let count = line.split_whitespace().last().unwrap();
                    wakeups += count.parse::<u64>().unwrap();
                }
            }
        }
        let pss = read("smaps_rollup")
            .lines()
            .find_map(|line| {
                line.strip_prefix("Pss:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or(0u64);
        Usage {
            // SAFETY: sysconf has no preconditions.
            cpu: Duration::from_secs_f64(
                ticks as f64 / unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64,
            ),
            wakeups,
            memory: pss * 1024,
        }
    }

    struct Seat {
        pty: PtyHandle,
        output: Receiver<usize>,
    }

    impl Seat {
        fn host(&self) -> Option<u32> {
            self.pty.seat_record().map(|record| record.host_pid)
        }

        fn read(&self) -> usize {
            self.output.recv_timeout(GUARD).expect("seat output")
        }

        fn end(self) {
            let ended = self.pty.terminate_and_wait_for_tree(GUARD);
            assert!(matches!(ended, Ok(true)), "end a seat: {ended:?}");
        }
    }

    fn percent(cpu: Duration, over: Duration) -> f64 {
        cpu.as_secs_f64() / over.as_secs_f64() * 100.0
    }

    fn megabytes(bytes: u64) -> f64 {
        bytes as f64 / 1_048_576.0
    }

    /// Median and 99th percentile in milliseconds.
    fn spread(mut times: Vec<Duration>) -> (f64, f64) {
        times.sort();
        let at = |index: usize| times[index].as_secs_f64() * 1e3;
        (
            at(times.len() / 2),
            at((times.len() * 99 / 100).min(times.len() - 1)),
        )
    }

    pub struct Bench {
        pub gwtd: PathBuf,
        pub scratch: PathBuf,
        pub seats: usize,
    }

    impl Bench {
        fn seat(&mut self, hosted: bool, script: &str) -> Seat {
            self.seats += 1;
            let dir = self.scratch.join(format!("seat-{}", self.seats));
            let pty = PtyHandle::spawn(PtySpawn {
                config: SpawnConfig {
                    command: "/bin/sh".into(),
                    args: vec!["-c".into(), script.into()],
                    cols: 120,
                    rows: 40,
                    env: Default::default(),
                    remove_env: Vec::new(),
                    cwd: Some(self.scratch.clone()),
                },
                seat_host: hosted.then(|| SeatHostLaunch {
                    program: self.gwtd.clone(),
                    args: vec![SEAT_HOST_ARG.to_string()],
                    dir,
                    seat_id: format!("seat-{}", self.seats),
                    labels: Default::default(),
                    // A crash of this program must not leave a seat behind.
                    orphan_grace: Some(Duration::from_secs(5)),
                }),
            })
            .expect("start a seat");
            assert_eq!(pty.is_hosted(), hosted, "the seat host did not start");
            let mut reader = pty.reader().expect("seat reader");
            let (sender, output) = channel();
            std::thread::spawn(move || {
                let mut buffer = vec![0; 65536];
                while let Ok(read) = reader.read(&mut buffer) {
                    if read == 0 || sender.send(read).is_err() {
                        break;
                    }
                }
            });
            Seat { pty, output }
        }

        pub fn starts(&mut self, hosted: bool) {
            let times = (0..30)
                .map(|_| {
                    let start = Instant::now();
                    let seat = self.seat(hosted, "echo x; exec sleep 100");
                    seat.read();
                    let time = start.elapsed();
                    seat.end();
                    time
                })
                .collect();
            let (median, high) = spread(times);
            println!("start to first output: median {median:.1} ms, max {high:.1} ms");
        }

        pub fn idle(&mut self, hosted: bool) {
            let seats: Vec<_> = (0..IDLE_SEATS)
                .map(|_| self.seat(hosted, "exec sleep 1000"))
                .collect();
            sleep(Duration::from_secs(3));
            let owner = usage(std::process::id());
            let hosts: Vec<_> = seats
                .iter()
                .filter_map(Seat::host)
                .map(|pid| (pid, usage(pid)))
                .collect();
            sleep(IDLE_FOR);
            let owner_cpu = usage(std::process::id()).cpu - owner.cpu;
            let mut total = Usage::default();
            for (pid, before) in &hosts {
                let after = usage(*pid);
                total.cpu += after.cpu - before.cpu;
                total.wakeups += after.wakeups - before.wakeups;
                total.memory += after.memory;
            }
            println!(
                "idle, {IDLE_SEATS} seats: owner CPU {:.3} %",
                percent(owner_cpu, IDLE_FOR)
            );
            if hosted {
                let count = hosts.len();
                println!(
                    "idle, {count} hosts together: CPU {:.3} %; per host: {:.2} wakeups/s, {:.1} MB",
                    percent(total.cpu, IDLE_FOR),
                    total.wakeups as f64 / IDLE_FOR.as_secs_f64() / count as f64,
                    megabytes(total.memory) / count as f64
                );
            }
            seats.into_iter().for_each(Seat::end);
        }

        /// An agent that redraws thirty colored lines ten times a second.
        pub fn redraw(&mut self, hosted: bool) {
            let seat = self.seat(
                hosted,
                "i=0; while [ $i -lt 300 ]; do printf '\\033[H'; j=0; \
                 while [ $j -lt 30 ]; do printf '\\033[3%dm line %d %d the quick brown fox \
                 jumps over the lazy dog\\033[0m\\r\\n' $((j%7)) $i $j; j=$((j+1)); done; \
                 i=$((i+1)); sleep 0.1; done",
            );
            sleep(Duration::from_secs(1));
            let owner = usage(std::process::id());
            let host = seat.host().map(|pid| (pid, usage(pid)));
            sleep(REDRAW_FOR);
            println!(
                "redraw 10 times/s: owner CPU {:.2} %",
                percent(usage(std::process::id()).cpu - owner.cpu, REDRAW_FOR)
            );
            if let Some((pid, before)) = host {
                println!(
                    "redraw 10 times/s: host CPU {:.2} %",
                    percent(usage(pid).cpu - before.cpu, REDRAW_FOR)
                );
            }
            seat.end();
        }

        pub fn bulk(&mut self, hosted: bool) {
            const LINES: usize = 850_000;
            const LINE: &str = "0123456789012345678901234567890123456789";
            // The PTY turns each newline into two bytes.
            let expected = LINES * (LINE.len() + 2);
            let start = Instant::now();
            let seat = self.seat(
                hosted,
                &format!("yes {LINE} | head -n {LINES}; exec sleep 100"),
            );
            let mut received = 0;
            while received < expected {
                received += seat.read();
            }
            let time = start.elapsed().as_secs_f64();
            let sent = expected as f64 / 1e6;
            println!(
                "bulk output: {sent:.1} MB in {time:.2} s, {:.1} MB/s",
                sent / time
            );
            if let Some(pid) = seat.host() {
                println!(
                    "bulk output: host memory afterwards {:.1} MB",
                    megabytes(usage(pid).memory)
                );
            }
            seat.end();
        }

        pub fn echo(&mut self, hosted: bool) {
            let seat = self.seat(hosted, "stty raw -echo; printf R; exec cat");
            seat.read();
            sleep(Duration::from_millis(200));
            let times = (0..500)
                .map(|_| {
                    let start = Instant::now();
                    seat.pty.write_input(b"k").expect("write input");
                    seat.read();
                    let time = start.elapsed();
                    sleep(Duration::from_millis(2));
                    time
                })
                .collect();
            let (median, high) = spread(times);
            println!("one key back: median {median:.2} ms, 99 % {high:.2} ms");
            seat.end();
        }
    }
}
