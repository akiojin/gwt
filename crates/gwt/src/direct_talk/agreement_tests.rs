use gwt_core::test_support::ScopedGwtHome;

use super::*;
use crate::direct_talk::seal::ComputerKey;

const REPOSITORY: &str = "R_7";

struct Sota {
    _home_dir: tempfile::TempDir,
    _home: ScopedGwtHome,
    project: tempfile::TempDir,
}

fn now() -> UtcTimestamp {
    UtcTimestamp::now()
}

fn computer_of(account: &str) -> Introduction {
    Introduction {
        version: Introduction::VERSION,
        repository: REPOSITORY.into(),
        account: account.into(),
        computer: ComputerKey::generate().unwrap().0.id().into(),
        name: "laptop".into(),
        gone: false,
    }
}

fn id(introduction: &Introduction) -> ComputerId {
    introduction.computer.clone().try_into().unwrap()
}

fn other(introduction: &Introduction) -> Other {
    Other {
        account: introduction.account.clone(),
        computer: id(introduction),
    }
}

impl Sota {
    /// Sota agreed that the PMs may talk, and not more.
    fn new() -> Self {
        let home_dir = tempfile::tempdir().unwrap();
        let sota = Self {
            _home: ScopedGwtHome::set(home_dir.path()),
            _home_dir: home_dir,
            project: tempfile::tempdir().unwrap(),
        };
        questions::set_person(sota.root(), "mio", true).unwrap();
        sota
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    /// `author` wrote `introduction` on GitHub.
    fn reads(&self, author: &str, introduction: &Introduction) {
        introduced(self.root(), REPOSITORY, author, introduction, "DC_1", now()).unwrap();
    }

    fn agrees(&self, introduction: &Introduction) -> io::Result<()> {
        let account = &introduction.account;
        agree(self.root(), account, &id(introduction), now(), now())
    }

    fn connects(&self, introduction: &Introduction) {
        self.reads(&introduction.account, introduction);
        self.agrees(introduction).unwrap();
    }

    fn wants(&self, account: &str, wanted: bool) -> io::Result<()> {
        set_wanted(self.root(), account, wanted, now())
    }

    fn talks_with(&self, introduction: &Introduction) -> bool {
        may_talk(self.root(), &other(introduction), now()).is_ok()
    }
}

#[test]
fn nobody_is_connected_before_the_person_presses() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    assert!(!sota.talks_with(&mio));
    assert!(sota.agrees(&mio).is_err(), "nobody introduced it");
    sota.reads("Mio", &mio);
    assert!(!sota.talks_with(&mio));
    assert_eq!(person(sota.root(), "Mio").unwrap().new.len(), 1);

    sota.agrees(&mio).unwrap();
    assert!(sota.talks_with(&mio));
    assert!(!sota.talks_with(&computer_of("Mio")), "another computer");
    let as_rin = Introduction {
        account: "rin".into(),
        ..mio.clone()
    };
    assert!(!sota.talks_with(&as_rin));
    assert_eq!(computers(sota.root(), now()).unwrap(), [other(&mio)]);
}

#[test]
fn the_first_computer_of_somebody_the_person_asked_for_needs_no_second_press() {
    let sota = Sota::new();
    sota.wants("mio", true).unwrap();
    let (first, second) = (computer_of("Mio"), computer_of("Mio"));
    sota.reads("Mio", &first);
    assert!(sota.talks_with(&first));
    sota.reads("Mio", &second);
    assert!(!sota.talks_with(&second));
    sota.agrees(&second).unwrap();
    assert!(sota.talks_with(&second));
}

#[test]
fn an_introduction_counts_only_from_the_account_and_repository_it_names() {
    let sota = Sota::new();
    sota.wants("mio", true).unwrap();
    let mio = computer_of("Mio");
    sota.reads("rin", &mio);
    sota.reads("mio[bot]", &mio);
    sota.reads("mio[bot]", &computer_of("mio[bot]"));
    for wrong in [
        Introduction {
            repository: "R_8".into(),
            ..mio.clone()
        },
        Introduction {
            version: 2,
            ..mio.clone()
        },
        Introduction {
            computer: "abc".into(),
            ..mio.clone()
        },
    ] {
        sota.reads("Mio", &wrong);
    }
    let person = person(sota.root(), "mio").unwrap();
    assert_eq!((person.computers.len(), person.new.len()), (0, 0));
}

