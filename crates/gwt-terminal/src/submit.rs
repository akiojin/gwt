//! Whether an Enter that gwt presses by itself submits the text it typed.
//!
//! A tool can put a menu in place of its input line at any time, such as the
//! one at a usage limit, and the Enter would choose from it. Some of its rows
//! cost money. So gwt presses Enter for the text it can see, and for nothing
//! else.

/// What a tool marks its input line with, and the row of a menu it is on.
pub(crate) const POINTERS: [char; 5] = ['❯', '›', '»', '▸', '▶'];

/// The same, with the `!` of a shell line in Claude Code.
const INPUT_MARKS: [char; 6] = ['❯', '›', '»', '▸', '▶', '!'];

/// The pointers of Codex. The second one is for its highest effort.
const OF_CODEX: [char; 2] = ['›', '»'];

/// How much of a text and of the screen are held against each other.
const ENOUGH: usize = 60;
const TAIL: usize = 16;

/// Why gwt does not press Enter. Nobody chose what it would choose.
pub const ENTER_IS_NOT_FOR_THE_TEXT: &str = "The text that gwt typed is not in the agent's input line, so gwt did not press Enter. Look at its terminal.";

/// The last text that gwt typed, and where the screen shows it since.
#[derive(Debug, Default)]
pub(crate) struct TypedText {
    text: String,
    /// As it was typed.
    whole: String,
    /// Claude Code shows `!` in place of its pointer, and runs the rest.
    is_command: bool,
    /// gwt wrote it to wake the Project Manager.
    is_wake: bool,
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
    /// The input line holds this text and nothing else.
    alone: bool,
    /// The same, and all of it is drawn.
    in_full: bool,
    /// The input line has no room for all of it, and shows its last part and
    /// nothing else: whatever a person types stands behind it.
    is_end: bool,
    /// The input line holds any words.
    has_words: bool,
    /// Other words stand before this text in its input line.
    behind_words: bool,
    /// This text stands in an input line that gwt cannot make out.
    is_stuck: bool,
}

/// What a text that gwt could not submit means for the next one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LeftBehind {
    Nothing,
    /// The next one is the same, so it stands there already.
    Same,
    /// It goes first, with this many keys.
    Other(usize),
    /// A wake of gwt that has more lines than its room, so gwt does not take it
    /// away, or a text whose Enter was lost. It is for the agent, and goes first
    /// with Enter.
    Wake,
    /// Something else stands there with it.
    Mixed,
}

/// What every wake of the Project Manager ends with.
const WAKE_MARK: &str = " [gwt-delivery:";

/// Why gwt types no wake behind the one that it sent just now. The turn of that
/// one begins before the Enter of the next, which would stay there in its place.
pub(crate) const A_WAKE_WENT_FIRST: &str = "An earlier wake of gwt was still in the agent's input line. gwt sent that one now, and the next one waits.";

/// Why gwt types nothing behind words that wait in the input line.
pub const WORDS_WAIT: &str = "The agent's input line holds text that was not sent, so gwt sent nothing and waits. Send or clear the text in its terminal: Enter sends it, and Ctrl+U or Ctrl+C clears it.";

fn is_wake(text: &str) -> bool {
    text.trim_end().ends_with(']') && text.contains(WAKE_MARK)
}

impl TypedText {
    pub(crate) fn new(text: &[u8]) -> Self {
        let text = String::from_utf8_lossy(text);
        let text = text.trim_start_matches("\x1b[200~");
        let text = text.trim_end_matches("\x1b[201~");
        Self {
            text: shape(text),
            whole: text.into(),
            is_command: text.starts_with('!'),
            is_wake: is_wake(text),
            ..Self::default()
        }
    }

    /// What the input line means for `next`. This text waits there if gwt did not
    /// press Enter for it. `wrote` tells of words that a person typed and did not
    /// send, which the screen may not show yet, and `recalled` of earlier words
    /// that a key of theirs brought back, which can be this text.
    pub(crate) fn left_behind(&self, next: &[u8], wrote: bool, recalled: bool) -> LeftBehind {
        let is_there = self.at == Some(0) && self.closed && !self.menu;
        let waits = is_there && (!self.entered || (recalled && self.in_full));
        let is_end = self.is_end && !self.entered && !recalled;
        let is_stuck = self.is_stuck && !self.entered;
        if !(waits || recalled || is_stuck || (!self.entered && self.has_words && wrote)) {
            LeftBehind::Nothing
        } else if wrote || !waits || !(self.alone || is_end) {
            LeftBehind::Mixed
        } else if self.is_same(next) {
            LeftBehind::Same
        } else if !self.alone && self.is_wake {
            LeftBehind::Wake
        } else if !self.alone {
            LeftBehind::Mixed
        } else {
            // One key takes away one letter, or more of a drawn one.
            LeftBehind::Other(self.whole.chars().count())
        }
    }

