//! The signed messages a phone and this PC leave for each other in one mailbox
//! (Issue #6476, FR-019 to FR-021).
//!
//! A mailbox carries exactly one exchange per connection: the phone's complete
//! SDP offer and this Host's complete SDP answer. The carrier (GitHub) is not
//! trusted: an offer is acted on only with proof of the invite secret (first
//! pairing) or of the approved device's key, and an answer is signed by the
//! Host key. Both name the mailbox and the connection and cover the SDP, so
//! neither can be moved to another mailbox, PC or connection. Device identity
//! is proven again on the encrypted channel itself; see [`super::handshake`].

use super::host_key::{HostKey, HostKeyError};
use crate::mobile_connection::HostBinding;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    hmac,
    signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use uuid::Uuid;

/// GitHub's own bound of an Issue or comment body.
pub const MAX_BODY_BYTES: usize = 65_536;
/// How far a phone's clock may differ from this PC's.
pub const OFFER_WINDOW_SECS: u64 = 120;
/// Connection IDs remembered to refuse a replayed offer.
const MAX_SEEN: usize = 1024;

const VERSION: u32 = 1;
const OFFER_DOMAIN: &str = "gwt-mobile-offer-v1";
const ANSWER_DOMAIN: &str = "gwt-mobile-answer-v1";
const ENDED_DOMAIN: &str = "gwt-mobile-ended-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MailboxError {
    #[error("the mailbox holds no well-formed offer")]
    Invalid,
    #[error("the offer's time is outside the accepted window; check both clocks")]
    Expired,
    #[error("the offer repeats an earlier connection")]
    Replayed,
    #[error("the offer names another sender than this mailbox's")]
    WrongSender,
    #[error("the offer is not signed by this mailbox's phone")]
    Unauthenticated,
    #[error("the answer could not be signed")]
    Unavailable,
}

impl From<HostKeyError> for MailboxError {
    fn from(_: HostKeyError) -> Self {
        Self::Unavailable
    }
}

/// Who may write offers into one mailbox.
pub enum Sender<'a> {
    /// A phone that read this invite's secret from the QR code.
    Invite(&'a [u8; 32]),
    /// An approved device and its public key from the PC's ledger.
    Device { id: &'a str, public_key: &'a [u8] },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OfferBody {
    v: u32,
    #[serde(rename = "type")]
    kind: String,
    connection_id: Uuid,
    at: u64,
    device_id: Option<String>,
    sdp: String,
    sig: String,
}

#[derive(Serialize)]
struct AnswerBody<'a> {
    v: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    connection_id: Uuid,
    host_key: String,
    sdp: &'a str,
    sig: String,
}

#[derive(Serialize)]
struct EndedBody {
    v: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    host_key: String,
    sig: String,
}

/// An offer whose sender was verified. It is not device authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedOffer {
    pub connection_id: Uuid,
    pub sdp: String,
}

fn hex_digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Fixed tuple order is the signing contract shared with the phone.
fn offer_message(
    host: &HostBinding,
    slot: u64,
    device_id: Option<&str>,
    connection_id: Uuid,
    at: u64,
    sdp: &str,
) -> Vec<u8> {
    serde_json::to_vec(&(
        OFFER_DOMAIN,
        host.host_id(),
        host.coordinator_origin(),
        slot,
        device_id.unwrap_or("pair"),
        connection_id.to_string(),
        at,
        hex_digest(sdp),
    ))
    .expect("string/integer tuple is serializable")
}

/// The connection of a stored offer without verifying it, to notice changes.
pub fn peek_connection(body: &str) -> Option<Uuid> {
    if body.len() > MAX_BODY_BYTES {
        return None;
    }
    serde_json::from_str::<OfferBody>(body)
        .ok()
        .map(|offer| offer.connection_id)
}

/// Connection IDs already acted on. An ID stays refused for as long as its
/// signed time could still be accepted.
#[derive(Default, Serialize, Deserialize)]
pub struct SeenConnections(HashMap<Uuid, u64>);