#[test]
fn every_stop_counts_at_once() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    let root = sota.root();
    sota.connects(&mio);

    questions::set_stopped(root, true).unwrap();
    assert!(!sota.talks_with(&mio));
    questions::set_stopped(root, false).unwrap();
    assert!(sota.talks_with(&mio));

    questions::set_all_stopped(true).unwrap();
    assert!(!sota.talks_with(&mio));
    questions::set_all_stopped(false).unwrap();

    questions::set_person(root, "mio", false).unwrap();
    assert!(!sota.talks_with(&mio));
    questions::set_person(root, "mio", true).unwrap();
    assert!(sota.talks_with(&mio));

    sota.wants("mio", false).unwrap();
    assert!(!sota.talks_with(&mio));
    sota.wants("mio", true).unwrap();
    assert!(!sota.talks_with(&mio), "each computer needs a new word");
    sota.agrees(&mio).unwrap();
    assert!(sota.talks_with(&mio));
}

#[test]
fn a_computer_that_was_taken_back_never_counts_again() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    sota.connects(&mio);
    let gone = Introduction {
        gone: true,
        ..mio.clone()
    };
    sota.reads("rin", &gone);
    assert!(sota.talks_with(&mio), "not hers to take back");
    sota.reads("Mio", &gone);
    assert!(!sota.talks_with(&mio));

    sota.reads("Mio", &mio);
    assert!(sota.agrees(&mio).is_err());
    assert!(!sota.talks_with(&mio));
    let offered = computer_of("Mio");
    sota.reads("Mio", &offered);
    let taken_back = Introduction {
        gone: true,
        ..offered.clone()
    };
    sota.reads("Mio", &taken_back);
    assert!(sota.agrees(&offered).is_err());
    // A new one is not taken without a question after that.
    let new = computer_of("Mio");
    sota.reads("Mio", &new);
    assert!(!sota.talks_with(&new));
}

#[test]
fn a_computer_that_was_away_for_long_does_not_count() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    let after = |days| now() + time::Duration::days(days);
    sota.connects(&mio);
    let talks = |at| may_talk(sota.root(), &other(&mio), at).is_ok();
    assert!(talks(after(UNUSED_DAYS - 1)));
    assert!(!talks(after(UNUSED_DAYS + 1)));
    used(sota.root(), &other(&mio), after(UNUSED_DAYS - 1)).unwrap();
    assert!(talks(after(UNUSED_DAYS + 1)));
}

#[test]
fn the_computer_that_was_there_last_is_asked() {
    let sota = Sota::new();
    let (first, second) = (computer_of("mio"), computer_of("mio"));
    sota.connects(&first);
    sota.connects(&second);
    let later = now() + time::Duration::minutes(1);
    used(sota.root(), &other(&first), later).unwrap();
    let asked = super::computer_of(sota.root(), "mio", now()).unwrap();
    assert_eq!(asked, Some(other(&first)));
    questions::set_person(sota.root(), "mio", false).unwrap();
    assert!(super::computer_of(sota.root(), "mio", now()).is_err());
}

#[test]
fn the_computers_of_this_person_are_only_listed() {
    let sota = Sota::new();
    crate::request_task_sharing::people::remember_me(sota.root(), "sota");
    let (one, lost) = (computer_of("Sota"), computer_of("Sota"));
    sota.reads("Sota", &one);
    sota.reads("Sota", &lost);
    sota.reads("Sota", &lost);
    sota.reads(
        "Sota",
        &Introduction {
            gone: true,
            ..lost.clone()
        },
    );
    sota.reads("Sota", &lost);
    let (own, gone) = own(sota.root()).unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!((own[0].id, gone), (id(&one), vec![id(&lost)]));
    assert!(everybody(sota.root()).unwrap().is_empty());
}

