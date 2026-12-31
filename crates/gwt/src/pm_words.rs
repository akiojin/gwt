//! What became of the words that the person sent to a PM from one of gwt's
//! chats, until its own conversation holds them: only then the PM has read them
//! (pm-conversation-home FR-072).
//!
//! gwt keeps this for as long as it runs. It is also how a phone sends words
//! again whose outcome it never heard: they have a name of their own, and what
//! has that name already is not written a second time.
use std::collections::{HashMap, VecDeque};

use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

use crate::pm_conversation::{PmConversationMessage, PmConversationRole};

/// Words to one PM that are remembered.
const KEPT: usize = 100;
/// The longest name a phone may give them.
const NAME_CHARS: usize = 64;

/// Which request of which page sent them. It hears of the outcome.
pub type Sender = (String, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SentState {
    /// On the way into the PM's terminal.
    Sending,
    /// The PM's terminal has them, and the PM has not read them yet.
    Arrived,
    /// Its terminal ended, or began a new conversation, before it read them.
    Lost,
    /// gwt could not tell whether its terminal took them.
    Unsure,
}

/// Words that the PM's conversation does not hold yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SentWords {
    pub id: String,
    pub text: String,
    pub at: String,
    pub state: SentState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Writing(Sender),
    /// gwt keeps them until the PM can take them, under this name.
    Held(String),
    Arrived,
    Unsure,
    /// The message of the conversation that they are.
    Read(String),
}

#[derive(Debug)]
struct Words {
    id: String,
    /// The PM's session whose terminal gets them.
    session: Option<String>,
    text: String,
    at: UtcTimestamp,
    place: Place,
    /// The conversation of the session that got them was looked through after
    /// that session ended.
    looked: bool,
}

/// Whether words may be sent now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Begun {
    /// They are new, or never got there.
    New,
    /// They are there already, or on the way.
    There,
    /// Sending them now could make the PM read them twice.
    Unsure,
}

#[derive(Debug, Default)]
pub struct PmWords {
    all: VecDeque<Words>,
}

/// A terminal may break or join lines, so only the words count.
fn same_words(one: &str, other: &str) -> bool {
    one.split_whitespace().eq(other.split_whitespace())
}

