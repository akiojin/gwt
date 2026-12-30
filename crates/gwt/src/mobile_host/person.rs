//! Whether the person at a paired phone gave an answer themselves (Issue
//! #6476). It joins the check of one answer ([`crate::mobile_presence`]) with
//! the phones this computer lets answer so, and with how often they may try.
//!
//! Nothing here decides which question a phone may answer, or records one.

use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock},
    time::{Duration, Instant},
};

use super::passkeys;
use crate::{
    mobile_connection::{DeviceRecord, MobileAuthorization},
    mobile_coordinator::storage::LockedDirectory,
    mobile_presence::{Answering, Assertion, NotThem, Passkey, Presence},
};

/// How often one phone may have something signed, also after it reconnects.
const TRIES: usize = 5;
const TRIES_WITHIN: Duration = Duration::from_secs(60);
/// How long a phone waits after the person said no to its passkey.
const AFTER_NO: Duration = Duration::from_secs(60);

/// What a phone shall unlock, and with which passkey. All in Base64url.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToSign {
    pub challenge: String,
    pub passkey: String,
}

/// A passkey that works and waits for the person at this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub device_id: String,
    /// The phone's name as this computer keeps it.
    pub name: String,
    /// Shown on both, so that the person allows the phone they hold.
    pub check_code: String,
    /// The phone has another one already, which this takes the place of.
    pub replaces: bool,
    passkey: Passkey,
}

/// Why it does not go on. The phone's page has the words for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PersonRefusal {
    #[error("Answer this one on your computer.")]
    NoPasskey,
    #[error("That was too often. Try again in a minute.")]
    TooOften,
    #[error("Your phone could not show that it is you. Answer this one on your computer.")]
    NotThem,
}

/// What one phone is in the middle of.
#[derive(Default)]
struct Seat {
    presence: Presence,
    offered: Option<Passkey>,
    tries: VecDeque<Instant>,
    no_until: Option<Instant>,
}

impl Seat {
    fn try_again(&mut self, now: Instant) -> Result<(), PersonRefusal> {
        while self
            .tries
            .front()
            .is_some_and(|then| now.duration_since(*then) >= TRIES_WITHIN)
        {
            self.tries.pop_front();
        }
        if self.tries.len() >= TRIES {
            return Err(PersonRefusal::TooOften);
        }
        self.tries.push_back(now);
        Ok(())
    }

    fn forget_waiting(&mut self) {
        self.presence = Presence::default();
        self.offered = None;
    }
}

pub struct PersonCheck {
    store: Arc<LockedDirectory>,
    authorization: Arc<RwLock<MobileAuthorization>>,
    /// Where the phone's page is, from this computer's own settings.
    origin: String,
    /// By device ID, for as long as gwt runs.
    seats: Mutex<HashMap<String, Seat>>,
    /// One window at a time asks about a passkey.
    window: Mutex<()>,
}

impl PersonCheck {
    pub(super) fn new(
        store: Arc<LockedDirectory>,
        authorization: Arc<RwLock<MobileAuthorization>>,
        origin: &str,
    ) -> Self {
        Self {
            store,
            authorization,
            origin: origin.trim_end_matches('/').to_owned(),
            seats: Mutex::default(),
            window: Mutex::default(),
        }
    }

    fn seats(&self) -> MutexGuard<'_, HashMap<String, Seat>> {
        self.seats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with_device<T>(
        &self,
        id: &str,
        read: impl FnOnce(&[&DeviceRecord], &DeviceRecord) -> T,
    ) -> Option<T> {
        let authority = self.authorization.read().ok()?;
        let devices = authority.devices();
        let device = devices.iter().find(|device| device.id() == id)?;
        (!device.is_revoked()).then(|| read(&devices, device))
    }

    fn passkey(&self, device: &str) -> Option<Passkey> {
        self.with_device(device, |_, device| passkeys::of(&self.store, device))?
    }

    /// Whether this phone answers this way at all.
    pub fn has_passkey(&self, device: &str) -> bool {
        self.passkey(device).is_some()
    }

    /// Begin one answer.
    pub fn ask(&self, answering: &Answering<'_>, now: Instant) -> Result<ToSign, PersonRefusal> {
        let passkey = self
            .passkey(answering.device)
            .ok_or(PersonRefusal::NoPasskey)?;
        self.to_sign(answering, passkey, false, now)
    }

    fn to_sign(
        &self,
        answering: &Answering<'_>,
        passkey: Passkey,
        offered: bool,
        now: Instant,
    ) -> Result<ToSign, PersonRefusal> {
        let mut seats = self.seats();
        let seat = seats.entry(answering.device.to_owned()).or_default();
        seat.forget_waiting();
        seat.try_again(now)?;
        let id = passkey.id().to_owned();
        let challenge = seat
            .presence
            .ask(answering, now)
            .ok_or(PersonRefusal::NotThem)?;
        seat.offered = offered.then_some(passkey);
        Ok(ToSign {
            challenge,
            passkey: id,
        })
    }

