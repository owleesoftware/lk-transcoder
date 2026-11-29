//! Where the API key is kept: the system's credential store, and nowhere else.
//! The key is never written to a file, a log, the view or an error's text.

use std::sync::Mutex;

use engine::api::Credentials;
use serde::{Deserialize, Serialize};
use url::Url;

/// The name under which the key is kept in the system's store.
pub const SERVICE: &str = "Lightkeeper Transcoder";
pub const ACCOUNT: &str = "transcoder";

/// What can go wrong with the store. The text never holds the secret, nor
/// the store's own words (which could quote what it holds).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StoreError {
    #[error("the system's credential store cannot be used")]
    Unavailable,
    #[error("what the credential store holds for this app cannot be read")]
    Unreadable,
}

pub trait CredentialStore: Send + Sync {
    fn load(&self) -> Result<Option<Credentials>, StoreError>;
    fn save(&self, credentials: &Credentials) -> Result<(), StoreError>;
    fn clear(&self) -> Result<(), StoreError>;
}

/// The secret as it is kept: `{"server", "key", "account"}`.
#[derive(Serialize, Deserialize)]
struct Secret {
    server: String,
    key: String,
    account: String,
}

/// The system's store: the Credential Manager on Windows, the Keychain on a Mac.
pub struct Keyring {
    service: String,
}

impl Keyring {
    /// The app's entry: service `SERVICE`, account `ACCOUNT`.
    pub fn new() -> Keyring {
        Keyring::with_service(SERVICE)
    }

    /// An entry under another service, for the tests that use the real store.
    #[doc(hidden)]
    pub fn with_service(service: &str) -> Keyring {
        Keyring {
            service: service.to_owned(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry, StoreError> {
        keyring::Entry::new(&self.service, ACCOUNT).map_err(|_| StoreError::Unavailable)
    }
}

impl Default for Keyring {
    fn default() -> Self {
        Keyring::new()
    }
}

impl CredentialStore for Keyring {
    fn load(&self) -> Result<Option<Credentials>, StoreError> {
        let text = match self.entry()?.get_password() {
            Ok(text) => text,
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(keyring::Error::BadEncoding(_)) => return Err(StoreError::Unreadable),
            Err(_) => return Err(StoreError::Unavailable),
        };
        let secret: Secret = serde_json::from_str(&text).map_err(|_| StoreError::Unreadable)?;
        let server = Url::parse(&secret.server).map_err(|_| StoreError::Unreadable)?;
        Ok(Some(Credentials {
            server,
            key: secret.key,
            account: secret.account,
        }))
    }

    fn save(&self, credentials: &Credentials) -> Result<(), StoreError> {
        let secret = Secret {
            server: credentials.server.as_str().to_owned(),
            key: credentials.key.clone(),
            account: credentials.account.clone(),
        };
        let text = serde_json::to_string(&secret).map_err(|_| StoreError::Unavailable)?;
        self.entry()?
            .set_password(&text)
            .map_err(|_| StoreError::Unavailable)
    }

    fn clear(&self) -> Result<(), StoreError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(StoreError::Unavailable),
        }
    }
}

/// A store in memory, for tests.
#[derive(Default)]
pub struct Memory {
    held: Mutex<Option<Credentials>>,
}

impl CredentialStore for Memory {
    fn load(&self) -> Result<Option<Credentials>, StoreError> {
        Ok(self.held.lock().expect("the store's lock").clone())
    }

    fn save(&self, credentials: &Credentials) -> Result<(), StoreError> {
        *self.held.lock().expect("the store's lock") = Some(credentials.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), StoreError> {
        *self.held.lock().expect("the store's lock") = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        Credentials {
            server: Url::parse("http://localhost:8349/").unwrap(),
            key: "lk_test_key".into(),
            account: "ana".into(),
        }
    }

    #[test]
    fn memory_keeps_and_forgets() {
        let store = Memory::default();
        assert!(store.load().unwrap().is_none());
        store.save(&credentials()).unwrap();
        let held = store.load().unwrap().expect("the credentials");
        assert_eq!(held.server, credentials().server);
        assert_eq!(held.key, "lk_test_key");
        assert_eq!(held.account, "ana");
        store.clear().unwrap();
        assert!(store.load().unwrap().is_none());
    }

    /// Touches the real store of the machine it runs on, under a service of
    /// its own: run it by hand with
    /// `cargo test -p lk-transcoder --lib keyring_round_trip -- --ignored`.
    #[test]
    #[ignore = "uses the system's credential store"]
    fn keyring_round_trip() {
        /// Removes the test's entry however the test ends.
        struct Removes(Keyring);
        impl Drop for Removes {
            fn drop(&mut self) {
                let _ = self.0.clear();
            }
        }
        let store = Removes(Keyring::with_service(
            "Lightkeeper Transcoder round trip test",
        ));
        let store = &store.0;
        store.clear().unwrap();
        store.save(&credentials()).unwrap();
        let held = store.load().unwrap().expect("the credentials");
        assert_eq!(held.key, "lk_test_key");
        assert_eq!(held.account, "ana");
        store.clear().unwrap();
        assert!(store.load().unwrap().is_none());
        store.clear().unwrap();
    }
}
