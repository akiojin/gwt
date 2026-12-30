//! Whether an Enter that gwt presses by itself submits the text it typed.
//!
//! A tool can put a menu in place of its input line at any time, such as the
//! one at a usage limit, and the Enter would choose from it. Some of its rows
//! cost money. So gwt presses Enter for the text it can see, and for nothing
//! else.

/// What a tool marks its input line with, and the row of a menu it is on.
const POINTERS: [char; 2] = ['❯', '›'];

/// How much of a text and of the screen are held against each other.
const ENOUGH: usize = 60;
const TAIL: usize = 16;

/// Why gwt does not press Enter. Nobody chose what it would choose.
pub const ENTER_IS_NOT_FOR_THE_TEXT: &str = "The text that gwt typed is not in the agent's input line, so gwt did not press Enter. Look at its terminal.";

/// The last text that gwt typed, and where the screen shows it since.
#[derive(Debug, Default)]
pub(crate) struct TypedText {
    text: String,
    /// The screen was read since the text was typed.
    seen: bool,
    /// Which pointer stands at the text, counted from the lowest.
    at: Option<usize>,
    /// Where it stood when Enter was pressed for it.
    entered_at: Option<usize>,
    entered: bool,
    /// The input line ends right below the text, as in the tools that draw one.
    closed: bool,
    /// The lowest pointer is on something that gwt did not type.
    elsewhere: bool,
    menu: bool,
}

impl TypedText {
    pub(crate) fn new(text: &[u8]) -> Self {
        let text = String::from_utf8_lossy(text);
        let text = text.trim_start_matches("\x1b[200~");
        Self {
            text: letters(text.trim_end_matches("\x1b[201~")),
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the text left the input line, so that no later screen matters.
    pub(crate) fn is_over(&self) -> bool {
        self.seen && self.entered && !self.waits_again()
    }

    pub(crate) fn look(&mut self, screen: &str, cols: u16) {
        let rows: Vec<&str> = screen.lines().map(unboxed).collect();
        let marked = |pointers: &[char]| -> Vec<usize> {
            let points = |at: &usize| rows[*at].starts_with(pointers);
            (0..rows.len()).rev().filter(points).collect()
        };
        let mut pointers = marked(&POINTERS);
        if pointers.is_empty() {
            pointers = marked(&['>']);
        }
        let body = |at: usize| rows[at].trim_start_matches(|c| POINTERS.contains(&c) || c == '>');
        let holds = |at: usize| {
            let row = body(at).trim();
            // A long paste is drawn as one mark.
            if row.starts_with("[Pasted ") {
                return true;
            }
            let shown = letters(row);
            if shown.is_empty() || self.text.is_empty() {
                return false;
            }
            let below = shown.clone() + &letters(&rows[at + 1..].concat());
            let begins: String = self.text.chars().take(ENOUGH).collect();
            let ends: String = {
                let letters: Vec<char> = self.text.chars().collect();
                letters[letters.len().saturating_sub(TAIL)..]
                    .iter()
                    .collect()
            };
            // The whole of a short text, or a row that is full of a long one.
            let is_full = row.chars().count() * 2 >= usize::from(cols);
            let mut whole = shown.clone();
            let mut rest = rows[at + 1..].iter();
            while whole.len() < self.text.len() {
                let Some(row) = rest.next() else { break };
                whole += &letters(row);
            }
            whole == self.text
                || (begins.chars().count() >= TAIL && below.starts_with(&begins))
                || (is_full && self.text.starts_with(&shown))
                // A line longer than its room shows its end.
                || (is_full && at == pointers[0] && ends.chars().count() == TAIL && below.contains(&ends))
        };
        // Only what a person has below the input line, such as a status line,
        // has a pointer under it. The text in the conversation is no input.
        let is_input = |at: usize| {
            let mut below = rows[at + 1..].iter();
            below
                .find(|row| row.is_empty() || ends_the_input(row))
                .is_some_and(|row| !row.is_empty())
        };
        self.at = pointers
            .iter()
            .enumerate()
            .position(|(nth, at)| holds(*at) && (nth == 0 || is_input(*at)));
        // Codex draws its pointer alone, and keeps its input line at the bottom.
        self.closed = self.at.is_some_and(|nth| {
            let at = pointers[nth];
            rows[at].starts_with('›') || is_input(at)
        });
        self.elsewhere = self.at != Some(0)
            && pointers
                .first()
                .is_some_and(|at| !body(*at).trim().is_empty());
        self.menu = asks_for_enter(&rows)
            || (self.at != Some(0) && pointers.first().is_some_and(|at| is_numbered(rows[*at])));
        self.seen = true;
    }

    fn waits_again(&self) -> bool {
        self.closed && !self.menu && (self.at == Some(0) || self.at == self.entered_at)
    }

    /// Whether Enter submits the text now. `rests` tells that the tool is known
    /// to rest at its input line, whatever that shows.
    pub(crate) fn takes_enter(&self, choice_is_open: bool, rests: bool) -> bool {
        if self.text.is_empty() {
            return false;
        }
        if self.entered {
            // Without the text in its place the first Enter was enough, and
            // whatever the screen shows is not what gwt typed.
            return self.waits_again();
        }
        match self.at {
            Some(_) => !self.menu,
            // Some tools draw no pointer, and a busy one may not have drawn yet.
            None => !self.menu && (rests || !self.elsewhere) && (self.seen || !choice_is_open),
        }
    }

    pub(crate) fn enter(&mut self) {
        self.entered = true;
        self.entered_at = self.at;
    }
}

/// Whether the lowest pointer of the screen is on a numbered row.
pub(crate) fn numbered_menu(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .map(unboxed)
        .find(|row| row.starts_with(POINTERS))
        .is_some_and(is_numbered)
}

fn ends_the_input(row: &str) -> bool {
    row.starts_with("───") || row.starts_with('╰')
}

/// The row without the box that some tools draw around their input line.
fn unboxed(row: &str) -> &str {
    row.trim_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '┃'))
}

