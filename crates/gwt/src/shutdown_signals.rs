//! Signals that end gwt the way Quit does.
//!
//! Without a handler a signal ends the process at once: nothing is cleaned up,
//! and the log does not say why gwt is gone. `SIGHUP` arrives at logout and
//! when the terminal that started gwt closes. That terminal takes stderr with
//! it, so the reason goes to the log only.

use tokio::runtime::Handle;

fn stop(signal: &'static str, quit: &impl Fn()) {
    tracing::info!(target: "gwt::shutdown", signal, "stop signal received");
    quit();
}

/// Calls `quit` when a signal asks gwt to end.
#[cfg(unix)]
pub(crate) fn watch(runtime: &Handle, quit: impl Fn() + Clone + Send + 'static) {
    use tokio::signal::unix::{signal, SignalKind};

    let _runtime = runtime.enter();
    let mut signals = vec![
        ("SIGINT", SignalKind::interrupt()),
        ("SIGTERM", SignalKind::terminate()),
    ];
    // `nohup gwt` asks to outlive its terminal; a handler would undo that.
    if !hangup_is_ignored() {
        signals.push(("SIGHUP", SignalKind::hangup()));
    }
    for (name, kind) in signals {
        let quit = quit.clone();
        match signal(kind) {
            Ok(mut received) => drop(runtime.spawn(async move {
                if received.recv().await.is_some() {
                    stop(name, &quit);
                }
            })),
            Err(error) => tracing::warn!(
                target: "gwt::shutdown",
                signal = name,
                %error,
                "stop signal is not watched"
            ),
        }
    }
}

#[cfg(unix)]
fn hangup_is_ignored() -> bool {
    // SAFETY: a zeroed `sigaction` is a valid out value, and a null new action
    // only reads the current one.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
    }
}

/// Calls `quit` when a signal asks gwt to end.
#[cfg(not(unix))]
pub(crate) fn watch(runtime: &Handle, quit: impl Fn() + Clone + Send + 'static) {
    drop(runtime.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            stop("Ctrl-C", &quit);
        }
    }));
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    // The handlers stay for the whole test process, so the signals below reach
    // the watcher and never end the run.
    #[test]
    fn logout_and_kill_quit_like_the_menu_does() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let (sender, quits) = std::sync::mpsc::channel();
        super::watch(runtime.handle(), move || {
            sender.send(()).expect("the test still listens");
        });
        for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT] {
            // SAFETY: a signal to this process, which handles it by now.
            assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
            // test-hygiene: allow-wall-clock-deadline the operating system delivers the signal; a lost one has to fail, not hang
            let quit = quits.recv_timeout(Duration::from_secs(30));
            assert!(quit.is_ok(), "signal {signal} must quit gwt");
        }
    }
}
