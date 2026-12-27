//! What the commands of gwt itself printed, for the Logs window (logs-window
//! FR-029).

use gwt_core::process_console::{ProcessConsoleHub, ProcessLine, ProcessLinePart};

use crate::protocol::{BackendEvent, CommandOutputLine, CommandOutputPart};

/// What one answer holds at most. A longer output leaves its newest lines.
const MAX_BYTES: usize = 1024 * 1024;
/// GitHub answers with everything in one line.
const MAX_LINE_CHARS: usize = 2000;

pub fn news(hub: &ProcessConsoleHub, id: String, after: u64) -> BackendEvent {
    let news = hub.news_after(after, MAX_BYTES);
    BackendEvent::CommandOutput {
        id,
        // gwt started again since: what the page has is of another run.
        after: if after > news.last_seq { 0 } else { after },
        last: news.last_seq,
        lines: news.lines.iter().filter_map(shown).collect(),
        cut: news.cut,
    }
}

fn shown(line: &ProcessLine) -> Option<CommandOutputLine> {
    let part = match line.part {
        ProcessLinePart::Command => CommandOutputPart::Start,
        ProcessLinePart::Output => CommandOutputPart::Output,
        ProcessLinePart::End {
            exit_code,
            duration_ms,
        } => CommandOutputPart::End {
            exit_code,
            duration_ms,
        },
        // Without a number it repeats a record that Logs already lists.
        ProcessLinePart::Note if line.spawn_id == 0 => return None,
        ProcessLinePart::Note => CommandOutputPart::Note,
    };
    let mut text = crate::log_export::shared_text(&line.message);
    if let Some((end, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
        text.truncate(end);
        text.push('…');
    }
    Some(CommandOutputLine {
        kind: line.kind,
        command: line.spawn_id,
        at: line.timestamp,
        text,
        part,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::process_console::{ProcessKind, ProcessStream};

    fn push(hub: &ProcessConsoleHub, command: u64, text: &str, part: ProcessLinePart) {
        let line = ProcessLine::new(ProcessKind::Git, command, ProcessStream::Stdout, text);
        hub.push(line.with_part(part));
    }

    #[test]
    fn a_page_gets_the_command_its_lines_and_how_it_ended() {
        let hub = ProcessConsoleHub::new();
        push(
            &hub,
            0,
            "[gwt_git] a note of the log",
            ProcessLinePart::Note,
        );
        push(&hub, 7, "$ git status", ProcessLinePart::Command);
        push(&hub, 7, "password=hunter2-example", ProcessLinePart::Output);
        push(&hub, 7, &"x".repeat(3000), ProcessLinePart::Output);
        let end = ProcessLinePart::End {
            exit_code: Some(1),
            duration_ms: 40,
        };
        push(&hub, 7, "→ exit=1 (40ms)", end);

        let told = serde_json::to_value(news(&hub, "logs-1".to_string(), 0)).unwrap();
        let lines = told["lines"].as_array().unwrap();
        let parts = lines.iter().map(|line| line["part"].as_str().unwrap());
        assert_eq!(
            parts.collect::<Vec<_>>(),
            ["start", "output", "output", "end"]
        );
        assert_eq!(lines[0]["text"], "$ git status");
        assert_eq!(
            (&lines[0]["kind"], &lines[0]["command"]),
            (&"git".into(), &7.into())
        );
        assert!(!told.to_string().contains("hunter2"));
        assert_eq!(
            lines[2]["text"].as_str().unwrap().chars().count(),
            MAX_LINE_CHARS + 1
        );
        assert_eq!(
            (&lines[3]["exit_code"], &lines[3]["duration_ms"]),
            (&1.into(), &40.into())
        );
        assert_eq!(
            (&told["kind"], &told["last"]),
            (&"command_output".into(), &5.into())
        );

        // Asked again with the last number: nothing is sent twice.
        let next = serde_json::to_value(news(&hub, "logs-1".to_string(), 5)).unwrap();
        assert_eq!(next["lines"].as_array().unwrap().len(), 0);
        // A number of an earlier run of gwt starts over.
        let over = serde_json::to_value(news(&hub, "logs-1".to_string(), 99)).unwrap();
        assert_eq!(
            (&over["after"], over["lines"].as_array().unwrap().len()),
            (&0.into(), 4)
        );
    }
}