impl SeenConnections {
    pub(crate) fn admit(
        &mut self,
        connection_id: Uuid,
        at: u64,
        now: u64,
    ) -> Result<(), MailboxError> {
        self.0
            .retain(|_, at| at.saturating_add(OFFER_WINDOW_SECS) >= now);
        if self.0.contains_key(&connection_id) {
            return Err(MailboxError::Replayed);
        }
        if self.0.len() >= MAX_SEEN {
            return Err(MailboxError::Unavailable);
        }
        self.0.insert(connection_id, at);
        Ok(())
    }
}

/// Verify the body found in mailbox `slot`. Only a verified offer is recorded
/// in `seen`, so junk cannot fill it.
pub fn verify_offer(
    body: &str,
    host: &HostBinding,
    slot: u64,
    sender: Sender<'_>,
    seen: &mut SeenConnections,
    now: u64,
) -> Result<VerifiedOffer, MailboxError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(MailboxError::Invalid);
    }
    let offer: OfferBody = serde_json::from_str(body).map_err(|_| MailboxError::Invalid)?;
    if offer.v != VERSION
        || offer.kind != "offer"
        || offer.connection_id.is_nil()
        || offer.sdp.is_empty()
    {
        return Err(MailboxError::Invalid);
    }
    let signature = URL_SAFE_NO_PAD
        .decode(&offer.sig)
        .map_err(|_| MailboxError::Invalid)?;
    let message = offer_message(
        host,
        slot,
        offer.device_id.as_deref(),
        offer.connection_id,
        offer.at,
        &offer.sdp,
    );
    match (sender, offer.device_id.as_deref()) {
        (Sender::Invite(secret), None) => {
            hmac::verify(
                &hmac::Key::new(hmac::HMAC_SHA256, secret),
                &message,
                &signature,
            )
            .map_err(|_| MailboxError::Unauthenticated)?;
        }
        (Sender::Device { id, public_key }, Some(named)) if named == id => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public_key)
                .verify(&message, &signature)
                .map_err(|_| MailboxError::Unauthenticated)?;
        }
        _ => return Err(MailboxError::WrongSender),
    }
    if offer.at.abs_diff(now) > OFFER_WINDOW_SECS {
        return Err(MailboxError::Expired);
    }
    seen.admit(offer.connection_id, offer.at, now)?;
    Ok(VerifiedOffer {
        connection_id: offer.connection_id,
        sdp: offer.sdp,
    })
}

/// The signed answer body for a verified offer of the same mailbox.
pub fn encode_answer(
    key: &HostKey,
    host: &HostBinding,
    slot: u64,
    offer: &VerifiedOffer,
    answer_sdp: &str,
) -> Result<String, MailboxError> {
    let message = serde_json::to_vec(&(
        ANSWER_DOMAIN,
        host.host_id(),
        host.coordinator_origin(),
        slot,
        offer.connection_id.to_string(),
        hex_digest(&offer.sdp),
        hex_digest(answer_sdp),
    ))
    .expect("string/integer tuple is serializable");
    let body = serde_json::to_string(&AnswerBody {
        v: VERSION,
        kind: "answer",
        connection_id: offer.connection_id,
        host_key: URL_SAFE_NO_PAD.encode(key.public_key()),
        sdp: answer_sdp,
        sig: URL_SAFE_NO_PAD.encode(key.sign(&message)?),
    })
    .map_err(|_| MailboxError::Unavailable)?;
    if body.len() > MAX_BODY_BYTES {
        return Err(MailboxError::Unavailable);
    }
    Ok(body)
}

