//! Where an App's private key is kept: the credential store of the OS
//! (FR-009). A computer without one cannot use Apps, and nothing falls back
//! to a file. The values never appear in an error or a log.

/// The service name of every App key in the credential store.
pub const SERVICE: &str = "gwt.github-app";

const UNAVAILABLE: &str =
    "This computer has no credential store that gwt can use, so agents cannot have their own GitHub App here.";

pub trait SecretStore {
    fn put(&self, name: &str, secret: &str) -> Result<(), String>;
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    /// Deleting a key that is not there succeeds.
    fn delete(&self, name: &str) -> Result<(), String>;

    /// Write, read and delete a test value before anything is made on GitHub.
    fn probe(&self) -> Result<(), String> {
        let name = format!("probe-{}", uuid::Uuid::new_v4());
        let value = uuid::Uuid::new_v4().to_string();
        self.put(&name, &value)?;
        let read = self.get(&name);
        self.delete(&name)?;
        match read? {
            Some(read) if read == value => Ok(()),
            _ => Err("The credential store did not return what gwt saved in it.".to_string()),
        }
    }
}

/// Why this computer cannot keep a key, or `None` when it can.
pub fn unavailable() -> Option<String> {
    (!cfg!(any(target_os = "macos", windows))).then(|| UNAVAILABLE.to_string())
}

/// The credential store of this computer. Tests and an overridden home never
/// reach the person's own store.
pub struct OsSecretStore;

impl OsSecretStore {
    fn ready(name: &str) -> Result<(), String> {
        let safe = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        if cfg!(any(test, feature = "test-gh-guard"))
            || gwt_config::home::gwt_home_override().is_some()
            || !safe
        {
            return Err(UNAVAILABLE.to_string());
        }
        Ok(())
    }
}

impl SecretStore for OsSecretStore {
    fn put(&self, name: &str, secret: &str) -> Result<(), String> {
        Self::ready(name)?;
        os::put(name, secret)
    }

    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Self::ready(name)?;
        os::get(name)
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        Self::ready(name)?;
        os::delete(name)
    }
}

#[cfg(target_os = "macos")]
#[path = "keys_macos.rs"]
mod os;
#[cfg(windows)]
#[path = "keys_windows.rs"]
mod os;
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    use super::UNAVAILABLE;

    pub fn put(_name: &str, _secret: &str) -> Result<(), String> {
        Err(UNAVAILABLE.to_string())
    }
    pub fn get(_name: &str) -> Result<Option<String>, String> {
        Err(UNAVAILABLE.to_string())
    }
    pub fn delete(_name: &str) -> Result<(), String> {
        Err(UNAVAILABLE.to_string())
    }
}
