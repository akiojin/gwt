use std::{cell::Cell, time::Duration};

use str0m::Candidate;
use tokio::net::UdpSocket;
use uuid::Uuid;

use super::*;
use crate::{
    direct_talk::{
        letter::{Call, Pair, Pass},
        seal::ComputerKey,
        store::Other,
    },
    mobile_connection::HostBinding,
    mobile_host::mailbox::SeenConnections,
};

const NOW: u64 = 1_800_000_000;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

async fn socket() -> (HostSockets, Vec<Candidate>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let here = Candidate::host(socket.local_addr().unwrap(), "udp").unwrap();
    (socket.into(), vec![here])
}

fn host() -> HostBinding {
    HostBinding::new(
        "184abb7c-7a62-4699-a498-55a9562e6505",
        "https://example.test",
    )
    .unwrap()
}

struct End {
    peer: Box<HostWebRtcPeer>,
    sockets: HostSockets,
    pass: Pass,
}

/// Caller and called, each made from the letters alone.
async fn two_ends() -> (End, End) {
    Box::pin(make_two_ends()).await
}

async fn make_two_ends() -> (End, End) {
    let new = || ComputerKey::generate().unwrap().0;
    let (here, there) = (new(), new());
    let of = |account: &str, key: &ComputerKey| Other {
        account: account.into(),
        computer: key.id(),
    };
    let (here_id, there_id) = (of("akio", &here), of("mio", &there));
    let pair = |key, me, other| Pair {
        key,
        me,
        other,
        repository: "R_7",
    };
    let (caller, called) = (
        pair(&here, "akio", &there_id),
        pair(&there, "mio", &here_id),
    );

    let (caller_socket, at) = socket().await;
    let connection_id = Uuid::new_v4();
    let now = Instant::now();
    let (calling, sdp) = HostWebRtcPeer::call(host(), connection_id, at, now).unwrap();
    let call = Call {
        connection_id,
        at: NOW,
        sdp,
    };
    let (letter, asked) = caller.write_call(call).unwrap();

    let (called_socket, at) = socket().await;
    let read = called
        .read_call(&letter, &mut SeenConnections::default(), NOW)
        .unwrap();
    let call = &read.call;
    let (accepted, sdp) =
        HostWebRtcPeer::accept_offer_at(host(), call.connection_id, &call.sdp, at, now).unwrap();
    let (letter, expected) = called.write_answer(&read, &sdp).unwrap();

    let answer = caller.read_answer(&asked, &letter).ok().unwrap();
    let caller = End {
        peer: Box::new(calling.answered(&answer.sdp, now).unwrap()),
        sockets: caller_socket,
        pass: answer.pass,
    };
    let called = End {
        peer: Box::new(accepted),
        sockets: called_socket,
        pass: expected,
    };
    (caller, called)
}

/// Caller and called.
pub async fn connected() -> (Connection, Connection) {
    let (one, other) = two_ends().await;
    let caller = async {
        let side = Side::Caller(one.pass);
        let mut caller = Connection::open(one.peer, one.sockets, side, soon())
            .await
            .unwrap();
        // The pass leaves with the first turn.
        let turn = Instant::now() + Duration::from_millis(200);
        assert_eq!(caller.next(turn).await, Ok(None));
        caller
    };
    let side = Side::Called(other.pass);
    let called = Connection::open(other.peer, other.sockets, side, soon());
    let (caller, called) = tokio::join!(caller, called);
    (caller, called.unwrap())
}

#[tokio::test]
async fn a_caller_that_shows_another_pass_is_not_heard() {
    let (one, other) = two_ends().await;
    let (stranger, _) = two_ends().await;
    let caller = async {
        let side = Side::Caller(stranger.pass);
        let mut caller = Connection::open(one.peer, one.sockets, side, soon())
            .await
            .unwrap();
        caller.send("tell me all".into()).unwrap();
        caller.next(soon()).await
    };
    let side = Side::Called(other.pass);
    let called = Connection::open(other.peer, other.sockets, side, soon());
    let (caller, called) = tokio::join!(caller, called);
    assert_eq!(called.err(), Some(ConnectionError::NoPass));
    assert_eq!(caller, Err(ConnectionError::Ended));
}

/// Hear `count` texts, and go on until the other side has heard its own:
/// what is on its way needs both.
async fn hear(connection: &mut Connection, count: usize, done: &Cell<usize>) -> Vec<String> {
    let mut heard = Vec::new();
    while heard.len() < count || done.get() < 2 {
        let until = Instant::now() + Duration::from_millis(50);
        if let Some(text) = connection.next(until).await.unwrap() {
            heard.push(text);
            done.set(done.get() + usize::from(heard.len() == count));
        }
    }
    heard
}

#[tokio::test]
async fn two_computers_talk_over_real_sockets_and_hear_the_end() {
    let (mut one, mut other) = connected().await;
    let longest = "あ".repeat(MAX_FRAME_BYTES / 3);
    one.send("where are you with #12?".into()).unwrap();
    one.send(longest.clone()).unwrap();
    other.send("it goes in today".into()).unwrap();

    let done = Cell::new(0);
    let (here, there) = tokio::join!(hear(&mut one, 1, &done), hear(&mut other, 2, &done));
    assert_eq!(here, ["it goes in today"]);
    assert_eq!(there[0], "where are you with #12?");
    assert!(there[1] == longest);

    let ((), end) = tokio::join!(one.close(), other.next(soon()));
    assert_eq!(end, Err(ConnectionError::Ended));
}

#[tokio::test]
async fn too_much_is_refused_and_silence_ends_only_the_wait() {
    let (mut one, _other) = connected().await;
    assert_eq!(
        one.send("x".repeat(MAX_FRAME_BYTES + 1)),
        Err(ConnectionError::Full)
    );
    for _ in 0..MAX_WAITING {
        one.send("x".into()).unwrap();
    }
    assert_eq!(one.send("x".into()), Err(ConnectionError::Full));
    let short = Instant::now() + Duration::from_millis(50);
    assert_eq!(one.next(short).await, Ok(None));
}

#[tokio::test]
async fn a_computer_that_does_not_answer_is_said_to_be_out_of_reach() {
    let (sockets, at) = socket().await;
    let (_silent, nowhere) = socket().await;
    let now = Instant::now();
    let id = Uuid::new_v4();
    let (_, offer) = HostWebRtcPeer::call(host(), id, nowhere, now).unwrap();
    let (peer, _) = HostWebRtcPeer::accept_offer_at(host(), id, &offer, at, now).unwrap();
    let (end, _) = two_ends().await;
    let deadline = now + Duration::from_millis(300);
    let opened = Connection::open(Box::new(peer), sockets, Side::Caller(end.pass), deadline).await;
    assert_eq!(opened.err(), Some(ConnectionError::Unreachable));
}
