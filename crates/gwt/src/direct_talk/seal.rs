//! What one computer writes so that only one other computer can read it, and
//! can tell who wrote it.
//!
//! Before two computers are connected, their network addresses pass through a
//! place that others may read. They go there sealed with HPKE (RFC 9180) in
//! its Auth mode, one message for each seal.
//!
//! Whoever steals the key of a reader can also write to it in any name. The
//! letters close that; see [`super::letter`].

use hpke::{
    aead::AesGcm128, kdf::HkdfSha256, kem::X25519HkdfSha256, single_shot_open, single_shot_seal,
    Deserializable, Kem, OpModeR, OpModeS, Serializable,
};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

type Secret = <X25519HkdfSha256 as Kem>::PrivateKey;
type Public = <X25519HkdfSha256 as Kem>::PublicKey;
type OneTime = <X25519HkdfSha256 as Kem>::EncappedKey;

pub const KEY_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    /// Says no more, because whoever altered a seal learns nothing from it.
    #[error("the seal was not made by this computer for this one")]
    Broken,
    #[error("a seal could not be made")]
    Unavailable,
}

/// The public half of a computer's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ComputerId([u8; KEY_BYTES]);

impl From<ComputerId> for String {
    fn from(id: ComputerId) -> Self {
        hex::encode(id.0)
    }
}

impl TryFrom<String> for ComputerId {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let mut bytes = [0; KEY_BYTES];
        hex::decode_to_slice(&text, &mut bytes).map_err(|_| "64 hex digits are a key")?;
        Ok(Self(bytes))
    }
}

impl ComputerId {
    pub fn from_bytes(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    fn public(&self) -> Option<Public> {
        Public::from_bytes(&self.0).ok()
    }

    /// Names the key in places that others see. It is never compared instead
    /// of the key.
    pub fn fingerprint(&self) -> String {
        hex::encode(Sha256::digest(self.0))
    }
}

/// Deliberately has no Debug, Clone or Serialize implementation.
pub struct ComputerKey {
    secret: Secret,
    public: Public,
}

impl ComputerKey {
    /// A new key and the bytes its owner must store privately.
    pub fn generate() -> Result<(Self, Zeroizing<[u8; KEY_BYTES]>), SealError> {
        let bytes = random_key()?;
        Ok((Self::from_bytes(&bytes), bytes))
    }

    pub fn from_bytes(bytes: &[u8; KEY_BYTES]) -> Self {
        let secret = Secret::from_bytes(bytes).expect("any 32 bytes are an X25519 key");
        let public = X25519HkdfSha256::sk_to_pk(&secret);
        Self { secret, public }
    }

    pub fn id(&self) -> ComputerId {
        ComputerId(self.public.to_bytes().into())
    }

    /// Seal `text` for `reader`. It opens only with the same `purpose`.
    pub fn seal(
        &self,
        reader: &ComputerId,
        purpose: &[u8],
        text: &[u8],
    ) -> Result<Vec<u8>, SealError> {
        let writer = OpModeS::Auth((self.secret.clone(), self.public.clone()));
        let reader = reader.public().ok_or(SealError::Unavailable)?;
        let (once, sealed) = single_shot_seal::<AesGcm128, HkdfSha256, X25519HkdfSha256>(
            &writer,
            &reader,
            purpose,
            text,
            &[],
        )
        .map_err(|_| SealError::Unavailable)?;
        Ok([once.to_bytes().as_slice(), &sealed].concat())
    }

    /// Open what `writer` sealed for this computer.
    pub fn open(
        &self,
        writer: &ComputerId,
        purpose: &[u8],
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, SealError> {
        let (once, sealed) = sealed
            .split_at_checked(KEY_BYTES)
            .ok_or(SealError::Broken)?;
        let once = OneTime::from_bytes(once).map_err(|_| SealError::Broken)?;
        let writer = OpModeR::Auth(writer.public().ok_or(SealError::Broken)?);
        single_shot_open::<AesGcm128, HkdfSha256, X25519HkdfSha256>(
            &writer,
            &self.secret,
            &once,
            purpose,
            sealed,
            &[],
        )
        .map(Zeroizing::new)
        .map_err(|_| SealError::Broken)
    }
}

/// 32 random bytes, which serve as a key or to be recognized by.
pub(super) fn random_key() -> Result<Zeroizing<[u8; KEY_BYTES]>, SealError> {
    let mut bytes = Zeroizing::new([0; KEY_BYTES]);
    SystemRandom::new()
        .fill(bytes.as_mut())
        .map_err(|_| SealError::Unavailable)?;
    Ok(bytes)
}

#[cfg(test)]
#[path = "seal_tests.rs"]
mod tests;
