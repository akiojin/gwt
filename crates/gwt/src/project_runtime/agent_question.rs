//! An answer from the page to the question that an agent asks in its terminal
//! (task-conversation-screen FR-089).
//!
//! The tool takes the answer from its own menu alone. So the menu is worked
//! with the keys a person would press, and every key waits until the screen
//! shows what it is for: a question that is no longer there, or that a person
//! answers in the terminal meanwhile, is left alone.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What the person chose for one question of the tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub question: String,
    /// The labels it offers, in its order. With the question they say on the
    /// screen that it is this one.
    pub options: Vec<String>,
    /// Whether it takes several of them.
    #[serde(default)]
    pub multiple: bool,
    /// The chosen ones, counted from 0.
    #[serde(default)]
    pub chosen: Vec<usize>,
    /// The person's own words, in place of an option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
}

impl QuestionAnswer {
    fn is_complete(&self) -> bool {
        let chosen =
            !self.chosen.is_empty() && self.chosen.iter().all(|at| *at < self.options.len());
        match &self.words {
            Some(words) => !self.multiple && self.chosen.is_empty() && !one_line(words).is_empty(),
            None => chosen && (self.multiple || self.chosen.len() == 1),
        }
    }
}

const NOT_THERE: &str =
    "The question in its terminal is not this one any more, so the answer was not sent.";
/// Whether the conversation of this Session still waits at the question that
/// the person saw.
pub(super) fn is_asking(session: &str, asking: &str) -> Result<(), String> {
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml"));
    let page = gwt_agent::Session::load(&path).map(|session| {
        crate::pm_conversation::PmConversationReader::for_sessions().read_home_page(&session, None)
    });
    page.ok()
        .and_then(|page| page.asking)
        .filter(|open| open.id == asking)
        .map(drop)
        .ok_or_else(|| NOT_THERE.to_owned())
}

const NOT_TAKEN: &str = "The answer did not go through.";
const INCOMPLETE: &str = "Choose an answer for every question.";

const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const RIGHT: &[u8] = b"\x1b[C";
/// How long the tool may take to draw what a key did.
pub(super) const PATIENCE: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(40);

/// The text without what a terminal draws differently: its breaks and marks.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '*' | '_' | '`' | '│' | '┃'))
        .collect()
}

fn one_line(words: &str) -> String {
    words
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Row(usize),
    /// The button below the choices of a question that takes several.
    Submit,
}

/// The lowest numbered menu of a screen.
#[derive(Debug, PartialEq, Eq)]
struct Menu {
    /// The words after "1.", "2." and so on, and whether the row is ticked.
    rows: Vec<(String, bool)>,
    pointer: Option<Pointer>,
    /// The words right above it, and whether the screen shows where they begin.
    title: String,
    is_whole: bool,
}

impl Menu {
    fn read(screen: &str) -> Option<Self> {
        let lines: Vec<&str> = screen.lines().collect();
        let mut rows: Vec<(String, bool)> = Vec::new();
        let (mut pointer, mut next) = (None, None);
        for (at, line) in lines.iter().enumerate().rev() {
            let line = line.trim_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '┃'));
            let body = line.strip_prefix(['❯', '›', '▸', '▶']).map(str::trim_start);
            let (pointed, body) = (body.is_some(), body.unwrap_or(line));
            let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let number = (body[digits..].strip_prefix('.'))
                .and_then(|rest| Some((body[..digits].parse::<usize>().ok()?, rest)));
            let Some((number, rest)) = number.filter(|(at, _)| next.is_none_or(|next| *at == next))
            else {
                if pointed && next.is_none() && matches!(body, "Submit" | "Next") {
                    pointer = Some(Pointer::Submit);
                }
                continue;
            };
            let rest = rest.trim_start();
            let (mark, words) = match rest.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
                Some((mark, words)) if mark.chars().count() == 1 => (mark, words),
                _ => ("", rest),
            };
            rows.push((plain(words), !mark.trim().is_empty()));
            if pointed {
                pointer = Some(Pointer::Row(number));
            }
            if number == 1 {
                rows.reverse();
                // The tool draws a question with an empty line above it only.
                let above = lines[..at]
                    .iter()
                    .rposition(|line| !line.trim().is_empty())
                    .map_or(&[][..], |last| &lines[..=last]);
                let begins = above.iter().rposition(|line| line.trim().is_empty());
                return Some(Self {
                    rows,
                    pointer,
                    title: plain(&above[begins.map_or(0, |at| at + 1)..].concat()),
                    is_whole: begins.is_some(),
                });
            }
            next = Some(number.checked_sub(1)?);
        }
        None
    }

    /// Whether the menu is the one of this question, by all that the screen
    /// shows of it: another one can end with the same words. A long label is
    /// cut or goes on in the next line.
    fn asks(&self, question: &QuestionAnswer) -> bool {
        let asked = plain(&question.question);
        let is_it = if self.is_whole {
            self.title == asked
        } else {
            !self.title.is_empty() && asked.ends_with(&self.title)
        };
        is_it
            && self.rows.len() >= question.options.len()
            && question.options.iter().zip(&self.rows).all(|(label, row)| {
                let label = plain(label);
                !row.0.is_empty() && (label.starts_with(&row.0) || row.0.starts_with(&label))
            })
    }

    /// The last look at all answers, before they are sent.
    fn reviews(&self) -> bool {
        self.rows.len() == 2 && self.rows[0].0 == "Submitanswers"
    }
}