    pub(crate) fn is_wake(&self) -> bool {
        self.is_wake
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the input line holds this text and nothing else.
    pub(crate) fn is_all_of(&self, words: &str) -> bool {
        !self.text.is_empty() && self.text == shape(words)
    }

    /// The same, or the mark of it as a long paste, or the end of a long text.
    pub(crate) fn is_shown_by(&self, words: &str) -> bool {
        let words = drawn(words);
        let is_end =
            || words.chars().count() >= TAIL && drawn(&self.whole).ends_with(words.as_str());
        !self.text.is_empty() && (self.is_shown_as(&words) || is_end())
    }

    pub(crate) fn is_same(&self, next: &[u8]) -> bool {
        self.whole == Self::new(next).whole
    }

    /// Whether the text left the input line, so that no later screen matters.
    pub(crate) fn is_over(&self) -> bool {
        self.seen && self.entered && !self.waits_again()
    }

    /// `before` is what the screen shows before its cursor, if it shows one.
    pub(crate) fn look(&mut self, screen: &str, cols: u16, before: Option<&str>) {
        let rows: Vec<&str> = screen.lines().map(unboxed).collect();
        let marked = |pointers: &[char]| -> Vec<usize> {
            let points = |at: &usize| rows[*at].starts_with(pointers);
            (0..rows.len()).rev().filter(points).collect()
        };
        let mut pointers = marked(&POINTERS);
        if self.is_command {
            let command = marked(&['!']);
            pointers.extend(command.iter().find(|at| is_input(&rows, **at)));
            pointers.sort_unstable_by(|a, b| b.cmp(a));
        }
        if pointers.is_empty() {
            pointers = marked(&['>']);
        }
        // Codex hides its cursor in a menu, and draws what is around its input
        // line in another way with every version.
        let until_cursor = pointers
            .first()
            .and_then(|at| end_at_cursor(&rows, *at, before?));
        let cursor_end =
            until_cursor.filter(|end| self.is_shown_as(&input_from(&rows, pointers[0], *end)));
        let end_of = |at: usize| {
            let end = cursor_end.filter(|_| at == pointers[0]);
            end.or_else(|| end_of_input(&rows, at))
        };
        let body = |at: usize| {
            rows[at].trim_start_matches(|c| POINTERS.contains(&c) || matches!(c, '>' | '!'))
        };
        let holds = |at: usize| {
            let row = body(at).trim();
            // A long paste is drawn as one mark.
            if row.contains("[Pasted ") {
                return true;
            }
            let letters = |row: &str| self.as_typed(row);
            let shown = letters(row);
            if shown.is_empty() || self.text.is_empty() {
                return false;
            }
            let below = shown.clone() + &letters(&rows[at + 1..].concat());
            let begins: String = self.text.chars().take(ENOUGH).collect();
            let ends: String = {
                let all: Vec<char> = self.text.chars().collect();
                all[all.len().saturating_sub(TAIL)..].iter().collect()
            };
            // The whole of a short text, or a row that is full of a long one.
            let is_full = row.chars().count() * 2 >= usize::from(cols);
            let mut whole = shown.clone();
            let mut rest = rows[at + 1..].iter();
            while whole.len() < self.text.len() {
                let Some(row) = rest.next() else { break };
                whole += &letters(row);
            }
            // It stands behind a picture, or behind what a person left there, and
            // so at the very end. The rows of a menu in a box can hold it too.
            let end = one_row_below(&rows, at).or_else(|| line_below(&rows, at));
            let inside = letters(&rows[at..end.unwrap_or(rows.len())].concat());
            let closed = is_input(&rows, at);
            let lined = lined_end(&rows, at);
            let behind = at == pointers[0]
                && !is_numbered(rows[at])
                && lined.is_none()
                && (closed || rows[at].starts_with(OF_CODEX))
                && inside.ends_with(&self.text)
                // What stands below the cursor is no text in the input line.
                && until_cursor
                    .is_none_or(|end| letters(&rows[at..end].concat()).ends_with(&self.text));
            // The last row of a menu can end with the text too, and so can a field
            // in it. So between two lines, and before the cursor, it counts alone.
            // Codex shows its cursor there, and hides it in a menu.
            let lined = lined.filter(|_| before.is_some());
            let is_all = lined.is_some_and(|end| self.is_shown_as(&input_from(&rows, at, end)));
            if at == pointers[0] && (cursor_end.is_some() || is_all) {
                return true;
            }
            behind
                || (whole == self.text && (!closed || inside == self.text))
                || (begins.chars().count() >= TAIL && below.starts_with(&begins))
                || (is_full && self.text.starts_with(&shown))
                // A line longer than its room shows its end.
                || (is_full && at == pointers[0] && ends.chars().count() == TAIL && below.contains(&ends))
        };
        self.at = pointers
            .iter()
            .enumerate()
            .position(|(nth, at)| holds(*at) && (nth == 0 || is_input(&rows, *at)));
        self.behind_words = self.at.is_some_and(|nth| {
            let at = pointers[nth];
            let end = end_of(at).unwrap_or(rows.len());
            // The pointer is a sign too, and those are held against each other below.
            let inside = letters(&rows[at..end].concat());
            let mark = body(at).find("[Pasted ");
            // Signs alone are words too.
            let (all, mine) = (input_from(&rows, at, end), drawn(&self.whole));
            // Where nothing else points, `>` is the pointer of the tool.
            let all = match all.strip_prefix('>') {
                Some(all) if rows[at].starts_with('>') => all,
                _ => &all,
            };
            let has_more = |all: &str, mine: &str| all != mine && all.ends_with(mine);
            mark.map_or(
                has_more(&inside, &self.text) || has_more(all, &mine),
                |mark| !body(at)[..mark].trim().is_empty(),
            )
        });
        // Codex draws its pointer alone, and keeps its input line at the bottom.
        self.closed = self.at.is_some_and(|nth| {
            let at = pointers[nth];
            rows[at].starts_with(OF_CODEX)
                || is_input(&rows, at)
                || (nth == 0 && self.fills(&rows, at))
        });
        self.elsewhere = self.at != Some(0)
            && pointers
                .first()
                .is_some_and(|at| !body(*at).trim().is_empty());
        // What stands in a shell line runs as a command.
        let runs = |at: &usize| is_shell_line(&rows, *at);
        if !self.is_command
            && (pointers.first().map_or(0, |at| at + 1)..rows.len()).any(|at| runs(&at))
        {
            (self.at, self.elsewhere) = (None, true);
        }
        // A tool that marks its input line and its menus differently.
        let dotted = rows
            .iter()
            .rposition(|row| row.starts_with('●') && is_numbered(row))
            .is_some_and(|dot| pointers.first().is_none_or(|at| *at < dot));
        let is_there = self.at == Some(0) && self.closed;
        self.menu = dotted
            || self.asks_for_enter(&rows, is_there.then(|| pointers[0]))
            || (self.at != Some(0) && pointers.first().is_some_and(|at| is_numbered(rows[*at])));
        self.has_words = pointers.first().is_some_and(|at| {
            let is_open = rows[*at].starts_with(OF_CODEX) || end_of(*at).is_some();
            is_open && !body(*at).trim().is_empty()
        });
        let is_input = is_there && !self.menu;
        let input = pointers.first().filter(|_| is_input).and_then(|at| {
            let end = end_of(*at)?;
            Some((input_from(&rows, *at, end), !rows[end - 1].is_empty()))
        });
        let shown = |test: &dyn Fn(&str) -> bool| input.as_ref().is_some_and(|(all, _)| test(all));
        self.alone = input
            .as_ref()
            .is_some_and(|(all, is_closed)| *is_closed && self.is_shown_as(all));
        self.in_full = self.alone && shown(&|all| all == drawn(&self.whole));
        self.is_end = !self.alone
            && shown(&|all| all.chars().count() >= TAIL && drawn(&self.whole).ends_with(all));
        // What stands behind the cursor in an empty input line is the hint of Codex.
        let is_empty = before.is_some_and(|before| {
            let last = unboxed(before.rsplit('\n').next().unwrap_or_default());
            last.starts_with(OF_CODEX) && last.trim_start_matches(OF_CODEX).is_empty()
        });
        self.is_stuck = !self.menu
            && self.at.is_none()
            && !is_empty
            && pointers
                .first()
                .is_some_and(|at| self.stands_unknown(&rows, *at, until_cursor));
        self.seen = true;
    }

    /// Whether the input line at `at` holds this text and nothing else.
    fn fills(&self, rows: &[&str], at: usize) -> bool {
        end_of_input(rows, at).is_some_and(|end| {
            !rows[end - 1].is_empty() && self.is_shown_as(&input_from(rows, at, end))
        })
    }

    /// Whether `input` is this text, or the mark of it as a long paste.
    fn is_shown_as(&self, input: &str) -> bool {
        // Such a mark tells the lines after the first, or the letters.
        let is_mine = |mark: &str| {
            let numbers = mark.split(|c: char| !c.is_ascii_digit());
            let number = numbers.filter_map(|number| number.parse().ok()).next_back();
            if mark.contains('+') {
                number == Some(self.whole.matches('\n').count())
            } else {
                !mark.ends_with("chars") || number == Some(self.whole.chars().count())
            }
        };
        let pasted = input
            .strip_prefix("[Pasted")
            .and_then(|rest| rest.split_once(']'))
            .filter(|(mark, _)| is_mine(mark));
        input == drawn(&self.whole) || pasted.is_some_and(|(_, rest)| rest.is_empty())
    }

    /// Whether Codex shows this text at `at` in an input line that gwt cannot make
    /// out, once or more, or behind other words. Nothing may be typed behind it.
    fn stands_unknown(&self, rows: &[&str], at: usize, end: Option<usize>) -> bool {
        if self.text.is_empty() || !rows[at].starts_with(OF_CODEX) || is_numbered(rows[at]) {
            return false;
        }
        let mine = drawn(&self.whole);
        let end = end.or_else(|| lined_end(rows, at));
        if end.is_some_and(|end| input_from(rows, at, end).ends_with(&mine)) {
            return true;
        }
        let mut wanted = mine.chars().cycle();
        let mut shown = 0;
        for at in at..rows.len() {
            for sign in input_from(rows, at, at + 1).chars() {
                if wanted.next() != Some(sign) {
                    return false;
                }
                shown += sign.len_utf8();
            }
            if shown > 0 && shown % mine.len() == 0 {
                return true;
            }
        }
        false
    }

    /// The letters of `row`, or its signs where gwt typed nothing but signs.
    fn as_typed(&self, row: &str) -> String {
        if self.text.chars().any(char::is_alphanumeric) {
            letters(row)
        } else {
            signs(row)
        }
    }

    /// The last rows of a menu tell what Enter does there. Those of the input
    /// line are words of a person, or of gwt, and can say the same.
    fn asks_for_enter(&self, rows: &[&str], input: Option<usize>) -> bool {
        let below = input.and_then(|at| {
            let end = rows[at + 1..].iter().position(|row| ends_the_input(row))?;
            Some(at + 1 + end)
        });
        // Codex says it only of a question, whose answer it takes in a like line.
        let is_codex = input.is_some_and(|at| rows[at].starts_with(OF_CODEX));
        let closing = rows[below.unwrap_or(0)..].iter().rev();
        let mut closing = closing.filter(|row| !row.is_empty()).take(3);
        closing.any(|row| {
            let row = letters(row);
            let says = row.to_lowercase();
            let asks = |act| says.contains(&format!("enterto{act}"));
            // A tool can say of its input line that Enter submits it.
            !self.text.contains(&row)
                && (["confirm", "select", "continue"].iter().any(asks)
                    || ((below.is_none() || is_codex) && asks(&"submit")))
        })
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

    /// Whether Enter would submit other words together with the text.
    pub(crate) fn is_behind_words(&self) -> bool {
        self.behind_words
    }

    pub(crate) fn enter(&mut self) {
        self.entered = true;
        self.entered_at = self.at;
    }
}

/// Dim, or a gray that hardly stands out: Grok Build draws its hint so.
fn is_faint(cell: &vt100::Cell) -> bool {
    use vt100::Color::{Default, Idx, Rgb};
    let light = |r: u8, g: u8, b: u8| {
        let part = |value: u8| (f64::from(value) / 255.0).powf(2.2);
        0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
    };
    cell.dim()
        || match (cell.fgcolor(), cell.bgcolor()) {
            (Rgb(r, g, b), Rgb(x, y, z)) => {
                let (one, other) = (light(r, g, b) + 0.05, light(x, y, z) + 0.05);
                one.max(other) / one.min(other) < 4.5
            }
            (Idx(8 | 240..=246), Default) => true,
            _ => false,
        }
}

/// The words in the input line of a tool, without its faint hint and the letter
/// under the cursor. Nothing where the screen shows no input line.
pub(crate) fn words_in_input_line(screen: &vt100::Screen) -> Option<String> {
    let lowest = screen.lowest_marked_row(&INPUT_MARKS)?;
    // A status line of the person can have a pointer below the input line. Only
    // then the rows above are read too.
    words_from(screen, lowest.saturating_sub(1)).or_else(|| words_from(screen, 0))
}

fn words_from(screen: &vt100::Screen, top: u16) -> Option<String> {
    let (height, width) = screen.size();
    let read = |row| screen.row_contents(row).unwrap_or_default();
    let rows: Vec<String> = (top..height).map(read).collect();
    let rows: Vec<&str> = rows.iter().map(|row| unboxed(row)).collect();
    let (at, end) = (0..rows.len()).rev().find_map(|at| {
        let opens = rows[at].starts_with(POINTERS) || is_shell_line(&rows, at);
        let end = opens.then(|| end_of_input(&rows, at)).flatten()?;
        Some((at, end))
    })?;
    let is_word = |cell: &&vt100::Cell| {
        let drawn = cell.contents();
        !is_faint(cell)
            && !cell.inverse()
            && !unboxed(drawn).is_empty()
            && !drawn.starts_with(POINTERS)
    };
    let cells = (top..height).skip(at).take(end - at);
    let cells = cells.flat_map(|row| (0..width).filter_map(move |col| screen.cell(row, col)));
    let words: String = cells.filter(is_word).map(vt100::Cell::contents).collect();
    let is_shell = rows[at].starts_with('!');
    Some(
        words
            .strip_prefix('!')
            .filter(|_| is_shell)
            .map_or(words.clone(), Into::into),
    )
}

/// What stands in the input line before its cursor: words that somebody typed
/// and did not send. The hint of a tool stands behind it, however it is drawn.
/// Nothing where the cursor is in no input line. A tool can draw its own.
pub(crate) fn words_before_cursor(screen: &vt100::Screen) -> Option<String> {
    let (row, col) = screen.cursor_position();
    let has_cursor =
        !screen.hide_cursor() || screen.cell(row, col).is_some_and(vt100::Cell::inverse);
    let (height, width) = screen.size();
    let is_word = |cell: &vt100::Cell| !is_faint(cell) && !unboxed(cell.contents()).is_empty();
    // Most often the line is empty, and every output of every agent comes here.
    let here = screen.row_contents(row).unwrap_or_default();
    if unboxed(&here).starts_with(POINTERS) {
        let cells = (0..col.min(width)).filter_map(|col| screen.cell(row, col));
        // The first one is the pointer.
        if cells.filter(|cell| is_word(cell)).nth(1).is_none() {
            return Some(String::new());
        }
    }
    let rows: Vec<String> = (0..height)
        .map(|at| screen.row_contents(at).unwrap_or_default())
        .collect();
    let rows: Vec<&str> = rows.iter().map(|row| unboxed(row)).collect();
    // A tool can leave the cursor of the terminal below its input line, and draw
    // what was said before with the same pointer. A row of the words can start
    // like an input line too. Claude Code shows no cursor while the person is in
    // another window, and still leaves it there, between its two lines.
    let opens_a_box = |rows: &[&str]| rows.iter().any(|row| row.starts_with('╭'));
    let is_inside = |at: usize| {
        // Only Codex has an input line without a line above it.
        let above = at.checked_sub(1).map_or("", |above| rows[above]);
        let is_framed = ends_the_input(above) || above.starts_with('╭');
        let is_of_codex = rows[at].starts_with(OF_CODEX);
        if !is_of_codex && !is_framed || !has_cursor && (is_of_codex || is_numbered(rows[at])) {
            return false;
        }
        let rows = &rows[at..];
        let cursor = usize::from(row) - at;
        if opens_a_box(&rows[..=cursor]) {
            return false;
        }
        let end = end_of_input(rows, 0).or_else(|| one_row_below(rows, 0));
        end.map_or_else(
            || rows[0].starts_with(OF_CODEX) && rows[..cursor].iter().all(|row| !row.is_empty()),
            |end| cursor < end,
        )
    };
    // Of words that have more rows than its input line, Claude Code shows the
    // last ones, without its pointer. It draws its cursor there itself.
    let below_the_line = || {
        let at = usize::from(row);
        let top = 1 + rows[..=at].iter().rposition(|row| ends_the_input(row))?;
        let end = line_below(&rows, top)? - top;
        let is_there = screen.hide_cursor() && has_cursor && end >= 3;
        (is_there && !opens_a_box(&rows[top..=at])).then_some(top)
    };
    let top = (0..=usize::from(row))
        .rev()
        .find(|at| rows[*at].starts_with(INPUT_MARKS) && is_inside(*at))
        .or_else(below_the_line)?;
    let top = u16::try_from(top).ok()?;
    let before = (top..=row).flat_map(|at| {
        let end = if at == row { col.min(width) } else { width };
        (0..end).filter_map(move |col| screen.cell(at, col))
    });
    let words: String = before
        .filter(|cell| is_word(cell))
        .map(vt100::Cell::contents)
        .collect();
    // With `!` in its place the tool runs what comes next as a command.
    let words = words.strip_prefix(POINTERS).unwrap_or(&words);
    Some(without_pictures(words))
}

/// A picture is no words. gwt can put it there, and its text goes behind it.
pub(crate) fn without_pictures(words: &str) -> String {
    let mut parts = words.split("[Image#");
    let mut left = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part.split_once(']') {
            Some((number, rest)) if number.chars().all(|c| c.is_ascii_digit()) => left += rest,
            _ => left = left + "[Image#" + part,
        }
    }
    left
}

/// Whether the lowest pointer of the screen is on a numbered row.
pub(crate) fn numbered_menu(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .map(unboxed)
        .find(|row| row.starts_with(POINTERS) || (row.starts_with('●') && is_numbered(row)))
        .is_some_and(is_numbered)
}

/// Whether the rows from the lowest pointer on show a menu, numbered or not, or
/// anything else that is no input line. An input line has its end below it.
pub(crate) fn points_at_a_choice(rows: &[String]) -> bool {
    let mut rows = rows.iter().map(|row| unboxed(row));
    let Some(first) = rows.next() else {
        return false;
    };
    !first.trim_start_matches(POINTERS).trim().is_empty()
        && (is_numbered(first)
            || rows
                .find(|row| row.is_empty() || ends_the_input(row))
                .is_none_or(|row| row.is_empty()))
}

/// Only what a person has below the input line, such as a status line, has a
/// pointer under it. The text in the conversation is no input.
fn is_input(rows: &[&str], at: usize) -> bool {
    rows[at + 1..]
        .iter()
        .find(|row| row.is_empty() || ends_the_input(row))
        .is_some_and(|row| !row.is_empty())
}

/// Where the input line at `at` ends, empty lines in it included. Codex shows
/// one or two rows about the model and its keys below it, which tell it from a
/// menu. It puts an empty line between them, or one line above the input line
/// and one below it, by what it knows of the colors of the terminal.
fn end_of_input(rows: &[&str], at: usize) -> Option<usize> {
    if !rows[at].starts_with(OF_CODEX) {
        return line_below(rows, at);
    }
    let end = lined_end(rows, at).or_else(|| {
        let last = rows.iter().rposition(|row| !row.is_empty())?;
        let above = rows[..last].iter().rposition(|row| row.is_empty())?;
        (above > at).then_some(above)
    })?;
    let mut below = rows[end + 1..].iter().filter(|row| !row.is_empty());
    let (count, is_of_codex) = (below.clone().count(), below.any(|row| is_about_codex(row)));
    (count <= 3 && is_of_codex).then_some(end)
}

/// Where the input line of Codex at `at` ends, if its cursor stands at the end.
fn end_at_cursor(rows: &[&str], at: usize, before: &str) -> Option<usize> {
    let cursor = before.split('\n').count() - 1;
    let last = unboxed(before.rsplit('\n').next()?);
    let is_input = rows[at].starts_with(OF_CODEX) && !is_numbered(rows[at]) && cursor >= at;
    (is_input && *rows.get(cursor)? == last).then_some(cursor + 1)
}

/// The end that a line right below the input line draws, as most tools do.
fn line_below(rows: &[&str], at: usize) -> Option<usize> {
    // A screen that is not drawn to its end can end above `at`.
    let rows = rows.get(at..)?;
    let is_lined = !rows.first()?.starts_with(OF_CODEX);
    let end = rows.iter().position(|row| ends_the_input(row))?;
    is_lined.then_some(at + end)
}

/// The end of the input line of an earlier Codex at rest: an empty row and one
/// about the model, and nothing else.
fn one_row_below(rows: &[&str], at: usize) -> Option<usize> {
    let about = rows.iter().rposition(|row| !row.is_empty())?;
    let is_there = about > at + 1 && rows[about].contains(" · ") && rows[about - 1].is_empty();
    (is_there && rows[at].starts_with(OF_CODEX)).then(|| about - 1)
}

/// The line below the input line of Codex at `at`, which has one above it too.
/// The text can hold such a line, so it is the last one.
fn lined_end(rows: &[&str], at: usize) -> Option<usize> {
    let is_lined = rows[at].starts_with(OF_CODEX) && (at == 0 || ends_the_input(rows[at - 1]));
    let end = rows.iter().rposition(|row| ends_the_input(row))?;
    (is_lined && end > at).then_some(end)
}

fn is_about_codex(row: &str) -> bool {
    [" · ", "context left", "to queue message", "for shortcuts"]
        .iter()
        .any(|part| row.contains(part))
}

/// What the input line at `at` holds, without the breaks of the screen.
fn input_from(rows: &[&str], at: usize, end: usize) -> String {
    let first = rows[at].trim_start_matches(POINTERS);
    drawn(&(first.to_string() + &rows[at + 1..end].concat()))
}

/// Claude Code shows `!` in place of its pointer where it runs a command.
fn is_shell_line(rows: &[&str], at: usize) -> bool {
    rows[at].starts_with('!')
        && at > 0
        && ends_the_input(rows[at - 1])
        && end_of_input(rows, at).is_some()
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

fn signs(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The signs without those that change how the one before them is drawn.
fn drawn(text: &str) -> String {
    let changes = |c: &char| matches!(c, '\u{fe0f}' | '\u{200d}' | '\u{1f3fb}'..='\u{1f3ff}');
    signs(text).chars().filter(|c| !changes(c)).collect()
}

fn shape(text: &str) -> String {
    let letters = letters(text);
    if letters.is_empty() {
        signs(text)
    } else {
        letters
    }
}

fn is_numbered(row: &str) -> bool {
    let row = row.trim_start_matches(|c| POINTERS.contains(&c) || matches!(c, '>' | '●'));
    let row = row.trim_start();
    let digits = row.len() - row.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    digits > 0 && row[digits..].starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::{LeftBehind, TypedText};

    const LIMIT: &str = "What do you want to do?\n\n❯ 1. Stop and wait for limit to reset\n  2. Wait here, then continue automatically at 6am\n  3. Add funds to continue with usage credits\n\nEnter to confirm · Esc to cancel";
    /// The same menu, should it ever put what costs money first.
    const PAYS_FIRST: &str = "What do you want to do?\n\n❯ 1. Add funds to continue with usage credits\n  2. Stop and wait for limit to reset\n\nEnter to confirm · Esc to cancel";
    /// A menu in a box, or over a line, that tells nothing of Enter.
    const BOXED: &str = "╭──────╮\n│ Buy more? │\n│ ❯ Yes │\n│   Go on │\n│   No │\n╰──────╯";
    const LINED: &str = "❯ Buy credits\n  OK, wait\n  Go on\n  Not now\n────────";
    const YES: &str = "Use this?\n❯ Yes\n  No\n\nEnter to confirm · Esc to cancel";
    const SPEND_LIMIT: &str = "❯ Remove limit\n  Adjust monthly spend limit: $20";

    fn typed(text: &str, screens: &[&str]) -> TypedText {
        let mut typed = TypedText::new(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        for screen in screens {
            typed.look(screen, 80, Some(""));
        }
        typed
    }

    /// Every way that Codex draws `text` in its input line.
    fn codex(text: &str) -> Vec<String> {
        let line = "─".repeat(80);
        let about = "  gpt-6.3 high fast · ~/.gwt/projects/a/pm/runtime · Run gwt-pm";
        let queue = "  tab to queue message";
        let works = "• Working (2m 18s • esc to interrupt)\n";
        let mut screens = vec![
            format!("› {text}\n\n  gpt-6 · 82% left"),
            format!("{works}\n› {text}\n\n  tab to queue message          82% context left"),
            format!("{works}\n› {text}\n\n{about}\n{queue}"),
        ];
        for before in ["• Done.\n", works] {
            for below in [about.to_string(), format!("{about}\n{queue}")] {
                screens.push(format!(
                    "› before\n\n{before}\n{line}\n› {text}\n{line}\n{below}\n"
                ));
            }
        }
        screens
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
        // Codex draws a line above and below its input line, or neither, and one
        // or two rows of its own below it.
        for text in [
            "OK",
            "?",
            "ってか、把握してるか確認したい",
            "a\n\nb",
            "How is it going? Tell me all of it.",
        ] {
            for screen in codex(&text.replace('\n', "\n  ")) {
                let typed = typed(text, &[&screen]);
                assert!(typed.takes_enter(false, false), "{text}: {screen}");
                assert!(!typed.is_behind_words(), "{text}: {screen}");
            }
            for screen in codex("Explain this codebase") {
                assert!(
                    !typed(text, &[&screen]).takes_enter(false, false),
                    "{text}: {screen}"
                );
            }
            // The words of a person stand before it, or it stands there twice.
            for before in ["mine ", text] {
                for screen in codex(&format!("{before}{text}").replace('\n', "\n  ")) {
                    let left = typed(text, &[&screen]).left_behind(
                        text.as_bytes(),
                        before == "mine ",
                        false,
                    );
                    assert_eq!(left, LeftBehind::Mixed, "{screen}");
                }
            }
        }
        // The title of the conversation can end with the same words.
        let titled = "────\n› Other words\n────\n  gpt-6 · ~/a · Go on";
        assert!(!typed("Go on", &[titled]).takes_enter(false, false));
        let titled = "› Other words\n\n  gpt-6 · ~/a · Go on\n  a";
        let mut typed_since = TypedText::new(b"Go on");
        typed_since.look(titled, 80, Some("› Other words"));
        assert!(!typed_since.takes_enter(false, false));
        // Nothing was drawn since. An open choice was there before the text.
        assert!(typed("How is it going?", &[]).takes_enter(false, false));
        assert!(!typed("How is it going?", &[]).takes_enter(true, false));
    }

    /// agent-interruption-lifecycle FR-083: gwt never chooses to pay.
    #[test]
    fn enter_is_never_pressed_for_a_menu() {
        let line = "─".repeat(80);
        let codex = "Limit reached\n\n› Buy\n  Wait\n  No";
        let codex = [
            format!("{codex}\n\n  Press enter to confirm or esc to go back"),
            format!("{line}\n› Buy\n  Wait\n  No\n{line}\n  enter to select · esc to cancel"),
            format!("{line}\n› Buy\n  Wait\n  No\n{line}\n  pick one"),
            format!("{line}\n› Buy\n  Wait\n  No\n{line}\n  enter select · esc back"),
            format!("{line}\n› Buy\n  Wait\n  No\n{line}\n  gpt-6 · ~/a\n  tab to queue message"),
            "› Buy\n  Wait\n  No\n\n  $20 · billed monthly\n  Press esc to go back".into(),
        ];
        let menus = [LIMIT, PAYS_FIRST, SPEND_LIMIT, YES, BOXED, LINED];
        for menu in menus
            .into_iter()
            .chain(codex[..5].iter().map(String::as_str))
        {
            for text in [
                "1",
                "Go on",
                "Add funds",
                "Remove",
                "Yes",
                "OK",
                "Buy",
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
                    typed.look(screen, 80, None);
                    assert!(!typed.takes_enter(false, false), "again {text}: {screen}");
                }
            }
        }
        for menu in &codex {
            for text in ["No", "Wait"] {
                assert!(!typed(text, &[menu]).takes_enter(false, false), "{menu}");
            }
        }
        assert!(
            !TypedText::default().takes_enter(false, false),
            "nothing was typed"
        );
    }

    /// agent-interruption-lifecycle FR-083: only what gwt typed goes away.
    #[test]
    fn only_a_text_that_stands_alone_makes_room() {
        let left =
            |text: &str, screen: &str| typed(text, &[screen]).left_behind(b"next", false, false);
        for (text, screen) in [
            ("Go on.", "❯ Go on.\n────"),
            ("👍🏽 two\nlines", "❯ 👍 two\n  lines\n────"),
            ("一つ目\n\n二つ目", "❯ 一つ目\n\n  二つ目\n────"),
            ("!echo hi", "❯ before\n────\n! echo hi\n────"),
            ("> said", "❯ > said\n────"),
            ("a\nb\nc", "❯ [Pasted text #1 +2 lines]\n────"),
            (&"ab".repeat(512), "❯ [Pasted text #1]\n────"),
            ("Go on.", "› Go on.\n\n  gpt-6 · 82% left"),
            ("a\n\nb", "› a\n\n  b\n\n  gpt-6 · 82% left\n"),
            (
                &"ab".repeat(512),
                "› [Pasted Content 1024 chars]\n\n  gpt-6 · 82% left",
            ),
        ] {
            let length = text.chars().count();
            assert_eq!(left(text, screen), LeftBehind::Other(length), "{screen}");
        }
        // Something stands before it, or is no text that gwt can compare.
        for screen in [
            "❯ my Go on.\n────",
            "❯ Go on.??\n────",
            "❯ [Pasted text #1 +2 lines]mine\n────",
            "❯ [Pasted text #1 +2 lines]\n────",
            "› [Pasted Content 1024 chars]\n\n  gpt-6 · 82% left",
            "❯ [Image #1] Go on.\n────",
            "› mine\n\n  Go on.\n\n  gpt-6 · 82% left",
        ] {
            assert_eq!(left("Go on.", screen), LeftBehind::Mixed, "{screen}");
        }
        for screen in [
            "❯ \n────",
            "❯ Go on.\n\n⏺ Done.",
            "❯ Go on.\n\n────\n  Buy more?",
            "› Explain this codebase\n\n  gpt-6 · 82% left",
            LIMIT,
        ] {
            assert_eq!(left("Go on.", screen), LeftBehind::Nothing, "{screen}");
        }
        // A long wake can have more lines than its room, which shows the last ones.
        // It is sent, not deleted, where nobody typed since. Any other text stays.
        let wake = format!("[gwt] Look at {}. [gwt-delivery:1:2]", "it ".repeat(60));
        let end = &wake[wake.len() - 78..];
        let part = format!("❯ {end}\n────");
        let waits = typed(&wake, &[&part]);
        assert_eq!(waits.left_behind(b"next", false, false), LeftBehind::Wake);
        for (wrote, recalled) in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                waits.left_behind(b"next", wrote, recalled),
                LeftBehind::Mixed
            );
        }
        let whole = format!("❯ {wake}\n────");
        let length = wake.chars().count();
        assert_eq!(left(&wake, &whole), LeftBehind::Other(length));
        let behind = format!("❯ mine {wake}\n────");
        assert_eq!(left(&wake, &behind), LeftBehind::Mixed);
        let other = wake.replace(" [gwt-delivery:1:2]", "");
        let other_part = format!("❯ {}\n────", &other[other.len() - 78..]);
        assert_eq!(left(&other, &other_part), LeftBehind::Mixed);
        for screen in codex("Go on.") {
            assert_eq!(left("Go on.", &screen), LeftBehind::Other(6), "{screen}");
            let same = typed("Go on.", &[&screen]).left_behind(b"Go on.", false, false);
            assert_eq!(same, LeftBehind::Same, "{screen}");
        }
        // A row below the line that gwt does not know. The text stands there all
        // the same, so nothing is typed behind it.
        let line = "─".repeat(80);
        let unknown = format!("{line}\n› Go on.\n{line}\n  gpt-6.3");
        assert!(typed("Go on.", &[&unknown]).takes_enter(false, false));
        for next in ["next", "Go on."] {
            let waits = typed("Go on.", &[&unknown]);
            assert_ne!(
                waits.left_behind(next.as_bytes(), false, false),
                LeftBehind::Nothing
            );
        }
        // The same one again is there already.
        for (text, part) in [(&wake, &part), (&other, &other_part)] {
            let again = typed(text, &[part]).left_behind(text.as_bytes(), false, false);
            assert_eq!(again, LeftBehind::Same);
        }
        // Ctrl+U takes away one line of what a person typed behind it, and no key
        // tells of the others. Nor does the start of a text, or its middle.
        for shown in [
            format!("{end} and mine"),
            format!("{end}\n  mine\n"),
            wake[..78].to_string(),
            wake[9..90].to_string(),
        ] {
            let screen = format!("❯ {shown}\n────");
            assert_ne!(left(&wake, &screen), LeftBehind::Wake, "{screen}");
        }
        // A person typed since, and the screen may not show it yet.
        for (screen, means) in [
            ("❯ Go on.\n────", LeftBehind::Mixed),
            ("❯ Go on. And you?\n────", LeftBehind::Mixed),
            ("❯ Go on.\n\n  mine\n────", LeftBehind::Mixed),
            ("❯ [Pasted text #1 +2 lines]\n────", LeftBehind::Mixed),
            (
                "› Go on.\n\n  mine\n\n  gpt-6 · 82% left",
                LeftBehind::Mixed,
            ),
            ("❯ \n────", LeftBehind::Nothing),
        ] {
            let typed = typed("Go on.", &[screen]);
            assert_eq!(typed.left_behind(b"next", true, false), means, "{screen}");
        }
        let mut waits = typed("Go on.", &["❯ Go on.\n────"]);
        assert_eq!(waits.left_behind(b"Go on.", false, false), LeftBehind::Same);
        assert_eq!(
            waits.left_behind(b"Go on?", false, false),
            LeftBehind::Other(6)
        );
        // The arrows chose from a menu, and the text is what it was.
        assert_eq!(
            waits.left_behind(b"next", false, true),
            LeftBehind::Other(6)
        );
        waits.enter();
        assert_eq!(
            waits.left_behind(b"next", false, false),
            LeftBehind::Nothing
        );
        // Esc brought the text back that was sent already.
        assert_eq!(
            waits.left_behind(b"next", false, true),
            LeftBehind::Other(6)
        );
        assert_eq!(waits.left_behind(b"next", true, true), LeftBehind::Mixed);
        for screen in ["❯ Go on. Or not\n────", "❯ [Pasted text #1]\n────"] {
            let mut sent = typed("Go on.", &["❯ Go on.\n────"]);
            sent.enter();
            sent.look(screen, 80, None);
            assert_eq!(sent.left_behind(b"next", false, true), LeftBehind::Mixed);
        }
        // A key can bring an earlier text back in its place.
        for screen in [
            "❯ earlier words\n────",
            "› earlier words\n\n  gpt-6 · 82% left",
        ] {
            let typed = typed("Go on.", &[screen]);
            assert_eq!(typed.left_behind(b"next", false, true), LeftBehind::Mixed);
        }
    }

    /// agent-interruption-lifecycle FR-092: tools update by themselves, and draw
    /// their input line in another way.
    #[test]
    fn the_cursor_tells_the_text_in_an_input_line_that_gwt_does_not_know() {
        let looks = [
            ("▁▁▁▁▁▁▁▁▁▁▁▁\n› ", "\n▔▔▔▔▔▔▔▔▔▔▔▔\n  gpt-7\n  a\n  b\n  c"),
            ("• Done.\n\n› ", "\n  gpt-7"),
            ("────\n› ", "\n────\n  one\n  two\n  three\n  four"),
            ("┃ › ", ""),
        ];
        for text in ["OK", "?", "👍", "把握してる？", "a\n\nb"] {
            for (above, below) in looks {
                let at = |shown: &str, cursor: bool| {
                    let before = format!("{above}{}", shown.replace('\n', "\n  "));
                    let mut typed = TypedText::new(text.as_bytes());
                    typed.look(
                        &format!("{before}{below}"),
                        80,
                        cursor.then_some(before.as_str()),
                    );
                    typed
                };
                let alone = at(text, true);
                assert!(alone.takes_enter(false, false), "{text}{below}");
                let same = alone.left_behind(text.as_bytes(), false, false);
                assert_eq!(same, LeftBehind::Same, "{text}{below}");
                let next = alone.left_behind(b"next", false, false);
                assert_eq!(next, LeftBehind::Other(text.chars().count()));
                // It stands there and gwt cannot tell. It never comes twice.
                for (shown, cursor) in [
                    (format!("{text}{text}"), true),
                    (format!("{text}{text}"), false),
                    (format!("mine {text}"), true),
                ] {
                    let left = at(&shown, cursor).left_behind(b"next", false, false);
                    assert_ne!(left, LeftBehind::Nothing, "{shown}{below}");
                }
            }
        }
        // Codex asks a question, and takes a note in a line like its input line.
        // Its Enter submits the row above, whatever that costs.
        let line = "────";
        for asks in [
            "  › 1. Buy (Recommended)\n    2. Wait\n\n",
            "  Your answer?\n\n",
        ] {
            for text in ["Go on", "Go on with all of it, and tell me."] {
                let before = format!("{asks}{line}\n› {text}");
                let screen = format!(
                    "{before}\n{line}\n\n  tab or esc to clear notes | enter to submit answer"
                );
                let mut typed = TypedText::new(text.as_bytes());
                typed.look(&screen, 80, Some(&before));
                assert!(!typed.takes_enter(false, false), "{screen}");
            }
        }
        // It hides its cursor in a menu, also in one with a single row.
        let mut typed = TypedText::new(b"OK");
        typed.look("────\n› OK\n────\n  gpt-7 · ~/a", 80, None);
        assert!(!typed.takes_enter(false, false));
        // It has another pointer at its highest effort.
        for screen in codex("OK") {
            let mut typed = TypedText::new(b"OK");
            typed.look(&screen.replace('›', "»"), 80, Some(""));
            assert!(typed.takes_enter(false, false), "{screen}");
        }
        // A field in a menu takes the text, and its Enter would choose a row.
        for menu in ["› Buy\n  Wait\n\n  Search: ", "Search: "] {
            let mut typed = TypedText::new(b"No");
            let before = format!("{menu}No");
            typed.look(&format!("{before}\n\n› Buy\n  Wait"), 80, Some(&before));
            assert!(!typed.takes_enter(false, false), "{menu}");
        }
        // The hint of the tool stands behind the cursor.
        let mut typed = TypedText::new(b"Ex");
        typed.look("› Explain this codebase\n\n  gpt-7", 80, Some("› "));
        assert!(!typed.takes_enter(false, false));
        assert_eq!(typed.left_behind(b"Ex", false, false), LeftBehind::Nothing);
        let mut typed = TypedText::new(b"anything");
        typed.look(
            "────\n› Ask Codex to do anything\n────\n  gpt-7 · ~/a",
            80,
            Some("────\n› "),
        );
        assert_eq!(
            typed.left_behind(b"next", false, false),
            LeftBehind::Nothing
        );
    }

    /// What each output of each agent goes through. A failure here ends gwt.
    fn read_all(screen: &vt100::Screen, typed: &mut [TypedText]) {
        let contents = screen.contents();
        super::words_before_cursor(screen);
        super::words_in_input_line(screen);
        super::numbered_menu(&contents);
        let rows: Vec<String> = contents.lines().map(str::to_string).collect();
        for from in 0..=rows.len() {
            super::points_at_a_choice(&rows[from..]);
        }
        let (row, col) = screen.cursor_position();
        let before = screen.contents_between(0, 0, row, col);
        for text in typed {
            for before in [None, Some(before.as_str())] {
                text.look(&contents, screen.size().1, before);
                for wrote in [false, true] {
                    text.left_behind(b"Go on", wrote, !wrote);
                }
            }
        }
    }

    /// The texts that gwt can have typed: short, a wake, a command, signs, lines.
    fn typed_texts() -> Vec<TypedText> {
        let long = format!("[gwt] {} [gwt-delivery:1:2]", "Look at it. ".repeat(9));
        let texts = [
            "Go on",
            "!echo hi",
            "???",
            "one\ntwo\nthree",
            "日本語",
            &long,
        ];
        let mut typed: Vec<_> = texts
            .iter()
            .map(|text| TypedText::new(text.as_bytes()))
            .collect();
        typed.push(TypedText::default());
        let mut entered = TypedText::new(b"Go on");
        entered.enter();
        typed.push(entered);
        typed
    }

    /// A read of the agent's output can end anywhere, also in the lowest row.
    #[test]
    fn a_screen_can_be_cut_anywhere() {
        let mut parser = vt100::Parser::new(4, 40, 0);
        parser.process("All is well.\r\n\r\n✶ Onioning…\r\n──────────".as_bytes());
        assert_eq!(super::words_before_cursor(parser.screen()), None);
        // Whole screens, letter by letter, in a room that they fill or overflow.
        let line = "─".repeat(24);
        for screen in [
            LIMIT.to_string(),
            BOXED.into(),
            LINED.into(),
            format!("• Well.\n\n{line}\n❯ Go on\x1b[7m \x1b[m\n{line}\n  ⏵⏵ auto mode\x1b[2A\x1b[8G\x1b[?25l"),
            format!("{line}\n› Go on\n  and on\n{line}\n  gpt-6 · ~/pm\x1b[2A"),
            "• Well.\n\n› Go on\n\n  gpt-6 · ~/pm\n  ← for agents · ? for shortcuts\x1b[3A\x1b[8G".into(),
            format!("╭{line}╮\n│ ❯ Go on │\n│   more │\n╰{line}╯\n  Enter send"),
            format!("{line}\n! echo hi\n{line}\n  ! for shell mode"),
        ] {
            for (height, cols) in [(1, 20), (2, 40), (4, 9), (4, 40), (6, 26), (12, 80)] {
                let mut parser = vt100::Parser::new(height, cols, 0);
                let mut typed = typed_texts();
                for _ in 0..2 {
                    for letter in screen.replace('\n', "\r\n").chars() {
                        parser.process(letter.to_string().as_bytes());
                        read_all(parser.screen(), &mut typed);
                    }
                }
            }
        }
    }

    /// The rows that the readers above know, in any order, with the cursor
    /// anywhere.
    #[test]
    fn any_rows_can_stand_on_a_screen() {
        const ROWS: [&str; 20] = [
            "",
            "───",
            "────────",
            "╭──",
            "╰──",
            "❯",
            "❯ Go on",
            "› Go on",
            "›",
            "› 1. Go on",
            "❯ 1. Yes",
            "● 1. Yes",
            "! echo hi",
            "!",
            "> Go on",
            "  Go on",
            "a · b",
            "[Pasted text #1 +2 lines]",
            "❯ [Pasted Content 5 chars]",
            "Enter to confirm",
        ];
        // The same screens every time.
        let mut seed = 7_u64;
        let mut any = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            usize::try_from(seed >> 33).unwrap() % below
        };
        for _ in 0..6_000 {
            let height = 1 + any(6);
            let cols = [4, 12, 30][any(3)];
            let mut parser = vt100::Parser::new(height as u16, cols, 0);
            let mut drawn = String::new();
            for row in 1..=height {
                drawn += &format!("\x1b[{row}H{}", ROWS[any(ROWS.len())]);
            }
            drawn += ["", "\x1b[?25l", "\x1b[?25l\x1b[7m \x1b[m"][any(3)];
            drawn += &format!("\x1b[{};{}H", 1 + any(height), 1 + any(cols.into()));
            parser.process(drawn.as_bytes());
            read_all(parser.screen(), &mut typed_texts());
        }
    }

