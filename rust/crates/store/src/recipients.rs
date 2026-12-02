//! Which account receives mail for an address.

use mailadmin_core::{Address, Route, route};
use rusqlite::OptionalExtension;

use crate::{AccountId, Store, StoreError};

impl Store {
    /// The account that mail for `recipient` goes to, or `None` when we do not accept it.
    /// `postmaster` is the mailbox that answers for `postmaster@` and `abuse@`.
    pub fn resolve_recipient(
        &self,
        recipient: &str,
        postmaster: &Address,
    ) -> Result<Option<AccountId>, StoreError> {
        let Some(primary) = self.primary_domain()? else {
            return Ok(None);
        };
        let address = match route(recipient, &primary) {
            Some(Route::Postmaster) => postmaster.clone(),
            Some(Route::Administrative { domain }) if self.has_domain(&domain)? => {
                postmaster.clone()
            }
            // An account can only exist in a domain of the table, so the lookup covers both.
            Some(Route::Mailbox { local, domain }) => {
                match Address::parse(&format!("{local}@{domain}")) {
                    Ok(address) => address,
                    Err(_) => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        self.find_account(&address)
    }

    pub(crate) fn primary_domain(&self) -> Result<Option<String>, StoreError> {
        let name = self
            .connection
            .query_row("SELECT name FROM domains WHERE is_primary = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(name)
    }

    /// Whether mail for `name` (lower case) is ours, whatever state the domain is in.
    pub fn has_domain(&self, name: &str) -> Result<bool, StoreError> {
        let found: Option<i64> = self
            .connection
            .query_row("SELECT 1 FROM domains WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(found.is_some())
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{address, fixture};

    #[test]
    fn mail_reaches_the_account_behind_each_spelling_and_nothing_else() {
        let fixture = fixture();
        let store = &fixture.store;
        let mail = address("mail@rsalehin24.me");
        let account = store.find_account(&mail).expect("query");
        assert!(account.is_some());
        for accepted in [
            "mail@rsalehin24.me",
            "MAIL+news@RSalehin24.me",
            "mail@delivery.rsalehin24.me",
            "postmaster",
            "postmaster@rsalehin24.me",
            "abuse@delivery.rsalehin24.me",
        ] {
            let found = store.resolve_recipient(accepted, &mail).expect("resolve");
            assert_eq!(found, account, "{accepted}");
        }
        for refused in [
            "nobody@rsalehin24.me",
            "mail@example.org",
            "postmaster@example.org",
            "abuse@club.rsalehin24.me",
            "ma/il@rsalehin24.me",
            "../mail@rsalehin24.me",
            "mail",
        ] {
            let found = store.resolve_recipient(refused, &mail).expect("resolve");
            assert_eq!(found, None, "{refused}");
        }
    }

    #[test]
    fn a_postmaster_mailbox_that_does_not_exist_accepts_nothing() {
        let fixture = fixture();
        let missing = address("admin@rsalehin24.me");
        let found = fixture.store.resolve_recipient("postmaster", &missing);
        assert_eq!(found.expect("resolve"), None);
    }
}
