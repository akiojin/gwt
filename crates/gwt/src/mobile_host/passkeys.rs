//! Which phones may answer with Face ID, by the passkey each one showed
//! (Issue #6476). It stands beside the devices and not among them: an earlier
//! gwt refuses a list of devices that says more than it knows.
//!
//! An entry names the phone and its key, so it holds only for that access. One
//! that cannot be read allows nothing, and is not written over.

use std::{io, path::Path};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

use crate::{
    mobile_connection::DeviceRecord, mobile_coordinator::storage::LockedDirectory,
    mobile_presence::Passkey,
};

const FILE: &str = "passkeys.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    device_id: String,
    /// The phone's own key, in Base64url.
    device_key: String,
    passkey: Passkey,
}

impl Entry {
    fn is_of(&self, device: &DeviceRecord) -> bool {
        self.device_id == device.id() && self.device_key == key_of(device)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema_version: u32,
    passkeys: Vec<Entry>,
}

fn key_of(device: &DeviceRecord) -> String {
    URL_SAFE_NO_PAD.encode(device.public_key())
}

fn read(directory: &Path) -> io::Result<Vec<Entry>> {
    use std::io::Read as _;
    let path = directory.join(FILE);
    gwt_config::home::assert_test_path(&path);
    let file = match crate::mobile_coordinator::storage::open_private_file(&path, false) {
        Ok(file) => file,
        Err(_) if !path.try_exists()? => return Ok(Vec::new()),
        Err(error) => return Err(io::Error::other(error)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    let unreadable = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
    if bytes.len() as u64 > MAX_BYTES {
        return Err(unreadable("the list of passkeys is too long".into()));
    }
    let stored: Stored =
        serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
    if stored.schema_version != SCHEMA_VERSION {
        return Err(unreadable("another gwt wrote the list of passkeys".into()));
    }
    Ok(stored.passkeys)
}

fn write(directory: &Path, passkeys: Vec<Entry>) -> io::Result<()> {
    let path = directory.join(FILE);
    gwt_config::home::assert_test_path(&path);
    // Readable by nobody else from the start.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(
        &mut file,
        &Stored {
            schema_version: SCHEMA_VERSION,
            passkeys,
        },
    )
    .map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(&path).map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(directory)?.sync_all()?;
    Ok(())
}

fn change(
    store: &LockedDirectory,
    devices: &[&DeviceRecord],
    change: impl FnOnce(&mut Vec<Entry>),
) -> io::Result<()> {
    let directory = store.checked_path().map_err(io::Error::other)?;
    let mut passkeys = read(directory)?;
    // Those of a phone whose access ended go with the next change.
    passkeys.retain(|entry| {
        devices
            .iter()
            .any(|device| !device.is_revoked() && entry.is_of(device))
    });
    change(&mut passkeys);
    write(directory, passkeys)
}

/// The passkey this phone answers with. Read it for each answer: the person
/// can take it back while the phone is connected.
pub(super) fn of(store: &LockedDirectory, device: &DeviceRecord) -> Option<Passkey> {
    if device.is_revoked() {
        return None;
    }
    let passkeys = store
        .checked_path()
        .map_err(io::Error::other)
        .and_then(read)
        .inspect_err(|error| tracing::warn!(%error, "the passkeys of phones could not be read"))
        .ok()?;
    passkeys
        .into_iter()
        .find(|entry| entry.is_of(device))
        .map(|entry| entry.passkey)
}

/// Let `device` answer with `passkey`, in the place of the one it had.
pub(super) fn allow(
    store: &LockedDirectory,
    devices: &[&DeviceRecord],
    device: &DeviceRecord,
    passkey: Passkey,
) -> io::Result<()> {
    change(store, devices, |passkeys| {
        passkeys.retain(|entry| entry.device_id != device.id());
        passkeys.push(Entry {
            device_id: device.id().to_owned(),
            device_key: key_of(device),
            passkey,
        });
    })
}

/// Take it back. The phone's other access stays.
pub(super) fn withdraw(
    store: &LockedDirectory,
    devices: &[&DeviceRecord],
    device_id: &str,
) -> io::Result<()> {
    let had = store
        .checked_path()
        .map_err(io::Error::other)
        .and_then(read)?
        .iter()
        .any(|entry| entry.device_id == device_id);
    if !had {
        return Ok(());
    }
    change(store, devices, |passkeys| {
        passkeys.retain(|entry| entry.device_id != device_id);
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;

    fn device(id: u8, key: u8, revoked: bool) -> DeviceRecord {
        serde_json::from_value(json!({
            "id": format!("00000000-0000-4000-8000-0000000000{id:02}"), "name": "iPhone",
            "public_key": [key], "project": "0123456789abcdef",
            "issued_at": 1, "expires_at": 2, "revoked": revoked,
        }))
        .unwrap()
    }

    fn passkey(id: u8) -> Passkey {
        serde_json::from_value(json!({"id": id.to_string(), "point": "a"})).unwrap()
    }

    #[test]
    fn a_passkey_holds_for_one_access_and_ends_by_itself() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(home.path());
        let directory = home.path().join("host");
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store =
            LockedDirectory::lock_directory(&directory, std::fs::File::open(&directory).unwrap())
                .unwrap();
        let (one, two) = (device(1, 1, false), device(2, 2, false));
        assert_eq!(of(&store, &one), None);
        allow(&store, &[&one, &two], &one, passkey(1)).unwrap();
        allow(&store, &[&one, &two], &two, passkey(2)).unwrap();
        assert_eq!(of(&store, &one), Some(passkey(1)));
        assert_eq!(of(&store, &two), Some(passkey(2)));

        // Another in its place, and none of a phone that only has the name.
        allow(&store, &[&one, &two], &one, passkey(3)).unwrap();
        assert_eq!(of(&store, &one), Some(passkey(3)));
        assert_eq!(of(&store, &device(1, 9, false)), None);
        assert_eq!(of(&store, &device(1, 1, true)), None);

        withdraw(&store, &[&one, &two], one.id()).unwrap();
        assert_eq!(of(&store, &one), None);
        assert_eq!(of(&store, &two), Some(passkey(2)));
        // The access of the second one ended.
        allow(&store, &[&one, &device(2, 2, true)], &one, passkey(1)).unwrap();
        assert_eq!(of(&store, &two), None);

        // What cannot be read allows nothing and stays as it is.
        std::fs::write(directory.join(FILE), "{").unwrap();
        assert_eq!(of(&store, &one), None);
        allow(&store, &[&one], &one, passkey(1)).unwrap_err();
        assert_eq!(std::fs::read(directory.join(FILE)).unwrap(), b"{");
    }
}
