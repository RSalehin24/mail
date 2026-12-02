//! Forwarding rules for the dashboard (7.6): the server forwards by itself through the relay
//! (D-175, D-177, D-200), so nothing waits on Cloudflare. The rules and codes are the old
//! helper's (`helper/forwarding.py`).

use std::sync::{Arc, Mutex, MutexGuard};

use mailadmin_core::Address;
use mailadmin_store::{Forwarding, RuleChange, RuleRow, Store, StoreError};

/// The longest destination the old rule took.
const DESTINATION_MAX: usize = 254;

/// Why forwarding work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ForwardingError {
    /// Not an address of one of our domains.
    #[error("invalid address")]
    InvalidAddress,
    /// The destination is not an address this server can send to.
    #[error("invalid forwarding destination")]
    InvalidDestination,
    /// The destination leads back to this server.
    #[error("forwarding requires external destination")]
    NotExternal,
    /// No such mailbox.
    #[error("account not found")]
    AccountNotFound,
    /// The rules changed since the client read them.
    #[error("forwarding settings changed")]
    Changed,
    /// No rule for the address.
    #[error("forwarding rule missing")]
    RuleMissing,
    /// The rule is disabled or missing, so nothing can be retried.
    #[error("forwarding rule disabled")]
    RuleDisabled,
    /// A failure the client cannot fix.
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for ForwardingError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::RevisionChanged => Self::Changed,
            StoreError::InvalidForwarding => Self::NotExternal,
            StoreError::UnknownDomain | StoreError::InvalidDomain => Self::InvalidAddress,
            _ => Self::Internal,
        }
    }
}

/// The rules and the mailboxes they may belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Every rule.
    pub rules: Vec<RuleRow>,
    /// The revision a change must name.
    pub revision: i64,
    /// Every mailbox: all of them receive mail directly.
    pub mailboxes: Vec<String>,
}

/// A destination: an outside address within the old length rule that the relay can take.
pub fn destination(text: &str) -> Result<Address, ForwardingError> {
    if text.len() > DESTINATION_MAX {
        return Err(ForwardingError::InvalidDestination);
    }
    Address::parse(text).map_err(|_| ForwardingError::InvalidDestination)
}

/// The dashboard's forwarding work.
#[derive(Debug, Clone)]
pub struct ForwardingDesk {
    store: Arc<Mutex<Store>>,
}

impl ForwardingDesk {
    /// Forwarding work over the shared store.
    #[must_use]
    pub fn new(store: Arc<Mutex<Store>>) -> Self {
        Self { store }
    }

    /// The rules, their revision and the mailboxes.
    pub fn listing(&self) -> Result<Listing, ForwardingError> {
        let store = self.lock()?;
        Ok(Listing {
            rules: store.forwarding_rules()?,
            revision: store.forwarding_revision()?,
            mailboxes: store
                .mailboxes()?
                .into_iter()
                .map(|mailbox| mailbox.address)
                .collect(),
        })
    }

    /// Sets the rule of an existing mailbox, keeping its local copy, if the rules are still at
    /// `revision`.
    pub fn save(
        &self,
        (address, target): (&Address, &Address),
        (enabled, revision): (bool, i64),
        now: i64,
    ) -> Result<(), ForwardingError> {
        let mut store = self.lock()?;
        store
            .mailbox(address)?
            .ok_or(ForwardingError::AccountNotFound)?;
        let change = RuleChange::Save {
            rule: Forwarding {
                address: address.clone(),
                destination: target.clone(),
                keep_local: true,
            },
            enabled,
        };
        Ok(store.change_forwarding(&change, revision, now)?)
    }

    /// Removes the rule of an address if the rules are still at `revision`.
    pub fn remove(
        &self,
        address: &Address,
        revision: i64,
        now: i64,
    ) -> Result<(), ForwardingError> {
        let change = RuleChange::Remove(address.as_str().to_owned());
        Ok(self.lock()?.change_forwarding(&change, revision, now)?)
    }

    /// Sends the waiting copies of an enabled rule now.
    pub fn retry(&self, address: &Address, now: i64) -> Result<(), ForwardingError> {
        if self.lock()?.retry_forwards(address.as_str(), now)? {
            Ok(())
        } else {
            Err(ForwardingError::RuleDisabled)
        }
    }

    /// The old destination check: with native forwarding there is nothing to verify, but the
    /// rule must exist.
    pub fn verify(&self, address: &Address) -> Result<(), ForwardingError> {
        let rules = self.lock()?.forwarding_rules()?;
        if rules.iter().any(|rule| rule.address == address.as_str()) {
            Ok(())
        } else {
            Err(ForwardingError::RuleMissing)
        }
    }

    /// The old local-delivery check: mail arrives directly (D-200), so the mailbox only has to
    /// exist.
    pub fn verify_local(&self, address: &Address) -> Result<(), ForwardingError> {
        self.lock()?
            .mailbox(address)?
            .map(drop)
            .ok_or(ForwardingError::AccountNotFound)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, ForwardingError> {
        self.store.lock().map_err(|_| ForwardingError::Internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_are_bounded_addresses() {
        assert!(destination("me@gmail.com").is_ok());
        assert_eq!(
            destination(&format!("{}@gmail.com", "x".repeat(250))).map(drop),
            Err(ForwardingError::InvalidDestination)
        );
        for bad in ["", "no-at", "a@b", "a b@gmail.com", "a@@gmail.com"] {
            assert_eq!(
                destination(bad).map(drop),
                Err(ForwardingError::InvalidDestination),
                "{bad}"
            );
        }
    }
}