/// The last word of this PC in mailbox `slot`, which is never used again: the
/// phone's access is over. A mailbox that is gone, closed or empty says nothing,
/// because every key of the person's reaches every mailbox; this only the PC
/// can sign.
pub fn encode_ended(key: &HostKey, host: &HostBinding, slot: u64) -> Result<String, MailboxError> {
    let message = serde_json::to_vec(&(
        ENDED_DOMAIN,
        host.host_id(),
        host.coordinator_origin(),
        slot,
    ))
    .expect("string/integer tuple is serializable");
    serde_json::to_string(&EndedBody {
        v: VERSION,
        kind: "ended",
        host_key: URL_SAFE_NO_PAD.encode(key.public_key()),
        sig: URL_SAFE_NO_PAD.encode(key.sign(&message)?),
    })
    .map_err(|_| MailboxError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING},
    };

    const NOW: u64 = 1_800_000_000;
    const SLOT: u64 = 7;
    const SECRET: [u8; 32] = [9; 32];
    const DEVICE: &str = "ab107a86-2d73-4247-b341-26786cd70623";

    fn host() -> HostBinding {
        HostBinding::new(
            "11111111-1111-4111-8111-111111111111",
            "https://client.example",
        )
        .unwrap()
    }

    fn device_key() -> EcdsaKeyPair {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap()
    }

    fn offer(
        device_id: Option<&str>,
        connection_id: Uuid,
        at: u64,
        sign: impl Fn(&[u8]) -> Vec<u8>,
    ) -> OfferBody {
        let sdp = "v=0".to_owned();
        let message = offer_message(&host(), SLOT, device_id, connection_id, at, &sdp);
        OfferBody {
            v: VERSION,
            kind: "offer".into(),
            connection_id,
            at,
            device_id: device_id.map(str::to_owned),
            sdp,
            sig: URL_SAFE_NO_PAD.encode(sign(&message)),
        }
    }

    fn paired_offer(connection_id: Uuid, at: u64) -> OfferBody {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &SECRET);
        offer(None, connection_id, at, |message| {
            hmac::sign(&key, message).as_ref().to_vec()
        })
    }

    fn verify(body: &OfferBody, sender: Sender<'_>) -> Result<VerifiedOffer, MailboxError> {
        verify_offer(
            &serde_json::to_string(body).unwrap(),
            &host(),
            SLOT,
            sender,
            &mut SeenConnections::default(),
            NOW,
        )
    }

    #[test]
    fn an_invite_offer_needs_the_secret_and_cannot_be_moved_or_altered() {
        let id = Uuid::new_v4();
        let body = paired_offer(id, NOW);
        assert_eq!(
            verify(&body, Sender::Invite(&SECRET)).unwrap(),
            VerifiedOffer {
                connection_id: id,
                sdp: "v=0".into()
            }
        );
        assert_eq!(
            verify(&body, Sender::Invite(&[8; 32])),
            Err(MailboxError::Unauthenticated)
        );
        let mut altered = paired_offer(id, NOW);
        altered.sdp = "v=1".into();
        assert_eq!(
            verify(&altered, Sender::Invite(&SECRET)),
            Err(MailboxError::Unauthenticated)
        );
        let text = serde_json::to_string(&body).unwrap();
        let other = HostBinding::new(
            "22222222-2222-4222-8222-222222222222",
            "https://client.example",
        )
        .unwrap();
        for (host, slot) in [(host(), SLOT + 1), (other, SLOT)] {
            assert_eq!(
                verify_offer(
                    &text,
                    &host,
                    slot,
                    Sender::Invite(&SECRET),
                    &mut SeenConnections::default(),
                    NOW
                ),
                Err(MailboxError::Unauthenticated)
            );
        }
    }

    #[test]
    fn a_device_offer_needs_that_device_and_its_key() {
        let key = device_key();
        let rng = SystemRandom::new();
        let sign = |message: &[u8]| key.sign(&rng, message).unwrap().as_ref().to_vec();
        let body = offer(Some(DEVICE), Uuid::new_v4(), NOW, sign);
        let public = key.public_key().as_ref();
        assert!(verify(
            &body,
            Sender::Device {
                id: DEVICE,
                public_key: public
            }
        )
        .is_ok());
        assert_eq!(
            verify(
                &body,
                Sender::Device {
                    id: DEVICE,
                    public_key: device_key().public_key().as_ref()
                }
            ),
            Err(MailboxError::Unauthenticated)
        );
        assert_eq!(
            verify(
                &body,
                Sender::Device {
                    id: "other",
                    public_key: public
                }
            ),
            Err(MailboxError::WrongSender)
        );
        // Neither kind of mailbox accepts the other kind of offer.
        assert_eq!(
            verify(&body, Sender::Invite(&SECRET)),
            Err(MailboxError::WrongSender)
        );
        assert_eq!(
            verify(
                &paired_offer(Uuid::new_v4(), NOW),
                Sender::Device {
                    id: DEVICE,
                    public_key: public
                }
            ),
            Err(MailboxError::WrongSender)
        );
    }

    #[test]
    fn old_future_and_repeated_offers_are_refused() {
        for at in [NOW - OFFER_WINDOW_SECS - 1, NOW + OFFER_WINDOW_SECS + 1] {
            assert_eq!(
                verify(&paired_offer(Uuid::new_v4(), at), Sender::Invite(&SECRET)),
                Err(MailboxError::Expired)
            );
        }
        let mut seen = SeenConnections::default();
        let text = serde_json::to_string(&paired_offer(Uuid::new_v4(), NOW)).unwrap();
        let mut again = |now| {
            verify_offer(
                &text,
                &host(),
                SLOT,
                Sender::Invite(&SECRET),
                &mut seen,
                now,
            )
        };
        assert!(again(NOW).is_ok());
        assert_eq!(again(NOW), Err(MailboxError::Replayed));
        assert_eq!(again(NOW + OFFER_WINDOW_SECS), Err(MailboxError::Replayed));
        assert_eq!(
            again(NOW + OFFER_WINDOW_SECS + 1),
            Err(MailboxError::Expired)
        );
    }

    #[test]
    fn junk_bodies_are_invalid() {
        for body in [
            "",
            "{}",
            "[]",
            r#"{"v":1}"#,
            &"x".repeat(MAX_BODY_BYTES + 1),
        ] {
            assert_eq!(
                verify_offer(
                    body,
                    &host(),
                    SLOT,
                    Sender::Invite(&SECRET),
                    &mut SeenConnections::default(),
                    NOW
                ),
                Err(MailboxError::Invalid)
            );
            assert_eq!(peek_connection(body), None);
        }
    }

    #[test]
    fn the_answer_is_signed_by_the_pinned_host_key_for_this_exchange_only() {
        let (key, stored) = HostKey::generate().unwrap();
        let restored = HostKey::from_pkcs8(&stored).unwrap();
        assert_eq!(restored.fingerprint(), key.fingerprint());
        let offer = VerifiedOffer {
            connection_id: Uuid::new_v4(),
            sdp: "offer".into(),
        };
        let body = encode_answer(&restored, &host(), SLOT, &offer, "answer").unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        let public = URL_SAFE_NO_PAD
            .decode(value["host_key"].as_str().unwrap())
            .unwrap();
        assert_eq!(<[u8; 32]>::from(Sha256::digest(&public)), key.fingerprint());
        let signature = URL_SAFE_NO_PAD
            .decode(value["sig"].as_str().unwrap())
            .unwrap();
        let message = |slot: u64, offer_sdp: &str, answer_sdp: &str| {
            serde_json::to_vec(&(
                ANSWER_DOMAIN,
                "11111111-1111-4111-8111-111111111111",
                "https://client.example",
                slot,
                offer.connection_id.to_string(),
                hex_digest(offer_sdp),
                hex_digest(answer_sdp),
            ))
            .unwrap()
        };
        let verify = |message: Vec<u8>| {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public).verify(&message, &signature)
        };
        assert!(verify(message(SLOT, "offer", "answer")).is_ok());
        assert!(verify(message(SLOT + 1, "offer", "answer")).is_err());
        assert!(verify(message(SLOT, "offer", "other")).is_err());
        assert!(verify(message(SLOT, "other", "answer")).is_err());
    }
}
