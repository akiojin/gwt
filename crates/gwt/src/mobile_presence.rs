//! The person at a paired phone, checked for one answer (Issue #6476).
//!
//! Some questions let gwt act or publish. A phone answers one of those only
//! with a passkey that its owner unlocked for this very answer, with Face ID or
//! what the phone has in its place. This computer makes up what is signed and
//! checks it alone: no server takes part. It comes on top of the phone's own
//! key, which proves the connection; a passkey may be on other phones of the
//! same person, so it is never enough by itself.
//!
//! What is signed names the question, all it says, the answer, the project and
//! the phone. It holds for one try, and not for long.

use std::time::{Duration, Instant};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    rand::{SecureRandom as _, SystemRandom},
    signature::{UnparsedPublicKey, ECDSA_P256_SHA256_ASN1},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// How long the person has to unlock it.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(60);
const CLIENT_DATA_BYTES: usize = 4 * 1024;
const AUTHENTICATOR_DATA_BYTES: usize = 4 * 1024;
const SIGNATURE_BYTES: usize = 80;
/// The longest name an authenticator may give a passkey.
const ID_BYTES: std::ops::RangeInclusive<usize> = 16..=1023;
/// "A P-256 key, as a point that is not compressed", in DER.
const P256_KEY: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];
const POINT_BYTES: usize = 65;
/// Somebody was there, and it was the owner of the phone.
const PRESENT_AND_VERIFIED: u8 = 0b0000_0101;

/// The public half of a phone's passkey, kept with what this computer allowed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passkey {
    /// Base64url, as the browser names it.
    id: String,
    /// The point of its P-256 key, in Base64url.
    point: String,
}

impl Passkey {
    /// Read what the phone's browser says about a passkey it made: its name and
    /// its key, which it writes as `SubjectPublicKeyInfo`.
    pub fn new(id: &str, key: &str) -> Option<Self> {
        let name = URL_SAFE_NO_PAD.decode(id).ok()?;
        let key = URL_SAFE_NO_PAD.decode(key).ok()?;
        let point = key.strip_prefix(&P256_KEY)?;
        (ID_BYTES.contains(&name.len()) && point.len() == POINT_BYTES && point[0] == 4).then(|| {
            Self {
                id: id.to_owned(),
                point: URL_SAFE_NO_PAD.encode(point),
            }
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

/// One answer the person wants to give. All of it goes into what is signed.
#[derive(Debug, Clone, Copy)]
pub struct Answering<'a> {
    pub project: &'a str,
    pub device: &'a str,
    /// The question as the phone names it, with how often it was opened.
    pub question: &'a str,
    /// All the question says now.
    pub content: &'a [u8],
    pub answer: &'a str,
}

impl Answering<'_> {
    fn challenge(&self, once: &[u8; 32]) -> [u8; 32] {
        let mut hash = Sha256::new();
        for part in [
            &b"gwt phone answer v1"[..],
            once,
            self.project.as_bytes(),
            self.device.as_bytes(),
            self.question.as_bytes(),
            self.content,
            self.answer.as_bytes(),
        ] {
            // With its length, so that no two answers read as the same bytes.
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        hash.finalize().into()
    }
}

/// What the phone's passkey says, as its browser hands it on.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assertion {
    pub id: String,
    pub client_data: String,
    pub authenticator_data: String,
    pub signature: String,
}

/// Why an answer does not count. The phone hears only that it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotThem {
    /// Nothing was asked, it was tried before, or it took too long.
    Late,
    /// The question, what it says or the answer is not the one that was signed.
    Changed,
    /// It is another passkey, or not what one says.
    Unknown,
    /// Another page than the phone's own asked for it.
    Elsewhere,
    /// The phone did not check who holds it.
    Unverified,
    Signature,
}

struct Waiting {
    once: [u8; 32],
    challenge: [u8; 32],
    until: Instant,
}

/// The one answer of a connection that waits for its person.
#[derive(Default)]
pub struct Presence {
    waiting: Option<Waiting>,
}

impl Presence {
    /// What the phone's passkey shall sign, in Base64url. It takes the place of
    /// what waited before.
    pub fn ask(&mut self, answering: &Answering<'_>, now: Instant) -> Option<String> {
        self.waiting = None;
        let mut once = [0; 32];
        SystemRandom::new().fill(&mut once).ok()?;
        let challenge = answering.challenge(&once);
        self.waiting = Some(Waiting {
            once,
            challenge,
            until: now + ANSWER_WITHIN,
        });
        Some(URL_SAFE_NO_PAD.encode(challenge))
    }

