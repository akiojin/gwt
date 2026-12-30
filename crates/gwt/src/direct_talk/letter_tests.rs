use super::*;

const NOW: u64 = 1_800_000_000;
const REPOSITORY: &str = "R_7";

/// Akio's computer and Mio's.
struct Two {
    here: ComputerKey,
    there: ComputerKey,
}

fn of(account: &str, key: &ComputerKey) -> Other {
    Other {
        account: account.into(),
        computer: key.id(),
    }
}

fn two() -> Two {
    let new = || ComputerKey::generate().unwrap().0;
    Two {
        here: new(),
        there: new(),
    }
}

fn pair<'a>(key: &'a ComputerKey, other: &'a Other) -> Pair<'a> {
    Pair {
        key,
        me: if other.account == "mio" {
            "akio"
        } else {
            "mio"
        },
        other,
        repository: REPOSITORY,
    }
}

fn call() -> Call {
    Call {
        connection_id: Uuid::new_v4(),
        at: NOW,
        sdp: "v=0 192.0.2.7".into(),
    }
}

fn asked(caller: &Pair<'_>) -> Called {
    caller.write_call(call()).unwrap().1
}

#[test]
fn a_call_and_its_answer_arrive() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let (caller, called) = (pair(&here, &there_id), pair(&there, &here_id));
    let call = call();

    let (letter, asked) = caller.write_call(call.clone()).unwrap();
    let read = called.read_call(&letter, &mut SeenConnections::default(), NOW);
    let read = read.unwrap();
    assert_eq!((&read, &read.call), (&asked, &call));

    let (letter, pass) = called.write_answer(&read, "v=0 198.51.100.4").unwrap();
    let answer = caller.read_answer(&asked, &letter).ok().unwrap();
    assert_eq!(answer.sdp, "v=0 198.51.100.4");
    assert!(pass.is(&answer.pass.shown()));
    let (_, other) = called.write_answer(&read, "v=0 198.51.100.4").unwrap();
    for wrong in [other.shown().as_str(), "", &pass.shown()[1..]] {
        assert!(!pass.is(wrong));
    }
}

#[test]
fn a_letter_shows_neither_an_address_nor_its_length() {
    let Two { here, there } = two();
    let there_id = of("mio", &there);
    let caller = pair(&here, &there_id);
    let long = Call {
        sdp: "192.0.2.7 ".repeat(700),
        ..call()
    };
    for call in [call(), long] {
        let (letter, _) = caller.write_call(call).unwrap();
        assert_eq!(letter.len(), LETTER_BYTES);
        assert!(!letter.windows(9).any(|bytes| bytes == b"192.0.2.7"));
    }
    let (answer, _) = caller.write_answer(&asked(&caller), "").unwrap();
    assert_eq!(answer.len(), LETTER_BYTES);
}

#[test]
fn a_letter_that_is_too_long_is_not_written() {
    let Two { here, there } = two();
    let there_id = of("mio", &there);
    let caller = pair(&here, &there_id);
    let asked = asked(&caller);
    let fits = "x".repeat(TEXT_BYTES - LENGTH_BYTES - KEY_BYTES);
    assert!(caller.write_answer(&asked, &fits).is_ok());
    let refused = caller.write_answer(&asked, &format!("{fits}x")).err();
    assert_eq!(refused, Some(LetterError::Unavailable));
}

#[test]
fn a_call_is_read_only_by_its_computer_in_its_project_and_from_its_caller() {
    let Two { here, there } = two();
    let other = ComputerKey::generate().unwrap().0;
    let (here_id, there_id, other_id) = (of("akio", &here), of("mio", &there), of("akio", &other));
    let (letter, _) = pair(&here, &there_id).write_call(call()).unwrap();
    let read = |pair: Pair<'_>| pair.read_call(&letter, &mut SeenConnections::default(), NOW);

    assert!(read(pair(&there, &here_id)).is_ok());
    // Not for this computer, not from that one, and not back to the caller.
    assert_eq!(read(pair(&other, &here_id)), Err(LetterError::Broken));
    assert_eq!(read(pair(&there, &other_id)), Err(LetterError::Broken));
    assert_eq!(read(pair(&here, &there_id)), Err(LetterError::Broken));
    let elsewhere = Pair {
        repository: "R_8",
        ..pair(&there, &here_id)
    };
    assert_eq!(read(elsewhere), Err(LetterError::Broken));
}