    /// Whether the person gave this answer. It holds for one try.
    pub fn confirm(
        &self,
        answering: &Answering<'_>,
        said: &Assertion,
        now: Instant,
    ) -> Result<(), PersonRefusal> {
        let mut seats = self.seats();
        let seat = seats
            .get_mut(answering.device)
            .ok_or(PersonRefusal::NotThem)?;
        let mut presence = std::mem::take(&mut seat.presence);
        if seat.offered.take().is_some() {
            return Err(PersonRefusal::NotThem);
        }
        // Read under the lock that taking it back takes, so that one which was
        // taken back does not count.
        let passkey = self
            .passkey(answering.device)
            .ok_or(PersonRefusal::NoPasskey)?;
        presence
            .confirm(answering, said, &passkey, &self.origin, now)
            .map_err(not_them)
    }

    /// A phone made a passkey. It first shows that the passkey works.
    pub fn offer(
        &self,
        project: &str,
        device: &str,
        passkey: Passkey,
        now: Instant,
    ) -> Result<ToSign, PersonRefusal> {
        if self.with_device(device, |_, _| ()).is_none() {
            return Err(PersonRefusal::NoPasskey);
        }
        if self
            .seats()
            .get(device)
            .and_then(|seat| seat.no_until)
            .is_some_and(|until| now < until)
        {
            return Err(PersonRefusal::TooOften);
        }
        let name = passkey.id().to_owned();
        self.to_sign(&offering(project, device, &name), passkey, true, now)
    }

    /// The passkey works. What the person at this computer is asked now.
    pub fn offered(
        &self,
        project: &str,
        device: &str,
        said: &Assertion,
        now: Instant,
    ) -> Result<Offer, PersonRefusal> {
        let (mut presence, passkey) = {
            let mut seats = self.seats();
            let seat = seats.get_mut(device).ok_or(PersonRefusal::NotThem)?;
            (
                std::mem::take(&mut seat.presence),
                seat.offered.take().ok_or(PersonRefusal::NotThem)?,
            )
        };
        presence
            .confirm(
                &offering(project, device, passkey.id()),
                said,
                &passkey,
                &self.origin,
                now,
            )
            .map_err(not_them)?;
        let name = self.name_of(device).ok_or(PersonRefusal::NoPasskey)?;
        Ok(Offer {
            device_id: device.to_owned(),
            name,
            check_code: check_code().ok_or(PersonRefusal::NotThem)?,
            replaces: self.has_passkey(device),
            passkey,
        })
    }

    /// The one window about a passkey, for as long as the result is kept. `None`
    /// while another one is open.
    pub fn window(&self) -> Option<MutexGuard<'_, ()>> {
        match self.window.try_lock() {
            Ok(window) => Some(window),
            Err(std::sync::TryLockError::Poisoned(window)) => Some(window.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// A phone's name as this computer keeps it, while its access lasts.
    pub fn name_of(&self, device: &str) -> Option<String> {
        self.with_device(device, |_, device| device.name().to_owned())
    }

    /// The answer of the person at this computer.
    pub fn settle(&self, offer: Offer, allowed: bool, now: Instant) -> io::Result<()> {
        let mut seats = self.seats();
        let seat = seats.entry(offer.device_id.clone()).or_default();
        seat.forget_waiting();
        if !allowed {
            seat.no_until = Some(now + AFTER_NO);
            return Ok(());
        }
        self.with_device(&offer.device_id, |devices, device| {
            passkeys::allow(&self.store, devices, device, offer.passkey)
        })
        .unwrap_or_else(|| Err(io::Error::other("the phone's access ended")))
    }

    /// Take a phone's passkey back. Its other access stays.
    pub fn withdraw(&self, device: &str) -> io::Result<()> {
        let mut seats = self.seats();
        seats.remove(device);
        let authority = self
            .authorization
            .read()
            .map_err(|_| io::Error::other("the phones are not to be read now"))?;
        passkeys::withdraw(&self.store, &authority.devices(), device)
    }
}

/// What a new passkey signs. No question has an empty name.
fn offering<'a>(project: &'a str, device: &'a str, passkey: &'a str) -> Answering<'a> {
    Answering {
        project,
        device,
        question: "",
        content: b"answer with this passkey",
        answer: passkey,
    }
}

fn not_them(why: NotThem) -> PersonRefusal {
    tracing::info!(?why, "an answer from a phone was not taken as its person's");
    PersonRefusal::NotThem
}

