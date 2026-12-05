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

/// Which door a sign-in comes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Door {
    /// IMAP or SMTP submission: a mail app.
    MailApp,
    /// The webmail, which asks for the second step itself.
    Webmail,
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
        credentials: (Option<Address>, Secret<String>),
        peer: IpAddr,
    ) -> Result<Session, Refusal> {
        let account = self.throttled(credentials, (peer, Door::MailApp)).await?;
        let mut shared = lock(&self.shared);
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

    /// The webmail's password check (R9 10.4): the normal password always (the webmail asks
    /// for the second step itself), the same throttle, and no connection slot held, since the
    /// webmail keeps sessions of its own.
    pub async fn check_password(
        &self,
        credentials: (Option<Address>, Secret<String>),
        peer: IpAddr,
    ) -> Result<AccountId, Refusal> {
        self.throttled(credentials, (peer, Door::Webmail)).await
    }

    /// The password check and throttle every sign-in shares.
    async fn throttled(
        &self,
        (address, password): (Option<Address>, Secret<String>),
        (peer, door): (IpAddr, Door),
    ) -> Result<AccountId, Refusal> {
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
        let account = self.verify((address, password), door).await?;
        let Some(account) = account else {
            lock(&self.shared)
                .throttle
                .failed(&subjects, Instant::now());
            tracing::warn!(component = "auth", "a sign-in failed");
            self.count_failure().await;
            return Err(Refusal::Wrong);
        };
        lock(&self.shared).throttle.succeeded(&subjects);
        Ok(account)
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

    /// The account, if the password is right. An unknown address costs the same time. A mail
    /// app's sign-in to an account with two-step sign-in on (D-261) takes an app password and
    /// never the normal one; the hash still runs, so the answer takes as long.
    async fn verify(
        &self,
        (address, password): (Option<Address>, Secret<String>),
        door: Door,
    ) -> Result<Option<AccountId>, Refusal> {
        let (store, hasher) = (Arc::clone(&self.store), Arc::clone(&self.hasher));
        let checked = spawn_blocking(move || {
            let mut app_password = None;
            let found = match &address {
                Some(address) => {
                    let mut store = lock(&store);
                    if door == Door::MailApp && store.two_step_enabled(address)? {
                        app_password = Some(store.app_password_account(
                            address,
                            password.expose(),
                            unix_time(),
                        )?);
                        None
                    } else {
                        let hash = store.password_hash(address)?;
                        store.find_account(address)?.zip(hash)
                    }
                }
                None => None,
            };
            if let Some(account) = app_password {
                let _same_time = hasher.verify(&password, None);
                return Ok((account, Ok(account.is_some())));
            }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    /// Regression (break-test 2026-12-05): with every IMAP slot of an account taken, the
    /// webmail's sign-in was refused as busy.
    #[tokio::test]
    async fn the_password_check_holds_no_connection_slot() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        store
            .ensure_primary_domain("rsalehin24.me", 1)
            .expect("domain");
        let address = Address::parse("mail@rsalehin24.me").expect("address");
        store.create_account(&address, 1).expect("account");
        let hasher = Arc::new(PasswordHasher::new());
        let password = || Secret::new("correct horse".to_owned());
        let hash = hasher.hash(&password()).expect("hash");
        store
            .set_password_hash(&address, &hash, 1)
            .expect("password");
        let sign_in = SignIn::new(Arc::new(Mutex::new(store)), hasher);
        let peer: IpAddr = "192.0.2.1".parse().expect("ip");
        let credentials = || (Some(address.clone()), password());

        let mut held = Vec::new();
        for _ in 0..PER_ACCOUNT {
            held.push(sign_in.check(credentials(), peer).await.expect("slot"));
        }
        assert!(matches!(
            sign_in.check(credentials(), peer).await,
            Err(Refusal::Busy)
        ));
        let account = sign_in
            .check_password(credentials(), peer)
            .await
            .expect("webmail sign-in");
        assert_eq!(held.first().map(|session| session.account), Some(account));
    }

    /// D-261: with two-step sign-in on, mail apps take only an app password and the webmail
    /// only the normal one (it asks for the code itself).
    #[tokio::test]
    async fn two_step_accounts_open_mail_apps_with_app_passwords_only() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        store
            .ensure_primary_domain("rsalehin24.me", 1)
            .expect("domain");
        let address = Address::parse("mail@rsalehin24.me").expect("address");
        let account = store.create_account(&address, 1).expect("account");
        let hasher = Arc::new(PasswordHasher::new());
        let normal = || Secret::new("correct horse".to_owned());
        let app = || Secret::new("app-password-for-phone".to_owned());
        let hash = hasher.hash(&normal()).expect("hash");
        store
            .set_password_hash(&address, &hash, 1)
            .expect("password");
        store.offer_two_step(account, "sealed", 1).expect("offer");
        store.enable_two_step(account, (1, &[]), 1).expect("enable");
        store
            .create_app_password(account, ("Phone", app().expose()), 1)
            .expect("app password");
        let sign_in = SignIn::new(Arc::new(Mutex::new(store)), hasher);
        let peer: IpAddr = "192.0.2.1".parse().expect("ip");
        let with = |password: Secret<String>| (Some(address.clone()), password);

        assert!(matches!(
            sign_in.check(with(normal()), peer).await,
            Err(Refusal::Wrong)
        ));
        assert_eq!(
            sign_in.check(with(app()), peer).await.expect("app").account,
            account
        );
        assert_eq!(
            sign_in
                .check_password(with(normal()), peer)
                .await
                .expect("webmail"),
            account
        );
        assert!(matches!(
            sign_in.check_password(with(app()), peer).await,
            Err(Refusal::Wrong)
        ));
    }
}
