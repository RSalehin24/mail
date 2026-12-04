//! Checking passwords for the mail listeners: throttled, with the slow hash done away from
//! the store, and counting how many connections each account holds.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use mailadmin_auth::{PasswordHasher, Subject, Throttle};
use mailadmin_core::{Address, Secret};
use mailadmin_store::{AccountId, Event, Store};
use tokio::task::spawn_blocking;

use crate::local_delivery::unix_time;
use crate::permits::client_of;

/// Connections one account may hold at once (03-PROTOCOLS section 8).
pub(crate) const PER_ACCOUNT: usize = 15;

/// Why a sign-in was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Wrong address or password.
    Wrong,
    /// Too many recent failures; nothing was checked.
    Wait,
    /// The account already has its share of connections.
    Busy,
    /// The server could not check.
    Unavailable,
}

#[derive(Debug, Default)]
struct Shared {
    throttle: Throttle,
    connections: HashMap<AccountId, usize>,
}

/// Sign-in for every listener that takes passwords.
#[derive(Debug, Clone)]
pub struct SignIn {
    store: Arc<Mutex<Store>>,
    hasher: Arc<PasswordHasher>,
    shared: Arc<Mutex<Shared>>,
    /// One sign-in at a time, so that each sees the failures before it. Hashing is one at a
    /// time anyway.
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// A signed-in connection; dropping it frees the account's slot.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) account: AccountId,
    shared: Arc<Mutex<Shared>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut shared = lock(&self.shared);
        if let Some(held) = shared.connections.get_mut(&self.account) {
            *held = held.saturating_sub(1);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Both guarded values stay consistent if a holder panicked.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SignIn {
    /// Sign-in against the accounts of `store`. The hasher is shared with the dashboard so
    /// that only one password hash runs at a time.
    #[must_use]
    pub fn new(store: Arc<Mutex<Store>>, hasher: Arc<PasswordHasher>) -> Self {
        Self {
            store,
            hasher,
            shared: Arc::default(),
            turn: Arc::default(),
        }
    }

    pub(crate) async fn check(
        &self,
        (address, password): (Option<Address>, Secret<String>),
        peer: IpAddr,
    ) -> Result<Session, Refusal> {
        // A single IPv6 host can use any address of its /64.
        let mut subjects = vec![Subject::Client(client_of(peer))];
        if let Some(address) = &address {
            subjects.push(Subject::Account(address.as_str().to_owned()));
        }
        let _turn = self.turn.lock().await;
        if lock(&self.shared)
            .throttle
            .blocked_for(&subjects, Instant::now())
            .is_some()
        {
            return Err(Refusal::Wait);
        }
        let account = self.verify(address, password).await?;
        let Some(account) = account else {
            lock(&self.shared)
                .throttle
                .failed(&subjects, Instant::now());
            tracing::warn!(component = "auth", "a sign-in failed");
            self.count_failure().await;
            return Err(Refusal::Wrong);
        };
        let mut shared = lock(&self.shared);
        shared.throttle.succeeded(&subjects);
        let held = shared.connections.entry(account).or_default();
        if *held >= PER_ACCOUNT {
            return Err(Refusal::Busy);
        }
        *held += 1;
        Ok(Session {
            account,
            shared: Arc::clone(&self.shared),
        })
    }

    /// The webmail's sign-in (R9 10.4): the same throttle and hash as the mail listeners, but
    /// no connection slot is held afterwards (the webmail keeps its own sessions).
    pub async fn check_password(
        &self,
        (address, password): (Option<Address>, Secret<String>),
        peer: IpAddr,
    ) -> Result<AccountId, Refusal> {
        self.check((address, password), peer)
            .await
            .map(|session| session.account)
    }

    /// Counts a failed sign-in for the monitors (7.9); a store failure only costs the count.
    async fn count_failure(&self) {
        let store = Arc::clone(&self.store);
        let noted =
            spawn_blocking(move || lock(&store).note_event(Event::SignInFailure, unix_time()))
                .await;
        if !matches!(noted, Ok(Ok(()))) {
            tracing::warn!(component = "auth", "a failed sign-in was not counted");
        }
    }

    /// The account, if the password is right. An unknown address costs the same time.
    async fn verify(
        &self,
        address: Option<Address>,
        password: Secret<String>,
    ) -> Result<Option<AccountId>, Refusal> {
        let (store, hasher) = (Arc::clone(&self.store), Arc::clone(&self.hasher));
        let checked = spawn_blocking(move || {
            let found = match &address {
                Some(address) => {
                    let store = lock(&store);
                    let hash = store.password_hash(address)?;
                    store.find_account(address)?.zip(hash)
                }
                None => None,
            };
            // The store is not locked while the hash runs.
            let stored = found.as_ref().map(|(_, hash)| hash.as_str());
            let matches = hasher.verify(&password, stored);
            Ok::<_, mailadmin_store::StoreError>((found.map(|(account, _)| account), matches))
        })
        .await;
        match checked {
            Ok(Ok((account, Ok(true)))) => Ok(account),
            Ok(Ok((_, Ok(false)))) => Ok(None),
            Ok(Ok((_, Err(error)))) => {
                tracing::error!(component = "auth", %error, "password check failed");
                Err(Refusal::Unavailable)
            }
            Ok(Err(error)) => {
                tracing::error!(component = "auth", %error, "account lookup failed");
                Err(Refusal::Unavailable)
            }
            Err(_) => Err(Refusal::Unavailable),
        }
    }
}