/// The terminal of the agent: what stands on its screen, and its keyboard.
pub(super) struct Keyboard<'a> {
    pub screen: &'a dyn Fn() -> Option<String>,
    pub write: &'a mut dyn FnMut(&[u8]) -> Result<(), String>,
    pub patience: Duration,
}

impl Keyboard<'_> {
    fn until(&self, error: &str, shows: impl Fn(Option<&Menu>) -> bool) -> Result<(), String> {
        let end = Instant::now() + self.patience;
        loop {
            let screen = (self.screen)().ok_or(NOT_THERE)?;
            if shows(Menu::read(&screen).as_ref()) {
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(error.into());
            }
            std::thread::sleep(LOOK);
        }
    }

    fn menu(&self) -> Option<Menu> {
        Menu::read(&(self.screen)()?)
    }

    /// Move the pointer to a row, which nothing is chosen by yet.
    fn point_at(&mut self, row: usize, of: &dyn Fn(&Menu) -> bool) -> Result<(), String> {
        let menu = self.menu().filter(|menu| of(menu)).ok_or(NOT_THERE)?;
        let Some(Pointer::Row(from)) = menu.pointer else {
            return Err(NOT_THERE.into());
        };
        let key = if from > row { UP } else { DOWN };
        for _ in 0..from.abs_diff(row) {
            (self.write)(key)?;
        }
        self.until(NOT_THERE, |menu| {
            menu.is_some_and(|menu| of(menu) && menu.pointer == Some(Pointer::Row(row)))
        })
    }

    fn answer_one(&mut self, question: &QuestionAnswer, alone: bool) -> Result<(), String> {
        let of = |menu: &Menu| menu.asks(question);
        if let Some(words) = &question.words {
            let own = question.options.len() + 1;
            if self.menu().is_none_or(|menu| menu.rows.len() < own) {
                return Err(NOT_THERE.into());
            }
            self.point_at(own, &of)?;
            let words = one_line(words);
            (self.write)(words.as_bytes())?;
            // It is a long text on a narrow screen that shows only in part.
            let typed = plain(&words);
            self.until(NOT_TAKEN, |menu| {
                menu.and_then(|menu| menu.rows.get(own - 1))
                    .is_some_and(|row| !row.0.is_empty() && typed.starts_with(&row.0))
            })?;
            return (self.write)(b"\r");
        }
        if !question.multiple {
            self.point_at(question.chosen[0] + 1, &of)?;
            return (self.write)(b"\r");
        }
        for at in 0..question.options.len() {
            let wanted = question.chosen.contains(&at);
            let ticked = |menu: &Menu| menu.rows.get(at).map(|row| row.1);
            let now = self.menu().filter(of).as_ref().and_then(ticked);
            if now.ok_or(NOT_THERE)? == wanted {
                continue;
            }
            self.point_at(at + 1, &of)?;
            (self.write)(b" ")?;
            self.until(NOT_TAKEN, |menu| menu.and_then(ticked) == Some(wanted))?;
        }
        (self.write)(RIGHT)?;
        if alone {
            self.until(NOT_TAKEN, |menu| {
                menu.is_some_and(|menu| of(menu) && menu.pointer == Some(Pointer::Submit))
            })?;
            (self.write)(b"\r")?;
        }
        Ok(())
    }

    /// Answer every question the tool asks at once, in its order.
    pub(super) fn answer(&mut self, questions: &[QuestionAnswer]) -> Result<(), String> {
        if questions.is_empty() || !questions.iter().all(QuestionAnswer::is_complete) {
            return Err(INCOMPLETE.into());
        }
        let alone = questions.len() == 1;
        for question in questions {
            self.until(NOT_THERE, |menu| {
                menu.is_some_and(|menu| menu.asks(question))
            })?;
            self.answer_one(question, alone)?;
        }
        if !alone {
            self.until(NOT_TAKEN, |menu| menu.is_some_and(Menu::reviews))?;
            self.point_at(1, &Menu::reviews)?;
            (self.write)(b"\r")?;
        }
        let last = &questions[questions.len() - 1];
        self.until(NOT_TAKEN, |menu| {
            menu.is_none_or(|menu| !menu.reviews() && !menu.asks(last))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Claude Code 2.1.358 as it draws its questions and takes the keys.
    struct Asking {
        questions: Vec<QuestionAnswer>,
        at: usize,
        pointer: usize,
        own: String,
        ticked: Vec<Vec<usize>>,
        said: Vec<String>,
        done: bool,
    }

    impl Asking {
        fn new(questions: &[QuestionAnswer]) -> RefCell<Self> {
            RefCell::new(Self {
                questions: questions.to_vec(),
                at: 0,
                pointer: 0,
                own: String::new(),
                ticked: vec![Vec::new(); questions.len()],
                said: Vec::new(),
                done: false,
            })
        }

        fn draw(&self) -> String {
            const BEFORE: &str = "● I see two ways:\n  1. Rust\n  2. Go\n\n";
            if self.done {
                return format!("{BEFORE}● Answered Claude's questions:\n❯ \n  auto mode on");
            }
            let point = |at| if at == self.pointer { "❯" } else { " " };
            let Some(question) = self.questions.get(self.at) else {
                return format!(
                    "{BEFORE}  Ask  Submit\n\n  Lang: Go\n\n  {} 1. Submit answers\n  {} 2. Cancel\n",
                    point(0),
                    point(1)
                );
            };
            let bar = if question.question.contains('\n') {
                "│ "
            } else {
                ""
            };
            let mut screen = format!("{BEFORE}  Ask\n\n");
            for line in question.question.lines() {
                screen += &format!("  {bar}{line}\n");
            }
            let count = question.options.len();
            for at in 0..=count {
                let words = match question.options.get(at) {
                    Some(label) => label.as_str(),
                    None if self.own.is_empty() => "Type something else",
                    None => &self.own,
                };
                let tick = match (question.multiple, self.ticked[self.at].contains(&at)) {
                    (false, _) => "",
                    (true, true) => "[✔] ",
                    (true, false) => "[ ] ",
                };
                screen += &format!("  {} {}. {tick}{words}\n", point(at), at + 1);
                if at < count {
                    screen += "       What it changes\n";
                }
            }
            if question.multiple {
                screen += &format!("  {}    Submit\n", point(count + 1));
            }
            screen + "\n  ↑/↓ to navigate · enter to select · esc to cancel"
        }

        fn key(&mut self, keys: &[u8]) {
            let alone = self.questions.len() == 1;
            let count = self.questions.get(self.at).map_or(1, |q| q.options.len());
            let multiple = self.questions.get(self.at).is_some_and(|q| q.multiple);
            match keys {
                UP => self.pointer -= 1,
                DOWN => self.pointer += 1,
                RIGHT if alone => self.pointer = count + 1,
                RIGHT => self.go_on(),
                b" " if multiple => {
                    let (row, ticked) = (self.pointer, &mut self.ticked[self.at]);
                    match ticked.iter().position(|at| *at == row) {
                        Some(at) => drop(ticked.remove(at)),
                        None => ticked.push(row),
                    }
                }
                b"\r" if self.at == self.questions.len() => self.done = self.pointer == 0,
                b"\r" => {
                    let question = &self.questions[self.at];
                    self.said.push(match question.options.get(self.pointer) {
                        _ if multiple => format!("{:?}", self.ticked[self.at]),
                        Some(label) => label.clone(),
                        None => self.own.clone(),
                    });
                    self.go_on();
                    self.done = alone;
                }
                words => self.own += std::str::from_utf8(words).unwrap(),
            }
        }

        fn go_on(&mut self) {
            self.at += 1;
            self.pointer = 0;
            self.own.clear();
        }
    }

    fn question(text: &str, options: &[&str], chosen: &[usize]) -> QuestionAnswer {
        QuestionAnswer {
            question: text.into(),
            options: options.iter().map(|label| label.to_string()).collect(),
            multiple: false,
            chosen: chosen.to_vec(),
            words: None,
        }
    }

    fn answer(terminal: &RefCell<Asking>, answers: &[QuestionAnswer]) -> Result<(), String> {
        Keyboard {
            screen: &|| Some(terminal.borrow().draw()),
            write: &mut |keys| {
                terminal.borrow_mut().key(keys);
                Ok(())
            },
            patience: Duration::ZERO,
        }
        .answer(answers)
    }

    #[test]
    fn every_kind_of_answer_reaches_the_menu() {
        let one = question("Which database?", &["PostgreSQL", "SQLite"], &[1]);
        let same = |chosen| question("Which language?", &["PostgreSQL", "SQLite"], &[chosen]);
        let mut several = question("Which checks?", &["Lint", "Test", "Build"], &[2, 0]);
        several.multiple = true;
        let mut own = question("Which name?", &["gwt", "tool"], &[]);
        own.words = Some("blue\ndb ".into());
        for (answers, said) in [
            (vec![one.clone()], vec!["SQLite"]),
            (vec![own.clone()], vec!["blue db"]),
            (vec![several.clone()], vec!["[0, 2]"]),
            (
                vec![one.clone(), same(0), own],
                vec!["SQLite", "PostgreSQL", "blue db"],
            ),
            (vec![one, several], vec!["SQLite"]),
        ] {
            let terminal = Asking::new(&answers);
            answer(&terminal, &answers).unwrap();
            let terminal = terminal.into_inner();
            assert!(terminal.done, "{}", terminal.draw());
            assert_eq!(terminal.said, said);
            if answers.len() > 1 && answers[1].multiple {
                assert_eq!(terminal.ticked[1], [0, 2]);
            }
        }
    }

    #[test]
    fn a_tick_that_the_person_made_in_the_terminal_is_not_turned_round() {
        let mut several = question("Which checks?", &["Lint", "Test"], &[0]);
        several.multiple = true;
        let terminal = Asking::new(std::slice::from_ref(&several));
        terminal.borrow_mut().ticked[0] = vec![0, 1];
        answer(&terminal, &[several]).unwrap();
        assert_eq!(terminal.into_inner().said, ["[0]"]);
    }

    #[test]
    fn nothing_is_pressed_for_a_question_that_is_not_there_or_not_answered() {
        let there = question("Which database?", &["PostgreSQL", "SQLite"], &[0]);
        let terminal = Asking::new(std::slice::from_ref(&there));
        for mut answers in [
            vec![],
            vec![question("Which database?", &["PostgreSQL", "SQLite"], &[])],
            vec![question("Which database?", &["PostgreSQL", "SQLite"], &[2])],
            vec![question(
                "Which database?",
                &["PostgreSQL", "SQLite"],
                &[0, 1],
            )],
            vec![question("Which language?", &["PostgreSQL", "SQLite"], &[0])],
            vec![question("Which database?", &["MySQL", "SQLite"], &[0])],
        ] {
            if let Some(answer) = answers
                .first_mut()
                .filter(|answer| answer.chosen.is_empty())
            {
                answer.words = Some(" \n".into());
            }
            assert!(answer(&terminal, &answers).is_err(), "{answers:?}");
        }
        assert!(terminal.into_inner().said.is_empty());
    }

    #[test]
    fn a_question_that_only_ends_with_the_same_words_is_another_one() {
        let labels = ["Yes", "No"];
        let there = question(
            "Delete production too.\n\nShall I go on with this?",
            &labels,
            &[0],
        );
        for other in [
            "Delete the test environment only.\n\nShall I go on with this?",
            "Shall I go on with this?",
            "too. Shall I go on with this?",
        ] {
            let terminal = Asking::new(std::slice::from_ref(&there));
            let other = question(other, &labels, &[0]);
            assert!(answer(&terminal, &[other]).is_err());
            assert!(terminal.into_inner().said.is_empty());
        }
        let terminal = Asking::new(std::slice::from_ref(&there));
        answer(&terminal, std::slice::from_ref(&there)).unwrap();
        assert_eq!(terminal.into_inner().said, ["Yes"]);

        // Claude Code 2.1.358 with a question longer than its screen.
        let shows = |screen: &str| Menu::read(screen).is_some_and(|menu| menu.asks(&there));
        let menu = "  ❯ 1. Yes\n    2. No\n    3. Type something else";
        assert!(shows(&format!(
            "  │ too.\n  │\n  │ Shall I go on with this?\n{menu}"
        )));
        assert!(!shows(&format!(
            "  │ only.\n  │\n  │ Shall I go on with this?\n{menu}"
        )));
        assert!(!shows(menu));
    }

    #[test]
    fn a_list_in_the_conversation_is_no_menu_of_the_question() {
        let asked = question("Which language?", &["Rust", "Go"], &[0]);
        let shows = |screen: &str| Menu::read(screen).is_some_and(|menu| menu.asks(&asked));
        assert!(!shows("● I see two ways:\n  1. Rust\n  2. Go\n\n❯ "));
        // A narrow terminal breaks the question and cuts a label.
        assert!(shows(
            "  Which\n  language?\n  ❯ 1. Ru\n    2. Go\n    3. Type something else"
        ));
    }
}
