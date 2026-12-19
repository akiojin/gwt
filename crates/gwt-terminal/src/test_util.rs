//! Shared test utilities for gwt-terminal.

use std::{
    io::Read,
    sync::{mpsc, Mutex, MutexGuard, OnceLock},
};

static PTY_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn lock_pty_test() -> MutexGuard<'static, ()> {
    PTY_TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone)]
pub struct TestCommand {
    pub command: String,
    pub args: Vec<String>,
}

#[cfg(windows)]
fn cmd_command(script: impl Into<String>) -> TestCommand {
    TestCommand {
        command: std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .unwrap_or_else(|_| "cmd.exe".to_string()),
        args: vec![
            "/d".to_string(),
            "/s".to_string(),
            "/c".to_string(),
            script.into(),
        ],
    }
}

pub fn echo_command(msg: &str) -> TestCommand {
    #[cfg(windows)]
    {
        cmd_command(format!("echo {msg}"))
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/bin/echo".to_string(),
            args: vec![msg.to_string()],
        }
    }
}

pub fn sleep_command(secs: &str) -> TestCommand {
    #[cfg(windows)]
    {
        TestCommand {
            command: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                format!("Start-Sleep -Seconds {secs}"),
            ],
        }
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/bin/sleep".to_string(),
            args: vec![secs.to_string()],
        }
    }
}

pub fn stdin_echo_command() -> TestCommand {
    #[cfg(windows)]
    {
        TestCommand {
            command: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "$line = [Console]::In.ReadLine(); Write-Output $line".to_string(),
            ],
        }
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "IFS= read -r line; printf '%s\n' \"$line\"".to_string(),
            ],
        }
    }
}

pub fn env_command() -> TestCommand {
    #[cfg(windows)]
    {
        cmd_command("set")
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/usr/bin/env".to_string(),
            args: Vec::new(),
        }
    }
}

pub fn pwd_command() -> TestCommand {
    #[cfg(windows)]
    {
        cmd_command("cd")
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/bin/pwd".to_string(),
            args: Vec::new(),
        }
    }
}

pub fn success_command() -> TestCommand {
    #[cfg(windows)]
    {
        cmd_command("exit /b 0")
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/usr/bin/true".to_string(),
            args: Vec::new(),
        }
    }
}

/// A command that terminates with the exact `code`. Issue #3341 needs a
/// non-zero, non-`1` status so a test can tell a real exit code apart from
/// the collapsed `Completed(1)` display status.
pub fn exit_code_command(code: u8) -> TestCommand {
    #[cfg(windows)]
    {
        cmd_command(format!("exit /b {code}"))
    }

    #[cfg(not(windows))]
    {
        TestCommand {
            command: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), format!("exit {code}")],
        }
    }
}

/// A command that kills itself with `SIGTERM`, so the child is reaped with a
/// signal rather than an exit code (Issue #3341 signal-death evidence).
#[cfg(unix)]
pub fn self_terminate_command() -> TestCommand {
    TestCommand {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), "kill -TERM $$".to_string()],
    }
}

pub fn answer_cursor_position_query(handle: &crate::pty::PtyHandle) {
    let _ = handle.write_input(b"\x1b[1;1R");
}

/// Issue #4234: per-thread live-heap accounting for the lib test binary.
///
/// Each thread tracks the bytes it allocated minus the bytes it freed, so a
/// retention test on the calling thread is not disturbed by other tests
/// running in parallel. Memory freed on another thread than the one that
/// allocated it shows up as retained here, so a measuring test must create
/// and drop everything it measures on its own thread.
pub struct CountingAllocator;

thread_local! {
    static THREAD_LIVE_BYTES: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static THREAD_ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn add_live(delta: isize) {
    THREAD_LIVE_BYTES.with(|cell| cell.set(cell.get().wrapping_add(delta)));
}

/// Bytes currently allocated by this thread and not yet freed by it.
pub fn thread_live_heap_bytes() -> isize {
    THREAD_LIVE_BYTES.with(std::cell::Cell::get)
}

pub fn thread_allocations() -> usize {
    THREAD_ALLOCATIONS.with(std::cell::Cell::get)
}

unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let ptr = std::alloc::System.alloc(layout);
        if !ptr.is_null() {
            add_live(layout.size() as isize);
            THREAD_ALLOCATIONS.with(|cell| cell.set(cell.get().wrapping_add(1)));
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        std::alloc::System.dealloc(ptr, layout);
        add_live(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let new_ptr = std::alloc::System.realloc(ptr, layout, new_size);
        if !new_ptr.is_null() {
            add_live(new_size as isize - layout.size() as isize);
            THREAD_ALLOCATIONS.with(|cell| cell.set(cell.get().wrapping_add(1)));
        }
        new_ptr
    }
}

/// Length of the escape introducer at `data[i]`: the ESC byte itself, or its
/// caret notation `^[`, which the line discipline echoes instead of the raw
/// byte when ECHOCTL is set (the Linux default, Issue #4407).
fn escape_len(data: &[u8], i: usize) -> Option<usize> {
    const ESC: u8 = 0x1b;
    match data.get(i) {
        Some(&ESC) => Some(1),
        Some(b'^') if data.get(i + 1) == Some(&b'[') => Some(2),
        _ => None,
    }
}

/// Drop every ANSI escape sequence from `data`: CSI (`ESC [ … final`), the
/// string sequences OSC / DCS / SOS / PM / APC (terminated by BEL or ST), and
/// plain two-byte escapes. ESC may be the raw byte or its caret echo `^[`.
///
/// An unterminated sequence at the end of the buffer is dropped too, so a
/// partially read sequence never counts as program output.
fn strip_ansi_sequences(data: &[u8]) -> Vec<u8> {
    const BEL: u8 = 0x07;

    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let Some(esc) = escape_len(data, i) else {
            out.push(data[i]);
            i += 1;
            continue;
        };
        let Some(&introducer) = data.get(i + esc) else {
            break;
        };
        i += esc + 1;
        match introducer {
            b'[' => {
                while i < data.len() && !(0x40..=0x7e).contains(&data[i]) {
                    i += 1;
                }
                i += 1;
            }
            b']' | b'P' | b'X' | b'^' | b'_' => {
                while i < data.len() {
                    if data[i] == BEL {
                        i += 1;
                        break;
                    }
                    if let Some(esc) = escape_len(data, i) {
                        if data.get(i + esc) == Some(&b'\\') {
                            i += esc + 1;
                            break;
                        }
                    }
                    i += 1;
                }
            }
            _ => {}
        }
    }
    out
}