/// The text without what a terminal draws in another way, such as its breaks.
fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn is_numbered(row: &str) -> bool {
    let row = row.trim_start_matches(|c| POINTERS.contains(&c) || c == '>');
    let row = row.trim_start();
    let digits = row.len() - row.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    digits > 0 && row[digits..].starts_with('.')
}

/// The last rows of a menu tell what Enter does there.
fn asks_for_enter(rows: &[&str]) -> bool {
    let closing = rows.iter().rev().filter(|row| !row.is_empty()).take(3);
    closing.map(|row| letters(row).to_lowercase()).any(|row| {
        ["confirm", "select", "submit", "continue"]
            .iter()
            .any(|act| row.contains(&format!("enterto{act}")))
    })
}

#[cfg(test)]
mod tests {
    use super::TypedText;

    const LIMIT: &str = "What do you want to do?\n\n❯ 1. Stop and wait for limit to reset\n  2. Wait here, then continue automatically at 6am\n  3. Add funds to continue with usage credits\n\nEnter to confirm · Esc to cancel";
    /// The same menu, should it ever put what costs money first.
    const PAYS_FIRST: &str = "What do you want to do?\n\n❯ 1. Add funds to continue with usage credits\n  2. Stop and wait for limit to reset\n\nEnter to confirm · Esc to cancel";
    const YES: &str = "Use this?\n❯ Yes\n  No\n\nEnter to confirm · Esc to cancel";
    const SPEND_LIMIT: &str = "❯ Remove limit\n  Adjust monthly spend limit: $20";

