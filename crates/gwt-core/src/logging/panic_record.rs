//! Keep the reason of an internal error (a panic) in the log file.
//!
//! The release build aborts on a panic. The usual path to the file hands each
//! line to a worker thread, which the abort takes with it, and stderr goes
//! nowhere when gwt was started from the desktop.

use std::{
    backtrace::Backtrace,
    io::{Seek, SeekFrom, Write},
    panic::PanicHookInfo,
    path::{Path, PathBuf},
};

use time::{OffsetDateTime, UtcOffset};

use super::{fmt_layer::write_log_timestamp, writer};

/// Long enough for the calls that led here, short enough for one log line.
const MAX_FIELD_CHARS: usize = 8_000;

/// Write every later panic to today's log file, then run the previous hook.
pub(super) fn install(log_dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Nothing here may panic or wait: this thread is already unwinding,
        // and it can hold any lock of this process.
        let _ = append(&log_dir, &record(info));
        previous(info);
    }));
}

fn record(info: &PanicHookInfo<'_>) -> String {
    let reason = info
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message");
    let thread = std::thread::current();
    let now = OffsetDateTime::now_utc();
    let offset = UtcOffset::local_offset_at(now).unwrap_or(UtcOffset::UTC);
    let mut timestamp = String::new();
    let _ = write_log_timestamp(&mut timestamp, now.to_offset(offset));
    let mut line = serde_json::json!({
        "timestamp": timestamp,
        "level": "ERROR",
        "fields": {
            "message": "gwt hit an internal error",
            "reason": shortened(reason),
            "location": info.location().map(ToString::to_string),
            "thread": thread.name(),
            "pid": std::process::id(),
            "version": env!("CARGO_PKG_VERSION"),
            "backtrace": shortened(&Backtrace::force_capture().to_string()),
        },
        "target": "gwt_core::panic",
    })
    .to_string();
    line.push('\n');
    line
}

fn shortened(text: &str) -> &str {
    text.char_indices()
        .nth(MAX_FIELD_CHARS)
        .map_or(text, |(end, _)| &text[..end])
}

/// The size ceiling takes a lock that another process may hold, so it is left
/// to the next ordinary event.
fn append(log_dir: &Path, line: &str) -> std::io::Result<()> {
    let mut file = writer::open_log_file(&writer::current_log_file(log_dir))?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(line.as_bytes())?;
    file.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_field_is_cut_between_characters() {
        let long = "日".repeat(MAX_FIELD_CHARS + 1);
        assert_eq!(shortened(&long).chars().count(), MAX_FIELD_CHARS);
        assert_eq!(shortened("short"), "short");
    }
}
