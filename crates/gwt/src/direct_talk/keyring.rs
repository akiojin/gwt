//! The key of this computer, where nobody else can read it.
//!
//! It is apart from the key for phones, so that neither opens the other's
//! door. Each project has its own: who reads the refs of two repositories
//! cannot tell that it is the same computer, and ending it in one leaves the
//! other alone. One gwt at a time holds it, and with it the connections.

use std::path::Path;

use super::seal::{ComputerKey, KEY_BYTES};
use crate::{
    mobile_coordinator::storage::{
        has_repository_marker, open_directory, LockedDirectory, StoreError,
    },
    mobile_host::{
        link::{private_directory, read_optional, write_private},
        mailbox::SeenConnections,
    },
};

const KEY_FILE: &str = "key";
const SEEN_FILE: &str = "seen.json";

pub struct Keyring {
    store: LockedDirectory,
    pub key: ComputerKey,
    /// Calls that were read. It outlasts gwt, or the last ones could be sent
    /// again to one that just started.
    pub seen: SeenConnections,
}

impl Keyring {
    /// Whether this computer has a key for `project`.
    pub fn exists(home: &Path, project: &str) -> bool {
        let directory = home.join(".gwt/direct").join(project);
        directory.join(KEY_FILE).exists()
    }

    /// The key of this computer, which is made the first time. Refused when
    /// another user can read it, or another gwt holds it.
    pub fn open(home: &Path, project: &str) -> Result<Self, StoreError> {
        let directory = private_directory(home, &["direct", project])?;
        if has_repository_marker(&directory)? {
            return Err(StoreError::UnsafeStorage);
        }
        let store = LockedDirectory::lock_directory(&directory, open_directory(&directory)?)?;
        let key = match read_optional(&directory.join(KEY_FILE))? {
            Some(bytes) => {
                let bytes: &[u8; KEY_BYTES] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| StoreError::UnsafeStorage)?;
                ComputerKey::from_bytes(bytes)
            }
            None => {
                let (key, bytes) = ComputerKey::generate().map_err(std::io::Error::other)?;
                write_private(&store, KEY_FILE, bytes.as_slice())?;
                key
            }
        };
        let seen = match read_optional(&directory.join(SEEN_FILE))? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other)?,
            None => SeenConnections::default(),
        };
        Ok(Self { store, key, seen })
    }

    /// Must succeed before a call that was read is answered.
    pub fn keep_seen(&self) -> Result<(), StoreError> {
        let bytes = serde_json::to_vec(&self.seen).map_err(std::io::Error::other)?;
        write_private(&self.store, SEEN_FILE, &bytes)
    }

    /// Give the key up. The next one is another computer to everybody.
    pub fn forget(self) -> Result<(), StoreError> {
        for name in [KEY_FILE, SEEN_FILE] {
            match std::fs::remove_file(self.store.checked_path()?.join(name)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into())
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct_talk::{
        letter::{Call, LetterError, Pair},
        store::Other,
    };

    fn pair<'a>(key: &'a ComputerKey, other: &'a Other) -> Pair<'a> {
        Pair {
            key,
            me: "akio",
            other,
            repository: "R_7",
        }
    }

    #[test]
    fn the_key_stays_until_it_is_forgotten() {
        let home = tempfile::tempdir().unwrap();
        let first = Keyring::open(home.path(), "one").unwrap();
        let id = first.key.id();
        assert!(
            Keyring::open(home.path(), "one").is_err(),
            "one gwt at a time"
        );
        drop(first);
        let again = Keyring::open(home.path(), "one").unwrap();
        assert_eq!(again.key.id(), id);
        again.forget().unwrap();
        assert_ne!(Keyring::open(home.path(), "one").unwrap().key.id(), id);
    }

    #[test]
    fn each_project_has_a_key_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let one = Keyring::open(home.path(), "one").unwrap();
        let two = Keyring::open(home.path(), "two").unwrap();
        assert_ne!(one.key.id(), two.key.id());
    }

    #[test]
    fn a_call_that_was_read_is_refused_also_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let mut here = Keyring::open(home.path(), "one").unwrap();
        let caller = ComputerKey::generate().unwrap().0;
        let of = |key: &ComputerKey| Other {
            account: "akio".into(),
            computer: key.id(),
        };
        let (here_id, caller_id) = (of(&here.key), of(&caller));
        let call = Call {
            connection_id: uuid::Uuid::new_v4(),
            at: 1_800_000_000,
            sdp: "v=0".into(),
        };
        let (letter, _) = pair(&caller, &here_id).write_call(call).unwrap();
        pair(&here.key, &caller_id)
            .read_call(&letter, &mut here.seen, 1_800_000_000)
            .unwrap();
        here.keep_seen().unwrap();
        drop(here);

        let mut here = Keyring::open(home.path(), "one").unwrap();
        let again = pair(&here.key, &caller_id).read_call(&letter, &mut here.seen, 1_800_000_000);
        assert_eq!(again, Err(LetterError::Replayed));
    }

    #[cfg(unix)]
    #[test]
    fn a_key_that_others_can_read_is_not_used() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = tempfile::tempdir().unwrap();
        drop(Keyring::open(home.path(), "one").unwrap());
        let key = home.path().join(".gwt/direct/one").join(KEY_FILE);
        let mode = |mode| std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode));
        mode(0o644).unwrap();
        assert!(Keyring::open(home.path(), "one").is_err());
        mode(0o600).unwrap();
        std::fs::write(&key, b"short").unwrap();
        assert!(Keyring::open(home.path(), "one").is_err());
    }
}