    /// Whether the person gave this answer, for the question as it is now.
    /// `origin` is where the phone's page is. Each try needs a new [`Self::ask`].
    pub fn confirm(
        &mut self,
        answering: &Answering<'_>,
        said: &Assertion,
        passkey: &Passkey,
        origin: &str,
        now: Instant,
    ) -> Result<(), NotThem> {
        let waiting = self.waiting.take().ok_or(NotThem::Late)?;
        if now > waiting.until {
            return Err(NotThem::Late);
        }
        if answering.challenge(&waiting.once) != waiting.challenge {
            return Err(NotThem::Changed);
        }
        verify(said, passkey, &waiting.challenge, origin)
    }
}

/// The browser's own words on what was signed, and for which page.
#[derive(Deserialize)]
struct ClientData {
    r#type: String,
    challenge: String,
    origin: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: bool,
}

fn decoded(text: &str, most: usize) -> Result<Vec<u8>, NotThem> {
    if text.len() > most.div_ceil(3) * 4 {
        return Err(NotThem::Unknown);
    }
    URL_SAFE_NO_PAD.decode(text).map_err(|_| NotThem::Unknown)
}

/// Web Authentication, "Verifying an Authentication Assertion": the parts that
/// a page which keeps no accounts has.
fn verify(
    said: &Assertion,
    passkey: &Passkey,
    challenge: &[u8; 32],
    origin: &str,
) -> Result<(), NotThem> {
    if said.id != passkey.id {
        return Err(NotThem::Unknown);
    }
    let client_data = decoded(&said.client_data, CLIENT_DATA_BYTES)?;
    let data = decoded(&said.authenticator_data, AUTHENTICATOR_DATA_BYTES)?;
    let signature = decoded(&said.signature, SIGNATURE_BYTES)?;
    let point = decoded(&passkey.point, POINT_BYTES)?;

    let client: ClientData = serde_json::from_slice(&client_data).map_err(|_| NotThem::Unknown)?;
    if client.r#type != "webauthn.get" {
        return Err(NotThem::Unknown);
    }
    if client.challenge != URL_SAFE_NO_PAD.encode(challenge) {
        return Err(NotThem::Changed);
    }
    if client.origin != origin || client.cross_origin {
        return Err(NotThem::Elsewhere);
    }
    // An origin is a scheme, a host and perhaps a port.
    let host = origin
        .split_once("://")
        .and_then(|(_, place)| place.split(':').next())
        .ok_or(NotThem::Elsewhere)?;
    // The hash of the host, one byte of flags and four of a counter.
    if data.len() < 37 || data[..32] != Sha256::digest(host.as_bytes())[..] {
        return Err(NotThem::Elsewhere);
    }
    if data[32] & PRESENT_AND_VERIFIED != PRESENT_AND_VERIFIED {
        return Err(NotThem::Unverified);
    }
    let mut signed = data;
    signed.extend_from_slice(&Sha256::digest(&client_data));
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &point)
        .verify(&signed, &signature)
        .map_err(|_| NotThem::Signature)
}

#[cfg(test)]
pub(crate) mod test_phone {
    use super::*;
    use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_ASN1_SIGNING};
    use serde_json::json;

    pub(crate) const ORIGIN: &str = "https://phone.example";

    /// Stands for the phone's own keeper of passkeys.
    pub(crate) struct Phone {
        key: EcdsaKeyPair,
        random: SystemRandom,
        pub(crate) passkey: Passkey,
    }

    impl Phone {
        pub(crate) fn new() -> Self {
            let random = SystemRandom::new();
            let made =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
            let key =
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, made.as_ref(), &random)
                    .unwrap();
            let spki = [&P256_KEY[..], key.public_key().as_ref()].concat();
            let passkey = Passkey::new(
                &URL_SAFE_NO_PAD.encode([7; 20]),
                &URL_SAFE_NO_PAD.encode(spki),
            )
            .unwrap();
            Self {
                key,
                random,
                passkey,
            }
        }

        pub(super) fn signs(&self, client: &serde_json::Value, host: &str, flags: u8) -> Assertion {
            let client = serde_json::to_vec(client).unwrap();
            let mut data = Sha256::digest(host.as_bytes()).to_vec();
            data.extend([flags, 0, 0, 0, 0]);
            let signed = [&data[..], &Sha256::digest(&client)[..]].concat();
            let signature = self.key.sign(&self.random, &signed).unwrap();
            Assertion {
                id: self.passkey.id.clone(),
                client_data: URL_SAFE_NO_PAD.encode(client),
                authenticator_data: URL_SAFE_NO_PAD.encode(data),
                signature: URL_SAFE_NO_PAD.encode(signature),
            }
        }

        pub(crate) fn unlocks(&self, challenge: &str) -> Assertion {
            self.signs(&client(challenge), "phone.example", 0b0001_1101)
        }
    }

    pub(super) fn client(challenge: &str) -> serde_json::Value {
        json!({"type": "webauthn.get", "challenge": challenge, "origin": ORIGIN, "crossOrigin": false})
    }
}

#[cfg(test)]
mod tests {
    use super::{
        test_phone::{client, Phone, ORIGIN},
        *,
    };