    fn typed(text: &str, screens: &[&str]) -> TypedText {
        let mut typed = TypedText::new(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        for screen in screens {
            typed.look(screen, 80);
        }
        typed
    }

    #[test]
    fn enter_is_pressed_for_a_text_in_the_input_line() {
        let long = "[gwt] Scheduled supervision tick: reconcile now, and read a fresh snapshot of every task before you answer.";
        for (text, screen) in [
            ("How is it going?", "────\n❯ How is it going?\n────\n  ? for shortcuts"),
            ("1", "❯ 1\n────"),
            // A list is no menu while gwt typed it.
            ("1. Read it\n2. Fix it", "❯ 1. Read it\n  2. Fix it\n────"),
            (long, "❯ [gwt] Scheduled supervision tick: reconcile now, and read a fresh snapshot of\n  every task before you answer.\n────"),
            (long, "❯ [gwt] Scheduled supervision tick: reconcile now, and read a fresh snaps\n────"),
            (long, "❯ reconcile now, and read a fresh snapshot of every task before you answer.\n────"),
            (long, "❯ [Pasted text #1 +12 lines]\n────"),
            (long, "› [Pasted Content 1024 chars]\n\n  gpt-6 · 82% left"),
            ("notification", "╭────╮\n│ ❯ notification │\n╰────╯\nEnter send  Shift+Tab mode"),
            // A status line of the person that begins with a pointer.
            ("How is it going?", "❯ How is it going?\n────\n❯ main ✓"),
            // The same words were sent before.
            ("Go on", "❯ Go on\n⏺ Done.\n❯ Go on\n────"),
            // An unknown tool, and one that has not drawn the text yet.
            ("How is it going?", "Tell me what to do\n How is it going?"),
            ("How is it going?", "❯ \n────"),
        ] {
            assert!(typed(text, &[screen]).takes_enter(false, false), "{text}: {screen}");
        }
        // Nothing was drawn since. An open choice was there before the text.
        assert!(typed("How is it going?", &[]).takes_enter(false, false));
        assert!(!typed("How is it going?", &[]).takes_enter(true, false));
    }

    /// agent-interruption-lifecycle FR-083: gwt never chooses to pay.
    #[test]
    fn enter_is_never_pressed_for_a_menu() {
        for menu in [LIMIT, PAYS_FIRST, SPEND_LIMIT, YES] {
            for text in [
                "1",
                "Go on",
                "Add funds",
                "Remove",
                "Yes",
                "How is it going?",
            ] {
                let told = format!("❯ {text}\n\n{menu}");
                for screen in [menu, told.as_str()] {
                    assert!(
                        !typed(text, &[screen]).takes_enter(false, false),
                        "{text}: {screen}"
                    );
                    let mut typed = typed(text, &[&format!("❯ {text}\n────")]);
                    typed.enter();
                    typed.look(screen, 80);
                    assert!(!typed.takes_enter(false, false), "again {text}: {screen}");
                }
            }
        }
        assert!(
            !TypedText::default().takes_enter(false, false),
            "nothing was typed"
        );
    }

    #[test]
    fn enter_is_pressed_again_only_while_the_text_still_waits() {
        let waits = "⏺ Done.\n❯ How is it going?\n────";
        let mut again = typed("How is it going?", &[waits]);
        again.enter();
        assert!(again.takes_enter(false, false), "the tool has not taken it");
        again.look("❯ How is it going?\n\n✻ Working…\n────\n❯ \n────", 80);
        assert!(!again.takes_enter(false, false), "it was taken");
        assert!(again.is_over());

        // Alone in the conversation, with no input line on the screen.
        again.look("❯ How is it going?\n\nOut of room. Go on?", 80);
        assert!(!again.takes_enter(false, false));

        // What was never seen in the input line is not known to wait there.
        let mut unseen = typed("How is it going?", &[]);
        unseen.enter();
        assert!(!unseen.takes_enter(false, false));
        unseen.look("Some other tool\nHow is it going?", 80);
        assert!(!unseen.takes_enter(false, false));
        unseen.look(waits, 80);
        assert!(unseen.takes_enter(false, false), "a busy tool drew it late");
    }
}
