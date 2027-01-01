//! Which of a PM's words its chat shows: those that end a turn, and not those
//! it says while it works (pm-conversation-home FR-073). The tool's own record
//! tells them apart, never the words themselves.

use std::collections::HashSet;

/// Messages are named by their place in the conversation.
#[derive(Default)]
pub(super) struct Speech {
    meanwhile: HashSet<usize>,
    answer: Answer,
}

/// What the person's last words have got.
#[derive(Default)]
enum Answer {
    #[default]
    NotOwed,
    /// Nothing yet but these, said while the PM worked.
    Owed(Vec<usize>),
}

impl Speech {
    pub(super) fn is_shown(&self, at: usize) -> bool {
        !self.meanwhile.contains(&at)
    }

    /// Words that wait already keep what was said since.
    pub(super) fn person_spoke(&mut self) {
        if matches!(self.answer, Answer::NotOwed) {
            self.answer = Answer::Owed(Vec::new());
        }
    }

    pub(super) fn said_meanwhile(&mut self, at: usize) {
        if self.meanwhile.insert(at) {
            if let Answer::Owed(said) = &mut self.answer {
                said.push(at);
            }
        }
    }

    pub(super) fn said(&mut self, at: usize) {
        self.meanwhile.remove(&at);
        self.answer = Answer::NotOwed;
    }

    /// The PM ended its turn and had nothing to say. If the person still had no
    /// answer, what it said on the way is all they get, so it is shown.
    pub(super) fn ended_silent(&mut self) {
        if let Answer::Owed(said) = std::mem::take(&mut self.answer) {
            for at in said {
                self.meanwhile.remove(&at);
            }
        }
    }

    /// The person broke the turn off and waits for nothing more.
    pub(super) fn broken_off(&mut self) {
        self.answer = Answer::NotOwed;
    }
}