/// The text the spawned program actually wrote, with terminal chatter removed.
///
/// The shell's cursor-position query (`ESC[6n`) and the DSR answer
/// `answer_cursor_position_query` writes back (`ESC[1;1R`, or `^[[1;1R` when
/// echoed under ECHOCTL) are built from printable bytes, so they have to be
/// stripped as sequences rather than filtered as control characters
/// (Issues #3514, #4407).
pub fn program_text(data: &[u8]) -> String {
    String::from_utf8_lossy(&strip_ansi_sequences(data)).into_owned()
}

/// Read from a PTY reader in a separate thread until the program's text
/// satisfies `is_complete`.
///
/// The verdict never depends on elapsed time: the read ends when the expected
/// content arrives, or fails when the reader reaches EOF or an error without
/// it. `HANG_GUARD` only keeps a wedged reader from hanging the test
/// (SPEC #4740).
///
/// Completion is decided by the expected content, never by an idle gap after
/// the first bytes: the echoed DSR answer arrives at once while the program
/// may print much later (Issue #4407). `is_complete` sees `program_text`, so
/// terminal chatter alone can never complete a read.
pub fn read_until(
    mut reader: Box<dyn Read + Send>,
    is_complete: impl Fn(&str) -> bool,
) -> Result<Vec<u8>, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 4096];
        let mut output = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    output.extend_from_slice(&buf[..n]);
                    let _ = tx.send(Ok(output.clone()));
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });

    let mut last_output = Vec::new();
    // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a wedged PTY reader; the expected content or EOF decides the verdict.
    let deadline = std::time::Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        // test-hygiene: allow-wall-clock-deadline Reads the hang guard declared above.
        match rx.recv_timeout(remaining) {
            Ok(Ok(data)) => {
                last_output = data;
                if is_complete(&program_text(&last_output)) {
                    return Ok(last_output);
                }
            }
            Ok(Err(e)) => return Err(e),
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    Err(format!(
        "The reader ended before the expected output; last output: {:?}",
        String::from_utf8_lossy(&last_output)
    ))
}

pub fn read_until_contains(reader: Box<dyn Read + Send>, needle: &str) -> Result<Vec<u8>, String> {
    read_until(reader, |text| text.contains(needle))
        .map_err(|e| format!("{e} (waiting for {needle:?})"))
}

#[cfg(test)]
mod tests {
    use super::program_text;

    fn is_chatter_only(data: &[u8]) -> bool {
        program_text(data).trim().is_empty()
    }

    #[test]
    fn echoed_cursor_position_report_is_not_program_output() {
        // answer_cursor_position_query writes the DSR answer into the master
        // and the line discipline echoes it right back. Its bytes are all
        // printable, so read_with_timeout used to accept it as program output
        // and stop reading before the child wrote anything (Issue #3514).
        assert!(is_chatter_only(b"\x1b[1;1R"));
        assert!(is_chatter_only(b"\x1b[6n\x1b[1;1R\r\n"));
        assert!(is_chatter_only(b"\x1b]0;window title\x07"));
    }

    #[test]
    fn caret_echoed_cursor_position_report_is_not_program_output() {
        // With ECHOCTL (the Linux default) the line discipline echoes the DSR
        // answer's ESC in caret notation, so the echo arrives as the printable
        // bytes `^[[1;1R` (Issue #4407).
        assert!(is_chatter_only(b"^[[1;1R"));
        assert!(is_chatter_only(b"^[[1;1R\r\n"));
        assert!(is_chatter_only(b"^[]0;window title^[\\"));
    }

    #[test]
    fn program_output_after_control_sequences_is_detected() {
        assert_eq!(
            program_text(b"\x1b[1;1R\x1b]0;window title\x07/private/tmp\r\n").trim(),
            "/private/tmp"
        );
        assert_eq!(program_text(b"^[[1;1R/tmp\r\n").trim(), "/tmp");
    }
}