    /// agent-interruption-lifecycle FR-093
    #[test]
    fn the_words_before_the_cursor_wait_in_the_input_line() {
        let read = |cols: u16, screen: &str| {
            let mut parser = vt100::Parser::new(12, cols, 0);
            parser.process(screen.replace('\n', "\r\n").as_bytes());
            super::words_before_cursor(parser.screen())
        };
        for (screen, words) in [
            // Where the hint is drawn like any words, the cursor tells.
            ("› Ask anything\x1b[3G", Some("")),
            ("› Go on", Some("Goon")),
            // The words of the conversation are none of the input line.
            ("› Go on\n\n• Well.\n\n› ", Some("")),
            ("› Go on\n\n• Well.\n\n  > ", None),
            ("❯ Go on\n• Well.", None),
            // On a narrow screen they go on in the next row, and lines do too.
            (
                "› How far are we with\n  the green box?",
                Some("Howfararewewiththegreenbox?"),
            ),
            ("› one\n\n  - two\n\n  a · b\x1b[2A", Some("one-two")),
            ("› one\n\n  - two\n\n  a · b", None),
            ("› 1. first", Some("1.first")),
            // A row of the words looks like an input line, or like its end.
            (
                "› run this\n  ❯ cargo test\n\n  a · b\x1b[2A\x1b[15G",
                Some("runthis❯cargotest"),
            ),
            (
                "───\n› one\n  ───\n  two\n───\n  a · b\x1b[2A\x1b[6G",
                Some("one───two"),
            ),
            // The cursor below the input line tells nothing.
            ("› Go on\n\n• Well.\n\n› \n\n  a · b", None),
            // Claude Code draws a cursor of its own.
            (
                "───\n❯ Go on\x1b[7m \x1b[m\n───\x1b[A\x1b[8G\x1b[?25l",
                Some("Goon"),
            ),
            (
                "───\n❯ \x1b[7mT\x1b[mry this\n───\x1b[A\x1b[3G\x1b[?25l",
                Some(""),
            ),
            ("───\n! ls\n───\x1b[A\x1b[5G", Some("!ls")),
            // What a person said before, behind the window that a tool opened.
            ("❯ before │ Tell us\n\n╭───╮\n  ❯ \n╰───╯\x1b[1;14H", None),
            ("───\n! \n───\x1b[A\x1b[3G", Some("!")),
            ("› !", Some("!")),
            // The box of another tool, with a pointer that gwt does not read.
            ("❯ npm test\n\n╭───╮\n│ > \n╰───╯\x1b[A\x1b[5G", None),
            (
                "───\n  Well.\n╭───╮\n│ > \n╰───╯\x1b[A\x1b[5G\x1b[7m \x1b[m\x1b[D\x1b[?25l",
                None,
            ),
            // It shows none while the person is in another window.
            ("───\n❯ Go on\n───\x1b[A\x1b[8G\x1b[?25l", Some("Goon")),
            // The first rows of long words are out of sight.
            (
                "───\n  two\n  three\n  four\x1b[7m \x1b[m\n───\x1b[A\x1b[7G\x1b[?25l",
                Some("twothreefour"),
            ),
            (
                "───\n  two\n  three\n  four\n───\x1b[A\x1b[7G\x1b[?25l",
                None,
            ),
            ("───\n❯ Try this\n───\x1b[A\x1b[3G\x1b[?25l", Some("")),
            ("───\n❯ 1. Yes\n  2. No\n───\x1b[?25l", None),
            ("Which?\n\n❯ Yes\n  No\n\x1b[?25l", None),
            ("╭───╮\n│ ❯ Go on │\n╰───╯\x1b[A\x1b[10G", Some("Goon")),
            ("───\n❯ Go on\n───\n  status", None),
            // A picture is no words, but what stands beside it is.
            ("› [Image #1] ", Some("")),
            ("› [Image #1] this [Image #2] one", Some("thisone")),
            ("› [Image one]", Some("[Imageone]")),
            // In a menu there is no cursor.
            ("› 1. Yes\n  2. No\x1b[?25l", None),
            ("no input line", None),
            ("", None),
        ] {
            assert_eq!(read(30, screen).as_deref(), words, "{screen:?}");
        }
        // The line is full, and the cursor waits at its end.
        let full = "x".repeat(28);
        assert_eq!(read(30, &format!("› {full}")), Some(full));
    }

    #[test]
    fn enter_is_pressed_again_only_while_the_text_still_waits() {
        let waits = "⏺ Done.\n❯ How is it going?\n────";
        let mut again = typed("How is it going?", &[waits]);
        again.enter();
        assert!(again.takes_enter(false, false), "the tool has not taken it");
        again.look("❯ How is it going?\n\n✻ Working…\n────\n❯ \n────", 80, None);
        assert!(!again.takes_enter(false, false), "it was taken");
        assert!(again.is_over());

        // Alone in the conversation, with no input line on the screen.
        again.look("❯ How is it going?\n\nOut of room. Go on?", 80, None);
        assert!(!again.takes_enter(false, false));

        // What was never seen in the input line is not known to wait there.
        let mut unseen = typed("How is it going?", &[]);
        unseen.enter();
        assert!(!unseen.takes_enter(false, false));
        unseen.look("Some other tool\nHow is it going?", 80, None);
        assert!(!unseen.takes_enter(false, false));
        unseen.look(waits, 80, None);
        assert!(unseen.takes_enter(false, false), "a busy tool drew it late");
    }
}
