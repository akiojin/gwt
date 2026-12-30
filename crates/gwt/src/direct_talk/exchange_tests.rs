use super::*;

/// The talk as one side stores it: each post with whether the other wrote it.
#[derive(Default)]
struct Talk(Vec<(Post, bool)>);

impl Stored for Talk {
    fn post(&self, id: Uuid) -> Option<Found> {
        let (post, theirs) = self.0.iter().find(|(post, _)| post.id == id)?;
        Some(if *theirs {
            Found::Theirs(post.clone())
        } else {
            Found::Another
        })
    }

    fn thread(&self, question: Uuid) -> Option<Thread> {
        let (_, theirs) = self.0.iter().find(|(post, _)| post.id == question)?;
        let of = || self.0.iter().filter(|(post, _)| post.question == question);
        let closed = of().filter(|(post, _)| post.ending.is_some()).count();
        Some(Thread {
            theirs: *theirs,
            closed: closed > 0,
            replies: of().count() - 1 - closed,
        })
    }

    fn open(&self) -> usize {
        self.asked()
            .filter(|post| !self.thread(post.id).unwrap().closed)
            .count()
    }

    fn today(&self) -> usize {
        self.asked().count()
    }
}

impl Talk {
    fn asked(&self) -> impl Iterator<Item = &Post> {
        let theirs = self.0.iter().filter(|(_, theirs)| *theirs);
        theirs.map(|(post, _)| post).filter(|post| post.asks())
    }

    fn hear(&mut self, post: Post) -> Result<Taken, Refused> {
        let taken = take(self, &post)?;
        if taken == Taken::New {
            self.0.push((post, true));
        }
        Ok(taken)
    }

    fn say(&mut self, post: Post) {
        self.0.push((post, false));
    }
}

fn question() -> Post {
    let id = Uuid::new_v4();
    Post {
        id,
        question: id,
        issue: Some(12),
        text: "where are you with it?".into(),
        ending: None,
    }
}

fn answer(question: Uuid) -> Post {
    Post {
        id: Uuid::new_v4(),
        question,
        ..self::question()
    }
}

fn closing(question: Uuid) -> Post {
    Post {
        ending: Some(QuestionEnding::Withdrawn),
        ..answer(question)
    }
}

#[test]
fn only_four_kinds_of_words_are_read() {
    let post = question();
    for frame in [
        Frame::Said { post: post.clone() },
        Frame::Heard { id: post.id },
        Frame::Refused { id: post.id },
        Frame::Stopped {},
    ] {
        assert_eq!(Frame::read(&frame.write()), Ok(frame));
    }

    let said = Frame::Said { post: post.clone() }.write();
    let id = post.id.to_string();
    for wrong in [
        String::new(),
        "{}".into(),
        r#"{"frame":"run","command":"ls"}"#.into(),
        format!("{said}{said}"),
        said.replacen('{', r#"{"run":"ls","#, 1),
        said.replace(&id, &Uuid::nil().to_string()),
        said.replace(&id, "../../x"),
    ] {
        assert!(Frame::read(&wrong).is_err(), "{wrong}");
    }
    // Who wrote it, to whom, as what and when is not the sender's to say.
    for field in [
        "author",
        "author_kind",
        "from",
        "to",
        "mentions",
        "owners",
        "topics",
        "at",
    ] {
        let more = said.replacen(r#""post":{"#, &format!(r#""post":{{"{field}":"x","#), 1);
        assert!(more.contains(field));
        assert!(Frame::read(&more).is_err(), "{field}");
    }
}

#[test]
fn a_question_its_answers_and_its_end_are_taken_once() {
    let mut here = Talk::default();
    let asked = question();
    let more = answer(asked.id);
    let end = closing(asked.id);
    for post in [asked, more, end] {
        assert_eq!(here.hear(post.clone()), Ok(Taken::New));
        assert_eq!(here.hear(post), Ok(Taken::Again));
    }
    assert_eq!(here.0.len(), 3);
}

#[test]
fn a_post_never_replaces_another_one() {
    let mut here = Talk::default();
    let (theirs, mine) = (question(), question());
    here.hear(theirs.clone()).unwrap();
    here.say(mine.clone());
    let changed = Post {
        text: "other".into(),
        ..theirs
    };
    // The second one is this computer's own, sent back to it.
    for post in [changed, mine] {
        assert!(here.hear(post).is_err());
    }
    assert_eq!(here.0.len(), 2);
}

#[test]
fn a_post_belongs_to_a_question_of_this_talk() {
    let mut here = Talk::default();
    let mine = question();
    here.say(mine.clone());
    assert!(here.hear(answer(Uuid::new_v4())).is_err());
    assert!(here.hear(closing(Uuid::new_v4())).is_err());
    assert!(here.hear(closing(mine.id)).is_err(), "not theirs to close");
    assert!(here.hear(answer(mine.id)).is_ok());

    let ends = Post {
        ending: Some(QuestionEnding::Resolved),
        ..question()
    };
    assert!(here.hear(ends).is_err());
}

#[test]
fn a_closed_question_stays_closed_and_an_answer_that_crossed_it_is_kept() {
    let mut here = Talk::default();
    let (theirs, mine) = (question(), question());
    here.hear(theirs.clone()).unwrap();
    here.hear(closing(theirs.id)).unwrap();
    assert!(here.hear(closing(theirs.id)).is_err());
    here.say(mine.clone());
    here.say(closing(mine.id));
    assert_eq!(here.hear(answer(mine.id)), Ok(Taken::New));
}

#[test]
fn a_text_has_a_length() {
    let mut here = Talk::default();
    for text in [String::new(), " \n".into(), "あ".repeat(MAX_TEXT_CHARS + 1)] {
        let post = Post { text, ..question() };
        assert!(here.hear(post).is_err());
    }
    let longest = Post {
        text: "あ".repeat(MAX_TEXT_CHARS),
        ..question()
    };
    assert!(here.hear(longest).is_ok());
}

#[test]
fn a_flood_is_refused() {
    let mut here = Talk::default();
    let mut open: Vec<Uuid> = (0..OPEN_FOR_A_PERSON)
        .map(|_| {
            let post = question();
            here.hear(post.clone()).unwrap();
            post.id
        })
        .collect();
    assert!(here.hear(question()).is_err());

    for _ in 0..MOST_REPLIES {
        here.hear(answer(open[0])).unwrap();
    }
    assert!(here.hear(answer(open[0])).is_err());

    // Closing one makes room, but not for ever more on one day.
    for asked in OPEN_FOR_A_PERSON..=MOST_QUESTIONS_IN_A_DAY {
        here.hear(closing(open.remove(0))).unwrap();
        let post = question();
        open.push(post.id);
        let taken = here.hear(post).is_ok();
        assert_eq!(taken, asked < MOST_QUESTIONS_IN_A_DAY, "{asked}");
    }
}