fn check_code() -> Option<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0; 8];
    ring::rand::SystemRandom::new().fill(&mut bytes).ok()?;
    Some(format!("{:06}", u64::from_be_bytes(bytes) % 1_000_000))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::mobile_presence::{
        test_phone::{Phone, ORIGIN},
        ANSWER_WITHIN,
    };
    use gwt_core::test_support::ScopedGwtHome;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;

    const PROJECT: &str = "0123456789abcdef";
    const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
    const QUESTION: Answering<'static> = Answering {
        project: PROJECT,
        device: DEVICE,
        question: "decision",
        content: b"Publish it?",
        answer: "1. Publish",
    };

    fn check(directory: &std::path::Path) -> PersonCheck {
        std::fs::create_dir(directory).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store =
            LockedDirectory::lock_directory(directory, std::fs::File::open(directory).unwrap())
                .unwrap();
        let mut key = vec![1; 65];
        key[0] = 4;
        let device = serde_json::from_value(json!({
            "id": DEVICE, "name": "My iPhone", "public_key": key, "project": PROJECT,
            "issued_at": 1, "expires_at": 1 + 90 * 24 * 60 * 60, "revoked": false,
        }))
        .unwrap();
        let authority = MobileAuthorization::restore(vec![device]).unwrap();
        // As a person may have written it in the settings.
        let origin = format!("{ORIGIN}/");
        PersonCheck::new(store.into(), Arc::new(RwLock::new(authority)), &origin)
    }

    fn offered(check: &PersonCheck, phone: &Phone, now: Instant) -> Offer {
        let sign = check
            .offer(PROJECT, DEVICE, phone.passkey.clone(), now)
            .unwrap();
        check
            .offered(PROJECT, DEVICE, &phone.unlocks(&sign.challenge), now)
            .unwrap()
    }

    #[test]
    fn a_phone_answers_after_its_passkey_was_allowed_here() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(home.path());
        let check = check(&home.path().join("host"));
        let (phone, now) = (Phone::new(), Instant::now());
        assert_eq!(check.ask(&QUESTION, now), Err(PersonRefusal::NoPasskey));

        // One that does not work is asked about nowhere.
        check
            .offer(PROJECT, DEVICE, phone.passkey.clone(), now)
            .unwrap();
        let wrong = phone.unlocks("AAAA");
        assert_eq!(
            check.offered(PROJECT, DEVICE, &wrong, now),
            Err(PersonRefusal::NotThem)
        );

        let offer = offered(&check, &phone, now);
        assert_eq!((offer.name.as_str(), offer.replaces), ("My iPhone", false));
        assert_eq!(offer.check_code.len(), 6);
        assert!(!check.has_passkey(DEVICE), "nobody allowed it yet");
        check.settle(offer, true, now).unwrap();

        let sign = check.ask(&QUESTION, now).unwrap();
        assert_eq!(sign.passkey, phone.passkey.id());
        let said = phone.unlocks(&sign.challenge);
        assert_eq!(check.confirm(&QUESTION, &said, now), Ok(()));
        assert_eq!(
            check.confirm(&QUESTION, &said, now),
            Err(PersonRefusal::NotThem),
            "it was used"
        );

        // Another passkey takes its place only when that is allowed too.
        let next = Phone::new();
        let offer = offered(&check, &next, now);
        assert!(offer.replaces);
        check.settle(offer, false, now).unwrap();
        assert_eq!(
            check.offer(PROJECT, DEVICE, next.passkey.clone(), now),
            Err(PersonRefusal::TooOften),
            "the person said no a moment ago"
        );
        let later = now + TRIES_WITHIN;
        let sign = check.ask(&QUESTION, later).unwrap();
        assert_eq!(
            check.confirm(&QUESTION, &next.unlocks(&sign.challenge), later),
            Err(PersonRefusal::NotThem)
        );
    }

    #[test]
    fn a_passkey_taken_back_and_an_ended_access_answer_nothing() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(home.path());
        let check = check(&home.path().join("host"));
        let (phone, now) = (Phone::new(), Instant::now());
        let allow = |now| {
            let offer = offered(&check, &phone, now);
            check.settle(offer, true, now).unwrap();
        };
        allow(now);
        let sign = check.ask(&QUESTION, now).unwrap();
        check.withdraw(DEVICE).unwrap();
        assert!(!check.has_passkey(DEVICE));
        // It waited when it was taken back.
        let said = phone.unlocks(&sign.challenge);
        check.confirm(&QUESTION, &said, now).unwrap_err();

        let now = now + TRIES_WITHIN;
        allow(now);
        let sign = check.ask(&QUESTION, now).unwrap();
        check.authorization.write().unwrap().revoke(DEVICE).unwrap();
        let said = phone.unlocks(&sign.challenge);
        assert_eq!(
            check.confirm(&QUESTION, &said, now),
            Err(PersonRefusal::NoPasskey)
        );
    }

    #[test]
    fn a_phone_has_a_few_tries_a_minute() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(home.path());
        let check = check(&home.path().join("host"));
        let (phone, now) = (Phone::new(), Instant::now());
        let offer = offered(&check, &phone, now);
        check.settle(offer, true, now).unwrap();
        for _ in 1..TRIES {
            check.ask(&QUESTION, now).unwrap();
        }
        assert_eq!(check.ask(&QUESTION, now), Err(PersonRefusal::TooOften));
        let later = now + TRIES_WITHIN;
        let sign = check.ask(&QUESTION, later).unwrap();
        let late = later + ANSWER_WITHIN + Duration::from_secs(1);
        assert_eq!(
            check.confirm(&QUESTION, &phone.unlocks(&sign.challenge), late),
            Err(PersonRefusal::NotThem)
        );
    }
}