    const QUESTION: Answering<'static> = Answering {
        project: "0123456789abcdef",
        device: "phone",
        question: "decision#1",
        content: b"Publish it?",
        answer: "1. Publish",
    };

    #[test]
    fn an_answer_counts_once_and_only_as_it_was_shown() {
        let phone = Phone::new();
        let mut presence = Presence::default();
        let now = Instant::now();
        let confirm =
            |presence: &mut Presence, answering: &Answering<'_>, said: &Assertion, now| {
                presence.confirm(answering, said, &phone.passkey, ORIGIN, now)
            };

        let said = phone.unlocks(&presence.ask(&QUESTION, now).unwrap());
        assert_eq!(confirm(&mut presence, &QUESTION, &said, now), Ok(()));
        assert_eq!(
            confirm(&mut presence, &QUESTION, &said, now),
            Err(NotThem::Late),
            "it was used"
        );
        // The same answer to the same question needs the person again.
        presence.ask(&QUESTION, now).unwrap();
        assert_eq!(
            confirm(&mut presence, &QUESTION, &said, now),
            Err(NotThem::Changed)
        );

        for other in [
            Answering {
                project: "fedcba9876543210",
                ..QUESTION
            },
            Answering {
                device: "another",
                ..QUESTION
            },
            Answering {
                question: "decision#2",
                ..QUESTION
            },
            Answering {
                content: b"Publish all of it?",
                ..QUESTION
            },
            Answering {
                answer: "2. Keep",
                ..QUESTION
            },
            // The same letters, parted elsewhere.
            Answering {
                question: "decision#1P",
                content: b"ublish it?",
                ..QUESTION
            },
        ] {
            let said = phone.unlocks(&presence.ask(&QUESTION, now).unwrap());
            assert_eq!(
                confirm(&mut presence, &other, &said, now),
                Err(NotThem::Changed),
                "{other:?}"
            );
        }

        let said = phone.unlocks(&presence.ask(&QUESTION, now).unwrap());
        let late = now + ANSWER_WITHIN + Duration::from_millis(1);
        assert_eq!(
            confirm(&mut presence, &QUESTION, &said, late),
            Err(NotThem::Late)
        );
    }

    #[test]
    fn only_the_owner_of_this_phone_on_its_own_page_counts() {
        let (phone, other) = (Phone::new(), Phone::new());
        let challenge = [9; 32];
        let text = URL_SAFE_NO_PAD.encode(challenge);
        let check = |said: &Assertion| verify(said, &phone.passkey, &challenge, ORIGIN);
        let with = |name: &str, value: serde_json::Value| {
            let mut client = client(&text);
            client[name] = value;
            check(&phone.signs(&client, "phone.example", 0b101))
        };
        assert_eq!(check(&phone.unlocks(&text)), Ok(()));
        assert_eq!(
            with("type", "webauthn.create".into()),
            Err(NotThem::Unknown)
        );
        assert_eq!(with("challenge", "a".into()), Err(NotThem::Changed));
        assert_eq!(
            with("origin", "https://phone.example.net".into()),
            Err(NotThem::Elsewhere)
        );
        assert_eq!(with("crossOrigin", true.into()), Err(NotThem::Elsewhere));
        assert_eq!(
            check(&phone.signs(&client(&text), "example", 0b101)),
            Err(NotThem::Elsewhere)
        );
        // Somebody pressed, but nobody looked who it was; and the reverse.
        for flags in [0b001, 0b100, 0] {
            assert_eq!(
                check(&phone.signs(&client(&text), "phone.example", flags)),
                Err(NotThem::Unverified)
            );
        }
        assert_eq!(check(&other.unlocks(&text)), Err(NotThem::Signature));
        let mut said = phone.unlocks(&text);
        said.id = URL_SAFE_NO_PAD.encode([8; 20]);
        assert_eq!(check(&said), Err(NotThem::Unknown));
        // What was signed is what is read: other flags do not fit the signature.
        let mut said = phone.signs(&client(&text), "phone.example", 0b001);
        said.authenticator_data = phone.unlocks(&text).authenticator_data;
        assert_eq!(check(&said), Err(NotThem::Signature));
        for part in ["", "?", &"A".repeat(10_000)] {
            let mut said = phone.unlocks(&text);
            said.client_data = part.into();
            assert_eq!(check(&said), Err(NotThem::Unknown));
        }
    }

    #[test]
    fn a_passkey_has_a_name_and_a_key_that_can_be_checked() {
        let id = URL_SAFE_NO_PAD.encode([7; 20]);
        let key = |head: &[u8], point: &[u8]| URL_SAFE_NO_PAD.encode([head, point].concat());
        let mut point = [1; POINT_BYTES];
        point[0] = 4;
        assert!(Passkey::new(&id, &key(&P256_KEY, &point)).is_some());
        assert!(Passkey::new("", &key(&P256_KEY, &point)).is_none());
        assert!(Passkey::new(&id, &key(&P256_KEY, &point[1..])).is_none());
        assert!(Passkey::new(&id, &key(&P256_KEY, &[2; POINT_BYTES])).is_none());
        assert!(Passkey::new(&id, &key(&P256_KEY[1..], &point)).is_none());
    }
}