impl PmWords {
    /// Whether `name` can be the name of some words.
    pub fn is_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= NAME_CHARS
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }

    /// Words for the PM that runs in `session` now. Without a `name` they are
    /// always new.
    pub fn begin(
        &mut self,
        name: Option<&str>,
        sender: Sender,
        session: Option<&str>,
        text: &str,
        at: UtcTimestamp,
    ) -> Begun {
        let id = name.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
        if let Some(index) = self.all.iter().position(|words| words.id == id) {
            let words = &self.all[index];
            match words.place {
                // One that is being written settles by itself.
                Place::Read(_) | Place::Held(_) | Place::Writing(_) => return Begun::There,
                Place::Arrived if !words.is_lost(session) => return Begun::There,
                Place::Arrived => {}
                Place::Unsure => return Begun::Unsure,
            }
            self.all.remove(index);
        }
        if self.all.len() >= KEPT {
            let read = |words: &Words| matches!(words.place, Place::Read(_));
            self.all.remove(self.all.iter().position(read).unwrap_or(0));
        }
        self.all.push_back(Words {
            id,
            session: session.map(str::to_owned),
            text: text.trim_end_matches('\r').to_owned(),
            at,
            place: Place::Writing(sender),
            looked: false,
        });
        Begun::New
    }

    fn sent_by(&mut self, client: &str, request: u64) -> Option<usize> {
        self.all.iter().position(|words| {
            matches!(&words.place, Place::Writing((by, id)) if by == client && *id == request)
        })
    }

    /// The words as they are written, with where their files are.
    pub fn written_as(&mut self, client: &str, request: u64, text: &str) {
        if let Some(index) = self.sent_by(client, request) {
            self.all[index].text = text.trim_end_matches('\r').to_owned();
        }
    }

    /// The PM's terminal took them, or nothing of them was written. Answers
    /// their name.
    pub fn settle(&mut self, client: &str, request: u64, written: bool) -> Option<String> {
        let index = self.sent_by(client, request)?;
        if !written {
            self.all.remove(index);
            return None;
        }
        let words = &mut self.all[index];
        words.place = Place::Arrived;
        Some(words.id.clone())
    }

    /// Nobody can say whether they were written.
    pub fn lose_track(&mut self, client: &str, request: u64) {
        if let Some(index) = self.sent_by(client, request) {
            self.all[index].place = Place::Unsure;
        }
    }

    /// gwt keeps them for the PM, as `held`.
    pub fn held(&mut self, client: &str, request: u64, held: &str) {
        if let Some(index) = self.sent_by(client, request) {
            self.all[index].place = Place::Held(held.to_owned());
        }
    }

    /// What was kept as `held` is in the terminal of `session` now.
    pub fn handed_out(&mut self, held: &str, session: &str, text: &str, at: UtcTimestamp) {
        let name = |words: &Words| words.place == Place::Held(held.to_owned());
        let index = self.all.iter().position(name).unwrap_or_else(|| {
            // They were kept before gwt started again.
            self.begin(None, (held.to_owned(), 0), None, text, at);
            self.all.len() - 1
        });
        let words = &mut self.all[index];
        words.session = Some(session.to_owned());
        words.place = Place::Arrived;
    }

    pub fn has_unread(&self) -> bool {
        self.all.iter().any(Words::is_unread)
    }

    /// The sessions that ended with words nobody looked for since. Each is
    /// named once.
    pub fn ended_sessions(&mut self, session: Option<&str>) -> Vec<String> {
        let mut ended = Vec::new();
        for words in &mut self.all {
            if words.is_unread() && words.is_lost(session) && !words.looked {
                words.looked = true;
                ended.extend(words.session.clone().filter(|id| !ended.contains(id)));
            }
        }
        ended
    }

    /// Look for them in what the PM's conversation holds.
    pub fn read_in<'a>(&mut self, messages: impl IntoIterator<Item = &'a PmConversationMessage>) {
        let mut found: Vec<_> = (messages.into_iter())
            .filter(|message| message.role == PmConversationRole::User)
            .filter(|message| self.name_of(&message.id).is_none())
            .collect();
        for words in self.all.iter_mut().filter(|words| words.is_unread()) {
            let is_it = |message: &&PmConversationMessage| {
                let at = message.timestamp.as_deref();
                let at = at.and_then(UtcTimestamp::parse_rfc3339);
                // The same words can stand in there from before.
                at.is_none_or(|at| at.timestamp() >= words.at.timestamp())
                    && same_words(&message.text, &words.text)
            };
            if let Some(index) = found.iter().position(is_it) {
                words.place = Place::Read(found.remove(index).id.clone());
            }
        }
    }

    /// The words that the PM has not read, oldest first. `session` is the PM's
    /// that runs now.
    pub fn unread(&self, session: Option<&str>) -> Vec<SentWords> {
        let state = |words: &Words| match words.place {
            Place::Writing(_) => Some(SentState::Sending),
            Place::Arrived if words.is_lost(session) => Some(SentState::Lost),
            Place::Arrived => Some(SentState::Arrived),
            Place::Unsure => Some(SentState::Unsure),
            Place::Held(_) | Place::Read(_) => None,
        };
        (self.all.iter())
            .filter_map(|words| {
                Some(SentWords {
                    id: words.id.clone(),
                    text: words.text.clone(),
                    at: words.at.to_rfc3339_seconds(),
                    state: state(words)?,
                })
            })
            .collect()
    }

    fn name_of(&self, message: &str) -> Option<&str> {
        let is_it = |words: &&Words| matches!(&words.place, Place::Read(id) | Place::Held(id) if id == message);
        self.all.iter().find(is_it).map(|words| words.id.as_str())
    }

    /// The names of those that stand in the chat under another one: messages of
    /// the conversation, and what gwt keeps for the PM.
    pub fn names(&self) -> HashMap<String, String> {
        (self.all.iter())
            .filter_map(|words| match &words.place {
                Place::Read(id) | Place::Held(id) => Some((id.clone(), words.id.clone())),
                _ => None,
            })
            .collect()
    }
}

impl Words {
    fn is_unread(&self) -> bool {
        !matches!(self.place, Place::Read(_) | Place::Held(_))
    }

    fn is_lost(&self, session: Option<&str>) -> bool {
        self.session.as_deref() != session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: &str) -> UtcTimestamp {
        format!("2026-12-31T04:38:{second}Z").parse().unwrap()
    }

    fn said(id: &str, text: &str, second: &str) -> PmConversationMessage {
        PmConversationMessage {
            id: id.into(),
            role: PmConversationRole::User,
            text: text.into(),
            timestamp: Some(format!("2026-12-31T04:38:{second}.250Z")),
            source_key: None,
            author: None,
        }
    }

    fn by(request: u64) -> Sender {
        ("phone".into(), request)
    }

    fn states(words: &PmWords, session: &str) -> Vec<(String, SentState)> {
        (words.unread(Some(session)).into_iter())
            .map(|words| (words.text, words.state))
            .collect()
    }

