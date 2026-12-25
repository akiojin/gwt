use super::*;
use serde_json::json;

fn machine(name: &str) -> MachineId {
    MachineId::try_from(name.to_string()).unwrap()
}

fn by(name: &str, role: Role) -> Actor {
    Actor {
        person: format!("owner-of-{name}"),
        machine: machine(name),
        role,
        name: name.into(),
    }
}

fn pm(name: &str) -> Actor {
    by(name, Role::Pm)
}

fn at(seconds: i64) -> UtcTimestamp {
    UtcTimestamp::from_unix_seconds(seconds).unwrap()
}

fn deliver(records: &[Record], order: &[usize]) -> Copies {
    let mut copies = Copies::default();
    for index in order {
        let record = records[*index].clone();
        copies.merge(&record.holder.clone(), record).unwrap();
    }
    copies
}

/// Every order of `0..n`, so convergence is checked, not sampled.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![vec![]];
    }
    orders(n - 1)
        .into_iter()
        .flat_map(|order| {
            (0..n).map(move |position| {
                let mut order = order.clone();
                order.insert(position, n - 1);
                order
            })
        })
        .collect()
}

#[test]
fn copies_agree_whatever_order_loss_or_repetition() {
    // a creates and hands over to b; meanwhile c takes over the first version.
    let mut a = Copies::default();
    let first = a.create("x", json!(1), pm("a"), at(1)).unwrap();
    let mut c = a.clone();
    let taken = c.take_over("x", by("c", Role::Person), at(2)).unwrap();
    let offered = a.offer("x", machine("b"), pm("a"), at(3)).unwrap();
    let answer = a.answer("x", &machine("b"), true).unwrap();
    let released = a.answered(&answer, pm("a"), at(4)).unwrap();
    let mut b = a.clone();
    let begun = b.begin("x", pm("b"), at(5)).unwrap();
    let written = b.write("x", json!(2), pm("b"), at(6)).unwrap();

    let records = [first, taken, offered, released, begun, written];
    let expected = deliver(&records, &[0, 1, 2, 3, 4, 5]);
    assert_eq!(expected.current("x").unwrap().body, json!(2));
    for order in orders(records.len()) {
        let copies = deliver(&records, &order);
        assert_eq!(copies, expected, "{order:?}");
        // Repeating everything changes nothing.
        let mut again = copies.clone();
        for index in &order {
            let record = records[*index].clone();
            assert_ne!(
                again.merge(&record.holder.clone(), record),
                Err(Refusal::TwoWriters)
            );
        }
        assert_eq!(again, expected);
    }
    // The last record of each holder is enough.
    assert_eq!(deliver(&records, &[5, 1, 3]), expected);
    // The agreed hand-off won; the takeover's work is still shown.
    assert_eq!(expected.holder("x"), Some(&machine("b")));
    let stranded: Vec<_> = expected
        .stranded("x")
        .iter()
        .map(|record| record.holder.clone())
        .collect();
    assert_eq!(stranded, [machine("c")]);
}

#[test]
fn a_hand_off_needs_the_recipients_answer_and_then_stops_the_old_holder() {
    let mut copies = Copies::default();
    copies.create("x", json!("draft"), pm("a"), at(1)).unwrap();
    copies.offer("x", machine("b"), pm("a"), at(2)).unwrap();
    assert_eq!(copies.holder("x"), Some(&machine("a")));
    assert_eq!(copies.begin("x", pm("b"), at(3)), Err(Refusal::NotOffered));
    assert_eq!(
        copies.answer("x", &machine("c"), true),
        Err(Refusal::NotOffered)
    );
    // The holder keeps working until the answer arrives, and can withdraw.
    copies.write("x", json!("more"), pm("a"), at(4)).unwrap();
    let stale = copies.answer("x", &machine("b"), true).unwrap();
    copies.withdraw("x", pm("a"), at(5)).unwrap();
    assert_eq!(
        copies.answered(&stale, pm("a"), at(6)),
        Err(Refusal::NotOffered)
    );
    copies.offer("x", machine("b"), pm("a"), at(7)).unwrap();
    assert_eq!(
        copies.answered(&stale, pm("a"), at(8)),
        Err(Refusal::NotOffered),
        "an answer to an earlier offer does not close a later one"
    );
    let declined = copies.answer("x", &machine("b"), false).unwrap();
    copies.answered(&declined, pm("a"), at(9)).unwrap();
    assert_eq!(copies.holder("x"), Some(&machine("a")));

    copies.offer("x", machine("b"), pm("a"), at(10)).unwrap();
    let accepted = copies.answer("x", &machine("b"), true).unwrap();
    copies.answered(&accepted, pm("a"), at(11)).unwrap();
    assert_eq!(copies.holder("x"), Some(&machine("b")));
    assert_eq!(
        copies.write("x", json!("late"), pm("a"), at(12)),
        Err(Refusal::NotHolder {
            holder: machine("b")
        })
    );
    copies.begin("x", pm("b"), at(13)).unwrap();
    assert_eq!(copies.current("x").unwrap().body, json!("more"));
    assert!(copies.stranded("x").is_empty());

    // A write forced past the release reaches the others, but never wins.
    let mut late = accepted_release(&copies);
    late.version.seq += 1;
    late.standing = Standing::Held;
    late.body = json!("late");
    assert_eq!(copies.merge(&machine("a"), late), Ok(Merged::Stranded));
    assert_eq!(copies.current("x").unwrap().body, json!("more"));
}

