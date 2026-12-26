//! Where secrets are kept: the credential store of the OS. A computer without
//! one cannot use Apps (FR-009), and nothing falls back to a file. The values never appear in an error or a log.

/// The service name of every App key in the credential store.
pub const SERVICE: &str = "gwt.github-app";
pub const MODEL_KEY_SERVICE: &str = "gwt.model-key";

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
pub struct OsSecretStore {
    service: &'static str,
    unavailable: &'static str,
}

impl OsSecretStore {
    /// The private keys of the GitHub Apps.
    pub const APPS: Self = Self {
        service: SERVICE,
        unavailable: UNAVAILABLE,
    };
    /// The API keys of model servers (runtime-environment-model FR-035).
    pub const MODEL_KEYS: Self = Self {
        service: MODEL_KEY_SERVICE,
        unavailable: "This computer has no credential store that gwt can use, so an API key cannot be saved here.",
    };

    /// The tokens of added Copilot accounts, by account.
    pub const COPILOT_TOKENS: Self = Self {
        service: crate::account_homes::COPILOT_KEYCHAIN_SERVICE,
        unavailable: "This computer has no credential store that gwt can use, so a Copilot account cannot be added here.",
    };

    fn ready(&self, name: &str) -> Result<(), String> {
        let safe = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        if cfg!(any(test, feature = "test-gh-guard"))
            || gwt_config::home::gwt_home_override().is_some()
            || !cfg!(any(target_os = "macos", windows))
            || !safe
        {
            return Err(self.unavailable.to_string());
        }
        Ok(())
    }
}

impl SecretStore for OsSecretStore {
    fn put(&self, name: &str, secret: &str) -> Result<(), String> {
        self.ready(name)?;
        os::put(self.service, name, secret)
    }

    fn get(&self, name: &str) -> Result<Option<String>, String> {
        self.ready(name)?;
        os::get(self.service, name)
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.ready(name)?;
        os::delete(self.service, name)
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

    pub fn put(_service: &str, _name: &str, _secret: &str) -> Result<(), String> {
        Err(UNAVAILABLE.to_string())
    }
    pub fn get(_service: &str, _name: &str) -> Result<Option<String>, String> {
        Err(UNAVAILABLE.to_string())
    }
    pub fn delete(_service: &str, _name: &str) -> Result<(), String> {
        Err(UNAVAILABLE.to_string())
    }
}
