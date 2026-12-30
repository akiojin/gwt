//! The PC Host's long-lived signing key (Issue #6476, FR-019/FR-020).
//!
//! GitHub only carries the connection signals and is not trusted. A phone pins
//! this key's fingerprint from the QR code and accepts an answer only with its
//! signature, so whoever can write the mailbox still cannot pose as this PC.
//! ECDSA P-256/SHA-256 as `r||s`, the same standard algorithm as device keys.

use ring::{
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING},
};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the mobile Host key is unavailable")]
pub struct HostKeyError;

/// Deliberately has no Debug, Clone or Serialize implementation.
pub struct HostKey {
    pair: EcdsaKeyPair,
}

impl HostKey {
    /// Generate a key and the PKCS#8 bytes its owner must store privately.
    pub fn generate() -> Result<(Self, Zeroizing<Vec<u8>>), HostKeyError> {
        let document =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| HostKeyError)?;
        let bytes = Zeroizing::new(document.as_ref().to_vec());
        Ok((Self::from_pkcs8(&bytes)?, bytes))
    }

    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self, HostKeyError> {
        EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            bytes,
            &SystemRandom::new(),
        )
        .map(|pair| Self { pair })
        .map_err(|_| HostKeyError)
    }

    /// The raw uncompressed public point.
    pub fn public_key(&self) -> &[u8] {
        self.pair.public_key().as_ref()
    }

    /// What a phone pins from the QR code.
    pub fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(self.public_key()).into()
    }

    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], HostKeyError> {
        self.pair
            .sign(&SystemRandom::new(), message)
            .map_err(|_| HostKeyError)?
            .as_ref()
            .try_into()
            .map_err(|_| HostKeyError)
    }
}
