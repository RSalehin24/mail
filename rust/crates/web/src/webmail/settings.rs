//! A webmail user's own settings (R9 10.5, 11-PRODUCT 4.7): display name (shown in `From`,
//! the same name the owner sees in the dashboard), signature, and password.

use std::net::IpAddr;

use mailadmin_core::{Address, Secret};
use mailadmin_store::AccountId;
use serde_json::{Value, json};

use super::{Webmail, WebmailError};
use crate::mailboxes::{MailboxError, check_text};

const NAME_MAX_BYTES: usize = 256;
const SIGNATURE_MAX_BYTES: usize = 2048;

impl Webmail {
    /// The user's address, display name and signature.
    pub fn settings(&self, account: AccountId) -> Result<Value, WebmailError> {
        let address = self.address(account)?;
        let (display_name, signature) = self.lock()?.account_settings(account)?;
        Ok(json!({ "address": address, "display_name": display_name, "signature": signature }))
    }

    /// Saves the user's display name (one line) and signature (lines of text).
    pub fn save_settings(
        &self,
        account: AccountId,
        (display_name, signature): (&str, &str),
        now: i64,
    ) -> Result<(), WebmailError> {
        let display_name = display_name.trim();
        let signature = signature.replace("\r\n", "\n");
        let lines_ok = signature.len() <= SIGNATURE_MAX_BYTES
            && signature
                .chars()
                .all(|character| character == '\n' || !character.is_control());
        if check_text(display_name, NAME_MAX_BYTES).is_err() || !lines_ok {
            return Err(WebmailError::Invalid("settings"));
        }
        self.lock()?
            .set_account_settings(account, (display_name, &signature), now)?;
        Ok(())
    }

    /// Changes the user's password after checking the current one (the same throttle as a
    /// sign-in). Every session of the account ends; a new one is returned for this browser.
    pub async fn change_password(
        &self,
        account: AccountId,
        (current, new): (Secret<String>, Secret<String>),
        (peer, now): (IpAddr, i64),
    ) -> Result<(Secret<String>, String), WebmailError> {
        let address =
            Address::parse(&self.address(account)?).map_err(|_| WebmailError::Internal)?;
        let checked = self
            .check_password((Some(address.clone()), current), peer)
            .await?;
        if checked != account {
            return Err(WebmailError::Wrong);
        }
        let mailboxes = self.mailboxes.clone();
        tokio::task::spawn_blocking(move || mailboxes.change_password(&address, &new, now))
            .await
            .map_err(|_| WebmailError::Internal)?
            .map_err(|error| match error {
                MailboxError::InvalidPassword => WebmailError::Invalid("password"),
                MailboxError::NotFound => WebmailError::NoSession,
                _ => WebmailError::Internal,
            })?;
        self.open_session(account, now)
    }
}
