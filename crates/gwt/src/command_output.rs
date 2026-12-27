//! What the commands of gwt itself printed, for the Logs window (logs-window
//! FR-029).

use gwt_core::process_console::{ProcessConsoleHub, ProcessLine, ProcessLinePart};

use crate::protocol::{BackendEvent, CommandOutputLine, CommandOutputPart};

/// What the lines of one answer hold at most, as they are sent. Of more than
/// that the newest are left.
const MAX_BYTES: usize = 1024 * 1024;
/// GitHub answers with everything in one line.
const MAX_LINE_CHARS: usize = 2000;

pub fn news(hub: &ProcessConsoleHub, id: String, after: u64) -> BackendEvent {
    let news = hub.news_after(after);
    let mut cut = news.cut;
    let (mut lines, mut bytes) = (Vec::new(), 0);
    for line in news
        .lines
        .iter()
        .rev()
        .filter(|line| !repeats_a_record(line))
    {
        if bytes < MAX_BYTES {
            let line = shown(line);
            bytes += serde_json::to_vec(&line).map_or(MAX_BYTES, |sent| sent.len() + 1);
            if bytes <= MAX_BYTES {
                lines.push(line);
                continue;
            }
        }
        if !cut.contains(&line.kind) {
            cut.push(line.kind);
        }
    }
    lines.reverse();
    BackendEvent::CommandOutput {
        id,
        after: news.after,
        last: news.last_seq,
        lines,
        cut,
    }
}

/// Without a number, a note repeats a record that Logs already lists.
fn repeats_a_record(line: &ProcessLine) -> bool {
    line.part == ProcessLinePart::Note && line.spawn_id == 0
}

fn shown(line: &ProcessLine) -> CommandOutputLine {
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
        ProcessLinePart::Note => CommandOutputPart::Note,
    };
    let mut text = crate::log_export::shared_text(&line.message);
    if let Some((end, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
        let left_out = text[end..].chars().count();
        text.truncate(end);
        text.push_str(&format!("… ({left_out} more characters left out)"));
    }
    CommandOutputLine {
        kind: line.kind,
        command: line.spawn_id,
        at: line.timestamp,
        text,
        part,
    }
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
            lines[2]["text"],
            "x".repeat(MAX_LINE_CHARS) + "… (1000 more characters left out)"
        );
        assert_eq!(
            (&lines[3]["exit_code"], &lines[3]["duration_ms"]),
            (&1.into(), &40.into())
        );
        assert_eq!(told["kind"], "command_output");

        // Asked again with the last number: nothing is sent twice.
        let last = told["last"].as_u64().unwrap();
        let next = serde_json::to_value(news(&hub, "logs-1".to_string(), last)).unwrap();
        assert_eq!(next["lines"].as_array().unwrap().len(), 0);
        // A number of an earlier run of gwt starts over.
        let over = serde_json::to_value(news(&hub, "logs-1".to_string(), 99)).unwrap();
        assert_eq!(
            (&over["after"], over["lines"].as_array().unwrap().len()),
            (&0.into(), 4)
        );
    }

    #[test]
    fn an_answer_is_no_bigger_than_its_limit_as_it_is_sent() {
        let hub = ProcessConsoleHub::new();
        let gh = ProcessLine::new(ProcessKind::Gh, 1, ProcessStream::Stdout, "oldest");
        hub.push(gh);
        // Not shown, so nothing of its kind is missing.
        let note = ProcessLine::new(ProcessKind::Docker, 0, ProcessStream::Stdout, "a note");
        hub.push(note.with_part(ProcessLinePart::Note));
        // Little text, but quotes double and every line has its own fields.
        for _ in 0..5000 {
            push(&hub, 7, &"\"".repeat(100), ProcessLinePart::Output);
        }
        push(&hub, 7, "newest", ProcessLinePart::Output);

        let told = serde_json::to_value(news(&hub, "logs-1".to_string(), 0)).unwrap();
        let sent = told.to_string().len();
        assert!(
            (MAX_BYTES - 1000..MAX_BYTES + 1000).contains(&sent),
            "{sent}"
        );
        assert_eq!(
            told["lines"].as_array().unwrap().last().unwrap()["text"],
            "newest"
        );
        let mut cut: Vec<_> = told["cut"].as_array().unwrap().iter().collect();
        cut.sort_by_key(|kind| kind.to_string());
        assert_eq!(cut, ["gh", "git"]);
    }
}
