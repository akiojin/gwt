//! A phone's own keeper of passkeys, for the tests of what the PC takes from it.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::json;

/// Stands for the phone's own keeper of passkeys: what it says once its owner
/// unlocked it for `challenge`.
pub struct Keeper {
    key: ring::signature::EcdsaKeyPair,
    pub passkey: gwt::mobile_presence::Passkey,
}

impl Keeper {
    pub fn new() -> Self {
        use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_ASN1_SIGNING};
        let random = ring::rand::SystemRandom::new();
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, made.as_ref(), &random)
            .unwrap();
        // The public key as a browser writes it (RFC 5480).
        let head = [
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        let written = URL_SAFE_NO_PAD.encode([&head[..], key.public_key().as_ref()].concat());
        let id = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4());
        let passkey = gwt::mobile_presence::Passkey::new(&id, &written).unwrap();
        Self { key, passkey }
    }

    pub fn unlocks(&self, challenge: &str, origin: &str) -> gwt::mobile_presence::Assertion {
        use sha2::{Digest as _, Sha256};
        let client = json!({"type": "webauthn.get", "challenge": challenge, "origin": origin});
        let client = client.to_string();
        let host = origin.split_once("://").unwrap().1;
        let host = host.split(':').next().unwrap();
        let mut data = Sha256::digest(host).to_vec();
        data.extend([0b101, 0, 0, 0, 0]);
        let signed = [&data[..], &Sha256::digest(&client)[..]].concat();
        let random = ring::rand::SystemRandom::new();
        let signature = self.key.sign(&random, &signed).unwrap();
        gwt::mobile_presence::Assertion {
            id: self.passkey.id().to_owned(),
            client_data: URL_SAFE_NO_PAD.encode(client),
            authenticator_data: URL_SAFE_NO_PAD.encode(data),
            signature: URL_SAFE_NO_PAD.encode(signature),
        }
    }
}