fn accepted_release(copies: &Copies) -> Record {
    copies.items["x"]
        .iter()
        .find(|record| matches!(record.standing, Standing::Released { .. }))
        .unwrap()
        .clone()
}

#[test]
fn work_missed_by_a_takeover_waits_until_somebody_settles_it() {
    let mut away = Copies::default();
    away.create("x", json!("plan"), pm("a"), at(1)).unwrap();
    let mut here = away.clone();
    assert_eq!(
        here.take_over("x", pm("b"), at(2)),
        Err(Refusal::PersonRequired)
    );
    assert_eq!(
        here.take_over("x", by("a", Role::Person), at(2)),
        Err(Refusal::AlreadyHolder)
    );
    here.take_over("x", by("b", Role::Person), at(2)).unwrap();
    assert!(here.stranded("x").is_empty());

    let offline = away
        .write("x", json!("done offline"), pm("a"), at(3))
        .unwrap();
    assert_eq!(
        here.merge(&machine("a"), offline.clone()),
        Ok(Merged::Stranded)
    );
    assert_eq!(here.current("x").unwrap().body, json!("plan"));
    assert_eq!(here.stranded("x"), [&offline]);

    // The old holder learns it was replaced and sees its own work waiting too.
    let taken = here.current("x").unwrap().clone();
    assert_eq!(away.merge(&machine("b"), taken), Ok(Merged::Current));
    assert_eq!(away.stranded("x"), [&offline]);
    assert!(away.write("x", json!(0), pm("a"), at(4)).is_err());

    let settled = here
        .settle("x", json!("plan, done offline"), pm("b"), at(5))
        .unwrap();
    assert!(here.stranded("x").is_empty());
    away.merge(&machine("b"), settled).unwrap();
    assert!(away.stranded("x").is_empty());
    assert_eq!(away, here);
}

#[test]
fn a_record_is_taken_only_from_its_holder_and_only_once_per_version() {
    let mut copies = Copies::default();
    let record = copies.create("x", json!(1), pm("a"), at(1)).unwrap();
    assert_eq!(
        copies.merge(&machine("b"), record.clone()),
        Err(Refusal::WrongSender)
    );
    // A cloned machine writes with the same identity.
    let mut twin = record.clone();
    twin.body = json!(2);
    assert_eq!(copies.merge(&machine("a"), twin), Err(Refusal::TwoWriters));
    let broken = [
        Record {
            version: Version { term: 2, seq: 1 },
            ..record.clone()
        },
        Record {
            version: Version { term: 1, seq: 0 },
            ..record.clone()
        },
        Record {
            version: Version { term: 3, seq: 1 },
            basis: Basis::Accepted,
            lineage: vec![record.step()],
            ..record.clone()
        },
        Record {
            standing: Standing::Released { to: machine("a") },
            ..record.clone()
        },
    ];
    for record in broken {
        assert_eq!(copies.merge(&machine("a"), record), Err(Refusal::Malformed));
    }
    assert_eq!(copies.current("x"), Some(&record));
    for id in ["", "../x", "A", "a b", "-a"] {
        assert!(MachineId::try_from(id.to_string()).is_err(), "{id:?}");
    }
}

#[test]
fn a_grant_moves_an_item_and_completes_a_hand_off() {
    let grant = |copies: &mut Copies, name: &str, seconds| {
        copies.granted("x", "claim", json!(name), pm(name), at(seconds))
    };
    let mut copies = Copies::default();
    assert_eq!(grant(&mut copies, "b", 1), Err(Refusal::UnknownItem));
    copies.create("x", json!("a"), pm("a"), at(1)).unwrap();
    assert_eq!(grant(&mut copies, "a", 2), Err(Refusal::AlreadyHolder));
    let mut offline = copies.clone();

    let granted = grant(&mut copies, "b", 3).unwrap();
    assert!(matches!(granted.basis, Basis::Granted { .. }));
    assert_eq!(copies.holder("x"), Some(&machine("b")));
    // The last holder still says what the grant had not seen, and only that.
    assert_eq!(copies.still_said_by(&machine("a")).count(), 0);
    let late = offline.write("x", json!("late"), pm("a"), at(4)).unwrap();
    copies.merge(&machine("a"), late.clone()).unwrap();
    assert_eq!(
        copies.still_said_by(&machine("a")).collect::<Vec<_>>(),
        [&late]
    );

    copies.offer("x", machine("c"), pm("b"), at(5)).unwrap();
    let answer = copies.answer("x", &machine("c"), true).unwrap();
    copies.answered(&answer, pm("b"), at(6)).unwrap();
    // Released to c, so c completes the agreement; anybody else starts anew.
    let agreed = grant(&mut copies.clone(), "c", 7).unwrap();
    assert_eq!(agreed.basis, Basis::Accepted);
    let again = grant(&mut copies, "b", 7).unwrap();
    assert!(matches!(again.basis, Basis::Granted { .. }));
    assert_eq!(copies.holder("x"), Some(&machine("b")));
}
