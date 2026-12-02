//! Forwarding rules: mail for an address of ours re-sent to an outside address (03-PROTOCOLS
//! section 1.3, 04-DOMAINS). Rules are kept per full address.

use mailadmin_core::{Address, Route, route};
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError};

/// Where mail for an address goes besides, or instead of, its mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forwarding {
    /// The address of ours the rule is for; forwarded mail is sent in its name.
    pub address: Address,
    /// The outside address it goes to.
    pub destination: Address,
    /// Whether the mailbox (if there is one) keeps a copy.
    pub keep_local: bool,
}

impl Store {
    /// Adds or replaces the rule for `rule.address`, enabled. The address must be an ordinary
    /// mailbox name of one of our domains, and the destination must not lead back here, also
    /// not through a delivery alias, or mail would go round in circles through the relay.
    pub fn set_forwarding(&mut self, rule: &Forwarding, now: i64) -> Result<(), StoreError> {
        self.check_forwarding(rule)?;
        self.connection.execute(
            "INSERT INTO forwarding_rules (address, destination, enabled, keep_local, created, updated)
             VALUES (?1, ?2, 1, ?3, ?4, ?4)
             ON CONFLICT (address) DO UPDATE SET destination = ?2, enabled = 1,
                 keep_local = ?3, updated = ?4",
            params![rule.address.as_str(), rule.destination.as_str(), rule.keep_local, now],
        )?;
        Ok(())
    }

    /// Refuses a rule that is not from an ordinary mailbox name of ours or that leads back here.
    pub(crate) fn check_forwarding(&self, rule: &Forwarding) -> Result<(), StoreError> {
        if !self.has_domain(rule.address.domain())? {
            return Err(StoreError::UnknownDomain);
        }
        let primary = self.primary_domain()?.unwrap_or_default();
        let is_mailbox_name = matches!(
            route(rule.address.as_str(), &primary),
            Some(Route::Mailbox { .. })
        );
        if !is_mailbox_name || self.leads_here(&rule.destination, &primary)? {
            return Err(StoreError::InvalidForwarding);
        }
        Ok(())
    }

    /// Whether mail for `address` would come to this server.
    fn leads_here(&self, address: &Address, primary: &str) -> Result<bool, StoreError> {
        let domain = match route(address.as_str(), primary) {
            Some(Route::Mailbox { domain, .. } | Route::Administrative { domain }) => domain,
            Some(Route::Postmaster) | None => return Ok(true),
        };
        // Any name under the primary domain may point here (delivery aliases, new subdomains).
        let under_primary = |name: &str| name == primary || name.ends_with(&format!(".{primary}"));
        Ok(under_primary(&domain)
            || under_primary(address.domain())
            || self.has_domain(&domain)?
            || self.has_domain(address.domain())?)
    }

    /// The enabled rule for mail to `recipient` (after the plus-tag and delivery-alias rules).
    pub fn forwarding_for(&self, recipient: &str) -> Result<Option<Forwarding>, StoreError> {
        let Some(primary) = self.primary_domain()? else {
            return Ok(None);
        };
        let Some(Route::Mailbox { local, domain }) = route(recipient, &primary) else {
            return Ok(None);
        };
        let Ok(address) = Address::parse(&format!("{local}@{domain}")) else {
            return Ok(None);
        };
        let found: Option<(String, bool)> = self
            .connection
            .query_row(
                "SELECT destination, keep_local FROM forwarding_rules
                 WHERE address = ?1 AND enabled = 1",
                [address.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((destination, keep_local)) = found else {
            return Ok(None);
        };
        let destination = Address::parse(&destination).map_err(|_| StoreError::Corrupt)?;
        Ok(Some(Forwarding {
            address,
            destination,
            keep_local,
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::StoreError;
    use crate::tests::{NOW, address, fixture};

    use super::Forwarding;

    fn rule(from: &str, to: &str) -> Forwarding {
        Forwarding {
            address: address(from),
            destination: address(to),
            keep_local: false,
        }
    }

    #[test]
    fn a_rule_is_found_through_tags_and_can_be_replaced() {
        let mut fixture = fixture();
        let store = &mut fixture.store;
        store
            .set_forwarding(&rule("shop@rsalehin24.me", "me@gmail.com"), NOW)
            .expect("set");
        let found = store
            .forwarding_for("Shop+orders@RSalehin24.me")
            .expect("find");
        assert_eq!(found, Some(rule("shop@rsalehin24.me", "me@gmail.com")));
        let mut replaced = rule("shop@rsalehin24.me", "other@gmail.com");
        replaced.keep_local = true;
        store.set_forwarding(&replaced, NOW).expect("replace");
        assert_eq!(
            store.forwarding_for("shop@rsalehin24.me").expect("find"),
            Some(replaced)
        );
        assert_eq!(
            store.forwarding_for("none@rsalehin24.me").expect("find"),
            None
        );
    }

    #[test]
    fn rules_must_lead_from_our_domains_to_others() {
        let mut fixture = fixture();
        let store = &mut fixture.store;
        let foreign = store.set_forwarding(&rule("a@example.org", "b@gmail.com"), NOW);
        assert!(matches!(foreign, Err(StoreError::UnknownDomain)));
        for (from, to) in [
            ("a@rsalehin24.me", "b@rsalehin24.me"),
            ("a@rsalehin24.me", "b@delivery.rsalehin24.me"),
            ("a@rsalehin24.me", "b@foo.delivery.rsalehin24.me"),
            ("a@rsalehin24.me", "b@unlisted.rsalehin24.me"),
            ("postmaster@rsalehin24.me", "b@gmail.com"),
            ("abuse@rsalehin24.me", "b@gmail.com"),
        ] {
            let refused = store.set_forwarding(&rule(from, to), NOW);
            assert!(
                matches!(refused, Err(StoreError::InvalidForwarding)),
                "{from} {to}"
            );
        }
    }
}
