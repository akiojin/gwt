//! What gwt makes of the screens of the real Claude Code and Codex.
//!
//! `looks/record.py` ran each tool in a terminal, without a sign-in, and kept
//! every byte it drew. Here gwt types into those recordings, and reads them. A
//! screen that somebody wrote by hand shows only what they knew of the tool: a
//! new input line of Codex kept every short message from its Project Manager,
//! and no test told.
//!
//! `GWT_TOOL_LOOKS` names a folder with newer recordings.

use std::{collections::HashMap, fs, path::PathBuf};

use gwt::window_state::{
    choice_is_open, codex_rests_at_its_input, directory_trust_prompt_fingerprint,
    ApprovalPromptProvider,
};
use gwt_core::{
    timestamp::UtcTimestamp,
    usage::limit_notice::{detect_provider_limit_notice, shows_work},
};
use gwt_terminal::Pane;
use serde::Deserialize;

#[derive(Deserialize)]
struct Look {
    tool: String,
    version: String,
    rows: u16,
    cols: u16,
    /// What its clock showed when it reached the limit.
    clock: String,
    texts: HashMap<String, String>,
    runs: Vec<Run>,
    #[serde(skip)]
    said: Vec<u8>,
}

#[derive(Deserialize)]
struct Run {
    name: String,
    from: usize,
    /// Where each state is complete, counted from the start of the run.
    states: HashMap<String, usize>,
}

impl Look {
    fn provider(&self) -> ApprovalPromptProvider {
        match self.tool.as_str() {
            "claude" => ApprovalPromptProvider::ClaudeCode,
            _ => ApprovalPromptProvider::Codex,
        }
    }

    fn pane(&self, id: &str) -> Pane {
        self.pane_of(id, self.rows)
    }

    fn pane_of(&self, id: &str, rows: u16) -> Pane {
        // It takes what is typed, and draws nothing itself.
        let (command, args) = match cfg!(windows) {
            true => ("cmd.exe", vec!["/D", "/C", "findstr x >nul"]),
            false => ("/bin/sh", vec!["-c", "stty raw -echo; exec cat >/dev/null"]),
        };
        let args = args.into_iter().map(String::from).collect();
        let env = HashMap::new();
        Pane::new(id.into(), command.into(), args, self.cols, rows, env, None).unwrap()
    }

    /// The tool shows only a time of the day, and gwt reads it by the clock here.
    fn at_the_limit(&self) -> UtcTimestamp {
        let as_utc = UtcTimestamp::parse_rfc3339(&format!("{}Z", self.clock)).unwrap();
        let offset = as_utc.local_datetime().offset().whole_seconds();
        UtcTimestamp::from_unix_seconds(as_utc.timestamp() - i64::from(offset)).unwrap()
    }

    /// What the tool drew after `before`, until `state` was complete.
    fn drawn(&self, run: &Run, before: Option<&str>, state: &str) -> &[u8] {
        let at = |state: &str| run.from + run.states[state];
        &self.said[before.map_or(run.from, at)..at(state)]
    }

    fn screen(&self, run: &Run, state: &str) -> String {
        let mut screen = vt100::Parser::new(self.rows, self.cols, 0);
        screen.process(self.drawn(run, None, state));
        screen.screen().contents()
    }
}

fn looks() -> Vec<Look> {
    let folder = std::env::var_os("GWT_TOOL_LOOKS").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/looks"),
        PathBuf::from,
    );
    let mut looks: Vec<Look> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "ansi"))
        .map(|path| {
            let mut look: Look =
                serde_json::from_slice(&fs::read(path.with_extension("json")).unwrap()).unwrap();
            look.said = fs::read(&path).unwrap();
            look
        })
        .collect();
    looks.sort_by(|one, other| (&one.tool, &one.version).cmp(&(&other.tool, &other.version)));
    let tools: Vec<_> = looks.iter().map(|look| look.tool.as_str()).collect();
    assert!(tools.contains(&"claude") && tools.contains(&"codex"));
    looks
}

/// agent-interruption-lifecycle FR-083, pm-conversation-home FR-012: whatever
/// the person or gwt writes to an agent gets there, with Enter.
#[test]
fn every_text_goes_to_the_real_tools() {
    let mut stuck = Vec::new();
    let looks = looks();
    let runs = looks
        .iter()
        .flat_map(|look| look.runs.iter().map(move |run| (look, run)));
    for (look, run) in runs.filter(|(_, run)| run.name.starts_with("works")) {
        // In the order in which they were typed.
        let mut states: Vec<_> = run.states.iter().collect();
        states.sort_by_key(|(_, at)| **at);
        let states: Vec<&str> = states
            .into_iter()
            .map(|(state, _)| state.as_str())
            .collect();
        let typed = states.windows(2).filter_map(|pair| {
            let name = pair[1].strip_suffix(" while busy").unwrap_or(pair[1]);
            Some((pair[0], pair[1], look.texts.get(name)?))
        });
        let mut count = 0;
        for (before, state, text) in typed {
            count += 1;
            let mut pane = look.pane("real-tool-look");
            let pty = pane.shared_pty();
            pane.process_bytes(look.drawn(run, None, before));
            let reservation = pty.reserve_input_transaction().unwrap();
            let paste = format!("\x1b[200~{text}\x1b[201~");
            let done = reservation.write_input(paste.as_bytes()).and_then(|()| {
                // As it comes from a terminal: in pieces that end anywhere.
                for piece in look.drawn(run, Some(before), state).chunks(97) {
                    pane.process_bytes(piece);
                }
                reservation.write_input(b"\r")
            });
            if let Err(error) = done {
                stuck.push(format!(
                    "{} {}, {} / {state}: {error}",
                    look.tool, look.version, run.name
                ));
            }
            drop(reservation);
            let _ = pane.kill();
        }
        assert_eq!(
            count,
            look.texts.len() + 2,
            "every text, and two while busy"
        );
    }
    assert!(stuck.is_empty(), "\n{}", stuck.join("\n"));
}

