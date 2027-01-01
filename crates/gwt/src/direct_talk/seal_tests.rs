use super::*;

const PURPOSE: &[u8] = b"test purpose";

fn computer() -> ComputerKey {
    ComputerKey::generate().unwrap().0
}

/// Hands out the bytes that the RFC names in place of random ones.
struct Named(Vec<u8>);

impl hpke::rand_core::TryRng for Named {
    type Error = std::convert::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        unreachable!("only whole keys are drawn")
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        unreachable!("only whole keys are drawn")
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Self::Error> {
        bytes.copy_from_slice(&self.0);
        Ok(())
    }
}

impl hpke::rand_core::TryCryptoRng for Named {}

/// RFC 9180, appendix A.1.3: the same suite in Auth mode, message 0.
#[test]
fn the_values_of_the_standard_come_out_both_ways() {
    let bytes = |text| hex::decode::<&str>(text).unwrap();
    let key = |text| ComputerKey::from_bytes(&bytes(text).try_into().unwrap());
    let reader = key("fdea67cf831f1ca98d8e27b1f6abeb5b7745e9d35348b80fa407ff6958f9137e");
    let writer = key("dc4a146313cce60a278a5323d321f051c5707e9c45ba21a3479fecdf76fc69dd");
    assert_eq!(
        String::from(reader.id()),
        "1632d5c2f71c2b38d0a8fcc359355200caa8b1ffdf28618080466c909cb69b2e"
    );
    assert_eq!(
        String::from(writer.id()),
        "8b0c70873dc5aecb7f9ee4e62406a397b350e57012be45cf53b7105ae731790b"
    );
    let once = bytes("23fb952571a14a25e3d678140cd0e5eb47a0961bb18afcf85896e5453c312e76");
    let sealed = bytes(
        "5fd92cc9d46dbf8943e72a07e42f363ed5f721212cd90bcfd072bfd9f44e06b80fd17824947496e21b680c141b",
    );
    let (purpose, text, aad) = (
        b"Ode on a Grecian Urn",
        b"Beauty is truth, truth beauty",
        b"Count-0",
    );

    let opened = single_shot_open::<AesGcm128, HkdfSha256, X25519HkdfSha256>(
        &OpModeR::Auth(writer.public.clone()),
        &reader.secret,
        &OneTime::from_bytes(&once).unwrap(),
        purpose,
        &sealed,
        aad,
    );
    assert_eq!(opened.unwrap(), text);

    let drawn = bytes("6e6d8f200ea2fb20c30b003a8b4f433d2f4ed4c2658d5bc8ce2fef718059c9f7");
    let (ours, again) = hpke::single_shot_seal_with_rng::<AesGcm128, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Auth((writer.secret.clone(), writer.public.clone())),
        &reader.public,
        purpose,
        text,
        aad,
        &mut Named(drawn),
    )
    .unwrap();
    assert_eq!((ours.to_bytes().to_vec(), again), (once, sealed));
}

#[test]
fn a_seal_opens_only_for_its_reader_writer_and_purpose() {
    let (writer, reader, other) = (computer(), computer(), computer());
    let sealed = writer.seal(&reader.id(), PURPOSE, b"where I am").unwrap();

    let opened = reader.open(&writer.id(), PURPOSE, &sealed).unwrap();
    assert_eq!(*opened, b"where I am");
    for (key, from, purpose) in [
        (&other, writer.id(), PURPOSE),
        (&writer, writer.id(), PURPOSE),
        (&reader, other.id(), PURPOSE),
        (&reader, reader.id(), PURPOSE),
        (&reader, writer.id(), &b"test purposf"[..]),
        (&reader, writer.id(), &b""[..]),
    ] {
        assert_eq!(key.open(&from, purpose, &sealed), Err(SealError::Broken));
    }
}

#[test]
fn a_seal_that_was_changed_or_cut_does_not_open() {
    let (writer, reader) = (computer(), computer());
    let sealed = writer.seal(&reader.id(), PURPOSE, b"where I am").unwrap();
    for at in 0..sealed.len() {
        // The highest bit of an X25519 key is not part of it, but it is part
        // of what the seal is bound to.
        for bit in [0x01, 0x80] {
            let mut changed = sealed.clone();
            changed[at] ^= bit;
            let opened = reader.open(&writer.id(), PURPOSE, &changed);
            assert_eq!(opened, Err(SealError::Broken), "byte {at}");
        }
        let opened = reader.open(&writer.id(), PURPOSE, &sealed[..at]);
        assert_eq!(opened, Err(SealError::Broken), "cut at {at}");
    }
}

#[test]
fn a_key_that_brings_nothing_is_refused() {
    let (writer, reader) = (computer(), computer());
    let nothing = ComputerId::from_bytes([0; KEY_BYTES]);
    assert_eq!(
        writer.seal(&nothing, PURPOSE, b"x"),
        Err(SealError::Unavailable)
    );
    let mut sealed = writer.seal(&reader.id(), PURPOSE, b"x").unwrap();
    assert_eq!(
        reader.open(&nothing, PURPOSE, &sealed),
        Err(SealError::Broken)
    );
    sealed[..KEY_BYTES].fill(0);
    assert_eq!(
        reader.open(&writer.id(), PURPOSE, &sealed),
        Err(SealError::Broken)
    );
}

#[test]
fn the_same_text_never_looks_the_same_twice() {
    let (writer, reader) = (computer(), computer());
    let seal = || writer.seal(&reader.id(), PURPOSE, b"where I am").unwrap();
    assert_ne!(seal(), seal());
}

#[test]
fn a_stored_key_is_the_same_computer_again() {
    let (key, bytes) = ComputerKey::generate().unwrap();
    let again = ComputerKey::from_bytes(&bytes);
    assert_eq!(again.id(), key.id());
    assert_eq!(again.id().fingerprint().len(), 64);
}
