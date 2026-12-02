//! The relay as the owner saved it in the dashboard (D-195): the queue worker and the
//! dashboard's tests read it here, unsealing the login only when it is used.

use std::sync::{Arc, Mutex};

use mailadmin_core::Secret;
use mailadmin_net::{RelaySettings, RelaySource, RelayTimeouts};
use mailadmin_store::{SavedRelay, Store};
use rustls::ClientConfig;

use crate::SecretKeys;

/// Sealing purpose of the relay login, as the old dashboard used it.
pub(crate) const CREDENTIAL_PURPOSE: &str = "relay-credential";

/// The saved relay, read from the store at each use.
#[derive(Debug, Clone)]
pub struct SavedRelaySource {
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
    hello: String,
    tls: Arc<ClientConfig>,
}

impl SavedRelaySource {
    /// The relay saved in `store`, unsealed with `keys`; `hello` is this server's name for
    /// `EHLO`, `tls` the trusted roots.
    #[must_use]
    pub fn new(
        store: Arc<Mutex<Store>>,
        keys: Arc<SecretKeys>,
        (hello, tls): (&str, Arc<ClientConfig>),
    ) -> Self {
        Self {
            store,
            keys,
            hello: hello.to_owned(),
            tls,
        }
    }

    /// The saved relay with its sealed fields, if any.
    pub(crate) fn saved(&self) -> Option<SavedRelay> {
        let store = self.store.lock().ok()?;
        store.relay().ok().flatten()
    }

    /// The settings of a saved relay, its login unsealed.
    pub(crate) fn settings(&self, saved: &SavedRelay) -> Option<RelaySettings> {
        let bytes = self.keys.open(&saved.credential, CREDENTIAL_PURPOSE).ok()?;
        let password = String::from_utf8(bytes).ok()?;
        Some(RelaySettings {
            host: saved.host.clone(),
            port: saved.port,
            hello: self.hello.clone(),
            username: saved.username.clone(),
            password: Secret::new(password),
            tls: Arc::clone(&self.tls),
            timeouts: RelayTimeouts::default(),
        })
    }
}

impl RelaySource for SavedRelaySource {
    fn current(&self) -> Option<RelaySettings> {
        let saved = self.saved()?;
        let settings = self.settings(&saved);
        if settings.is_none() {
            tracing::error!(component = "queue", "saved relay login cannot be unsealed");
        }
        settings
    }
}