    #[test]
    fn words_are_read_once_the_conversation_holds_them() {
        let mut words = PmWords::default();
        let begin = |words: &mut PmWords, name, request, second| {
            words.begin(
                Some(name),
                by(request),
                Some("s1"),
                "How far?\r",
                at(second),
            )
        };
        assert_eq!(begin(&mut words, "a", 1, "10"), Begun::New);
        assert_eq!(
            states(&words, "s1"),
            [("How far?".into(), SentState::Sending)]
        );
        // The same words from before are not these.
        let before = said("m0", "How far?", "09");
        words.read_in([&before]);
        assert_eq!(words.unread(Some("s1")).len(), 1);
        assert_eq!(words.settle("phone", 1, true).as_deref(), Some("a"));
        assert_eq!(
            states(&words, "s1"),
            [("How far?".into(), SentState::Arrived)]
        );
        assert_eq!(begin(&mut words, "b", 2, "11"), Begun::New);
        words.settle("phone", 2, true);
        // Each message is one of them, and the terminal may break its lines.
        let first = said("m1", "How\nfar?", "12");
        words.read_in([&before, &first]);
        assert_eq!(words.names(), [("m1".into(), "a".into())].into());
        assert_eq!(states(&words, "s1").len(), 1);
        words.read_in([&before, &first, &said("m2", "How far?", "13")]);
        assert!(words.unread(Some("s1")).is_empty());
        // It is still known when its message is far above.
        words.read_in([&said("m9", "How far?", "50")]);
        assert_eq!(words.names().len(), 2);
    }

    #[test]
    fn words_with_a_name_are_not_written_twice() {
        let mut words = PmWords::default();
        let again = |words: &mut PmWords, request, session| {
            words.begin(Some("a"), by(request), Some(session), "Go on", at("10"))
        };
        assert_eq!(again(&mut words, 1, "s1"), Begun::New);
        assert_eq!(again(&mut words, 2, "s1"), Begun::There);
        // Nothing of them was written, so they may go once more.
        words.settle("phone", 1, false);
        assert_eq!(again(&mut words, 3, "s1"), Begun::New);
        words.settle("phone", 3, true);
        assert_eq!(again(&mut words, 4, "s1"), Begun::There);
        // The PM began anew before it read them: they are gone with it.
        assert_eq!(states(&words, "s2"), [("Go on".into(), SentState::Lost)]);
        assert_eq!(words.ended_sessions(Some("s2")), ["s1"]);
        assert!(words.ended_sessions(Some("s2")).is_empty());
        assert_eq!(again(&mut words, 5, "s2"), Begun::New);
        words.lose_track("phone", 5);
        assert_eq!(states(&words, "s2"), [("Go on".into(), SentState::Unsure)]);
        assert_eq!(again(&mut words, 6, "s2"), Begun::Unsure);
        words.read_in([&said("m1", "Go on", "12")]);
        assert_eq!(again(&mut words, 7, "s3"), Begun::There);
        assert!(states(&words, "s3").is_empty());
    }

    #[test]
    fn what_gwt_keeps_for_the_pm_goes_on_under_its_name() {
        let mut words = PmWords::default();
        words.begin(Some("a"), by(1), None, "Later", at("10"));
        words.held("phone", 1, "h1");
        assert!(words.unread(None).is_empty(), "gwt shows those it keeps");
        assert_eq!(words.names(), [("h1".into(), "a".into())].into());
        let again = words.begin(Some("a"), by(2), Some("s1"), "Later", at("11"));
        assert_eq!(again, Begun::There);
        words.handed_out("h1", "s1", "Later", at("12"));
        // Kept before gwt started again.
        words.handed_out("h0", "s1", "Earlier", at("12"));
        assert_eq!(
            states(&words, "s1"),
            [
                ("Later".into(), SentState::Arrived),
                ("Earlier".into(), SentState::Arrived)
            ]
        );
    }

    #[test]
    fn only_so_many_are_remembered_and_those_read_go_first() {
        let mut words = PmWords::default();
        for request in 0..=KEPT as u64 {
            words.begin(
                None,
                by(request),
                Some("s1"),
                &format!("{request}"),
                at("10"),
            );
            words.settle("phone", request, true);
            if request == 5 {
                words.read_in([&said("m5", "5", "11")]);
            }
        }
        let unread = words.unread(Some("s1"));
        assert_eq!(unread.len(), KEPT);
        assert_eq!(unread[0].text, "0");
        assert!(words.names().is_empty());
    }

    #[test]
    fn a_name_is_short_and_plain() {
        assert!(PmWords::is_name("0b1e-A9"));
        for name in ["", "a b", "a/b", &"x".repeat(NAME_CHARS + 1)] {
            assert!(!PmWords::is_name(name), "{name}");
        }
    }
}