/// agent-interruption-lifecycle FR-094: what gwt reads of a tool ends anywhere,
/// also in the middle of a letter or of the lines round an input line. Whatever
/// the screen shows then, gwt reads on: once it stopped there for good, and that
/// terminal took nothing any more. On a low screen everything meets the last row.
#[test]
fn a_screen_can_be_cut_anywhere() {
    let looks = looks();
    let runs = looks
        .iter()
        .flat_map(|look| look.runs.iter().map(move |run| (look, run)))
        .filter(|(_, run)| run.name == "works");
    let cuts = runs.flat_map(|(look, run)| [(look, run, look.rows), (look, run, 9)]);
    std::thread::scope(|scope| {
        for (look, run, rows) in cuts {
            scope.spawn(move || cut_everywhere(look, run, rows));
        }
    });
}

fn cut_everywhere(look: &Look, run: &Run, rows: u16) {
    // Codex draws much more, and most of it is the same.
    let step = if look.tool == "claude" { 1 } else { 13 };
    let end = *run.states.values().max().unwrap();
    let mut pane = look.pane_of("real-tool-look", rows);
    // A text on its way has gwt read all of the screen.
    let pty = pane.shared_pty();
    let reservation = pty.reserve_input_transaction().unwrap();
    reservation.write_input(b"Go on").unwrap();
    let drawn = &look.said[run.from..run.from + end];
    for (nth, piece) in drawn.chunks(step).enumerate() {
        let read = std::panic::AssertUnwindSafe(|| pane.process_bytes(piece));
        assert!(
            std::panic::catch_unwind(read).is_ok(),
            "{} {} with {rows} rows, cut after {} bytes",
            look.tool,
            look.version,
            (nth + 1) * step
        );
    }
    drop(reservation);
    let _ = pane.kill();
}

/// agent-seat-and-conversation, provider-usage: whether an agent asks something
/// or is at its limit is read from its screen, and of Codex also whether it works
/// or rests. Claude Code tells that by its hooks: with a text in its input line
/// its screen no longer says that it works.
#[test]
fn what_the_real_tools_show_is_read_right() {
    let mut wrong = Vec::new();
    for look in looks() {
        let at = look.at_the_limit();
        let provider = look.provider();
        let mut check = |run: &Run, state: &str, what: &str, is: bool, should: bool| {
            if is != should {
                let (tool, version) = (&look.tool, &look.version);
                wrong.push(format!(
                    "{tool} {version}, {} / {state}: {what} is {is}",
                    run.name
                ));
            }
        };
        for run in &look.runs {
            for state in run.states.keys() {
                let screen = look.screen(run, state);
                let asks = state == "question";
                check(
                    run,
                    state,
                    "a choice is open",
                    choice_is_open(provider, &screen),
                    asks,
                );
                let limit = detect_provider_limit_notice(&screen, at).is_some();
                check(run, state, "at its limit", limit, state == "limit");
                let busy = state.ends_with("busy");
                if provider == ApprovalPromptProvider::Codex {
                    if !(asks || state == "limit") {
                        check(run, state, "works", shows_work(&screen), busy);
                    }
                    let rests = codex_rests_at_its_input(provider, &screen);
                    check(run, state, "rests at its input line", rests, !busy && !asks);
                    let trust = directory_trust_prompt_fingerprint(provider, &screen).is_some();
                    let about_folder = run.name == "asks about the folder";
                    check(run, state, "asks about the folder", trust, about_folder);
                }
            }
        }
    }
    wrong.sort();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// What the tests start (`rehearsal/real-tools.test.mjs`) and what they read are
/// the same versions.
#[test]
fn the_pinned_tools_are_the_recorded_ones() {
    if std::env::var_os("GWT_TOOL_LOOKS").is_some() {
        return;
    }
    let pins: serde_json::Value = serde_json::from_str(include_str!("looks/package.json")).unwrap();
    for look in looks() {
        let name = match look.tool.as_str() {
            "claude" => "@anthropic-ai/claude-code",
            _ => "@openai/codex",
        };
        assert_eq!(pins["dependencies"][name], look.version);
    }
}

/// The recordings are public: nothing in them is of a person or a computer.
#[test]
fn the_recordings_hold_nothing_of_a_person() {
    for look in looks() {
        let said = String::from_utf8_lossy(&look.said);
        for word in ["/home/", "/Users/", "/root", "@"] {
            let at = said.find(word);
            assert!(
                at.is_none(),
                "{} {}: {word} at {at:?}",
                look.tool,
                look.version
            );
        }
    }
}