/// Keys are public, so somebody can introduce the key of another person as
/// their own. Nothing opens under that name, in either direction.
#[test]
fn a_letter_opens_only_under_the_accounts_of_its_two_people() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("Akio", &here), of("mio", &there));
    let as_bea = of("bea", &here);
    let (letter, asked) = pair(&here, &there_id).write_call(call()).unwrap();
    let read = |pair: Pair<'_>| pair.read_call(&letter, &mut SeenConnections::default(), NOW);
    let mio = pair(&there, &here_id);
    assert_eq!(read(pair(&there, &as_bea)), Err(LetterError::Broken));
    let another_me = Pair {
        me: "bea",
        ..pair(&there, &here_id)
    };
    assert_eq!(read(another_me), Err(LetterError::Broken));
    assert!(read(pair(&there, &here_id)).is_ok(), "GitHub ignores case");

    let (to_bea, _) = pair(&there, &as_bea).write_answer(&asked, "v=0").unwrap();
    let read = pair(&here, &there_id).read_answer(&asked, &to_bea).err();
    assert_eq!(read, Some(LetterError::Broken));
    let (answer, _) = mio.write_answer(&asked, "v=0").unwrap();
    assert!(pair(&here, &there_id).read_answer(&asked, &answer).is_ok());
}

#[test]
fn a_call_counts_once_and_only_for_a_short_time() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let called = pair(&there, &here_id);
    let (letter, _) = pair(&here, &there_id).write_call(call()).unwrap();
    let mut seen = SeenConnections::default();

    for now in [NOW - OFFER_WINDOW_SECS - 1, NOW + OFFER_WINDOW_SECS + 1] {
        assert_eq!(
            called.read_call(&letter, &mut seen, now),
            Err(LetterError::Expired)
        );
    }
    let late = NOW + OFFER_WINDOW_SECS;
    assert!(called.read_call(&letter, &mut seen, late).is_ok());
    assert_eq!(
        called.read_call(&letter, &mut seen, late),
        Err(LetterError::Replayed)
    );
}

#[test]
fn an_answer_belongs_to_one_call() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let (caller, called) = (pair(&here, &there_id), pair(&there, &here_id));
    let (letter, asked) = caller.write_call(call()).unwrap();
    let (answer, _) = called.write_answer(&asked, "v=0").unwrap();

    // Also not to the same words in another letter.
    let (_, again) = caller.write_call(asked.call.clone()).unwrap();
    for other in [super::tests::asked(&caller), again] {
        let read = caller.read_answer(&other, &answer).err();
        assert_eq!(read, Some(LetterError::Broken));
    }
    // A call is no answer, and an answer is no call.
    let read = called.read_answer(&asked, &letter).err();
    assert_eq!(read, Some(LetterError::Broken));
    assert_eq!(
        caller.read_call(&answer, &mut SeenConnections::default(), NOW),
        Err(LetterError::Broken)
    );
}

/// Whoever has the key of the called computer can write a call in the name of
/// its friend, but cannot read what the called computer answers to it.
#[test]
fn a_thief_of_the_called_key_does_not_get_the_pass() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let called = pair(&there, &here_id);
    let (_, asked) = pair(&here, &there_id).write_call(call()).unwrap();
    let (answer, _) = called.write_answer(&asked, "v=0").unwrap();
    // The thief knows `there` and everything in the call.
    let read = called.read_answer(&asked, &answer).err();
    assert_eq!(read, Some(LetterError::Broken));
    let as_itself = pair(&there, &there_id).read_answer(&asked, &answer).err();
    assert_eq!(as_itself, Some(LetterError::Broken));
}

#[test]
fn what_is_no_letter_is_refused() {
    let Two { here, there } = two();
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let called = pair(&there, &here_id);
    let read = |letter: &[u8]| called.read_call(letter, &mut SeenConnections::default(), NOW);
    assert_eq!(read(&[]), Err(LetterError::Broken));
    assert_eq!(read(&[0; LETTER_BYTES]), Err(LetterError::Broken));

    // Properly sealed by the other computer, but not a call.
    let caller = pair(&here, &there_id);
    let nil = Call {
        connection_id: Uuid::nil(),
        ..call()
    };
    let more = serde_json::json!({
        "connection_id": Uuid::new_v4(), "at": NOW, "sdp": "v=0", "run": "ls"
    });
    for text in [
        b"{}".to_vec(),
        serde_json::to_vec(&nil).unwrap(),
        more.to_string().into_bytes(),
    ] {
        let letter = caller.write(CALL, None, &text).unwrap();
        assert_eq!(read(&letter), Err(LetterError::Broken));
    }
    let mut lies = vec![0; TEXT_BYTES];
    lies[..LENGTH_BYTES].copy_from_slice(&u16::MAX.to_be_bytes());
    let purpose = caller.purpose(CALL, ["akio", "mio"], None);
    let letter = here.seal(&there_id.computer, &purpose, &lies).unwrap();
    assert_eq!(read(&letter), Err(LetterError::Broken));
}