#[test]
fn what_cannot_be_read_is_a_no() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    sota.connects(&mio);
    for torn in ["", "{}", r#"{"schema_version":2,"people":{}}"#] {
        std::fs::write(path(sota.root()), torn).unwrap();
        let answer = may_talk(sota.root(), &other(&mio), now());
        assert!(matches!(answer, Err(No::Unknown(_))), "{torn}");
        assert!(computers(sota.root(), now()).is_err());
    }
}

#[test]
fn only_a_few_people_and_computers_are_connected() {
    let sota = Sota::new();
    for _ in 0..MOST_COMPUTERS {
        sota.connects(&computer_of("Mio"));
    }
    let more = computer_of("Mio");
    sota.reads("Mio", &more);
    assert!(sota.agrees(&more).is_err());
    for _ in 0..20 {
        sota.reads("Mio", &computer_of("Mio"));
    }
    let new = person(sota.root(), "Mio").unwrap().new;
    assert_eq!(new.len(), MOST_COMPUTERS);

    for n in 1..MOST_PEOPLE {
        sota.wants(&format!("person-{n}"), true).unwrap();
    }
    assert!(sota.wants("one-more", true).is_err());
    sota.wants("person-1", false).unwrap();
    sota.wants("one-more", true).unwrap();
}

#[test]
fn the_key_of_this_computer_belongs_to_nobody_else() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    sota.wants("mio", true).unwrap();
    this_is(sota.root(), id(&mio)).unwrap();
    sota.reads("Mio", &mio);
    assert!(sota.agrees(&mio).is_err());
    assert!(!sota.talks_with(&mio));
}

/// The person can end it while their yes from before still waits to be read.
#[test]
fn a_yes_from_before_the_end_counts_for_nothing() {
    let sota = Sota::new();
    let (first, second) = (computer_of("Mio"), computer_of("Mio"));
    sota.connects(&first);
    sota.reads("Mio", &second);
    let before = now();
    std::thread::sleep(std::time::Duration::from_millis(2));
    sota.wants("mio", false).unwrap();
    for computer in [&first, &second] {
        let ended = person(sota.root(), "mio").unwrap().new[0].used_at;
        for said_at in [before, ended] {
            agree(sota.root(), "Mio", &id(computer), said_at, now()).unwrap();
            assert!(!sota.talks_with(computer));
        }
    }
    assert!(!person(sota.root(), "mio").unwrap().wanted);
    sota.agrees(&second).unwrap();
    assert!(sota.talks_with(&second));
}

/// What the person wanted to stay off GitHub does not go there by itself.
#[test]
fn a_question_does_not_turn_to_github_once_there_was_a_computer() {
    let sota = Sota::new();
    let mio = computer_of("Mio");
    let to = |now| super::computer_of(sota.root(), "mio", now);
    sota.wants("mio", true).unwrap();
    assert_eq!(to(now()).unwrap(), None, "nobody was there yet");
    sota.reads("Mio", &mio);
    assert!(to(now()).unwrap().is_some());

    let later = now() + time::Duration::days(UNUSED_DAYS + 1);
    assert!(to(later).is_err());
    agree(sota.root(), "mio", &id(&mio), later, later).unwrap();
    assert!(to(later).unwrap().is_some(), "agreed to again");

    take_back(sota.root(), "mio", &id(&mio)).unwrap();
    assert!(to(now()).is_err());
    let new = computer_of("Mio");
    sota.connects(&new);
    assert!(to(now()).unwrap().is_some());
    take_back(sota.root(), "mio", &id(&new)).unwrap();
    sota.wants("mio", false).unwrap();
    assert_eq!(to(now()).unwrap(), None, "the person went back to GitHub");
}

#[test]
fn the_number_is_long_and_belongs_to_the_key() {
    let (one, other) = (id(&computer_of("a")), id(&computer_of("a")));
    let digits: Vec<_> = number(&one).split(' ').map(str::len).collect();
    assert_eq!(digits, [5; 4]);
    assert_eq!(number(&one), number(&one));
    assert_ne!(number(&one), number(&other));
}
