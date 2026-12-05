//! Labels that take a sender's mail automatically (R9 10.5, owner request): a label lists
//! sender addresses; a message from one of them gets the label (its IMAP keyword) when it is
//! indexed, which happens once, soon after it arrives by any path. Adding an address also
//! labels the account's mail already there from it. Taking the label off one message keeps it
//! off: a message is matched only once.

use rusqlite::{OptionalExtension, params};

use crate::{AccountId, Store, StoreError};

/// The account's messages whose indexed sender is `?2` (already lower case).
const FROM_SENDER: &str = "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id
     JOIN message_index i ON i.message_id = m.id
     WHERE f.account_id = ?1 AND lower(i.from_address) = ?2";

impl Store {
    /// The sender addresses of each of the account's labels, as (label id, address).
    pub fn label_senders(&self, account: AccountId) -> Result<Vec<(i64, String)>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT s.label_id, s.address FROM label_senders s JOIN labels l ON l.id = s.label_id
             WHERE l.account_id = ?1 ORDER BY s.label_id, s.address",
        )?;
        let rows = statement.query_map([account.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Adds `address` (any case) to one of the account's labels and labels the account's mail
    /// already there from it; returns how many messages took the label now.
    pub fn add_label_sender(
        &mut self,
        (account, label): (AccountId, i64),
        address: &str,
    ) -> Result<usize, StoreError> {
        let address = address.to_lowercase();
        let transaction = self.immediate()?;
        let name: String = transaction
            .query_row(
                "SELECT name FROM labels WHERE id = ?1 AND account_id = ?2",
                params![label, account.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        transaction.execute(
            "INSERT OR IGNORE INTO label_senders (label_id, address) VALUES (?1, ?2)",
            params![label, address],
        )?;
        let labelled = transaction.execute(
            &format!("INSERT OR IGNORE INTO keywords (message_id, keyword) SELECT id, ?3 FROM ({FROM_SENDER})"),
            params![account.0, address, name],
        )?;
        transaction.commit()?;
        Ok(labelled)
    }

    /// Takes `address` off one of the account's labels (mail already labelled stays labelled).
    pub fn remove_label_sender(
        &mut self,
        (account, label): (AccountId, i64),
        address: &str,
    ) -> Result<(), StoreError> {
        let removed = self.connection.execute(
            "DELETE FROM label_senders WHERE address = ?2 AND label_id =
             (SELECT id FROM labels WHERE id = ?1 AND account_id = ?3)",
            params![label, address.to_lowercase(), account.0],
        )?;
        if removed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Gives message `id` every label of its account that lists its sender; returns how many
    /// labels it took. Called once, when the message is indexed.
    pub fn apply_label_senders(&mut self, id: i64) -> Result<usize, StoreError> {
        Ok(self.connection.execute(
            "INSERT OR IGNORE INTO keywords (message_id, keyword)
             SELECT m.id, l.name FROM messages m JOIN folders f ON f.id = m.folder_id
             JOIN message_index i ON i.message_id = m.id
             JOIN labels l ON l.account_id = f.account_id
             JOIN label_senders s ON s.label_id = l.id AND s.address = lower(i.from_address)
             WHERE m.id = ?1",
            [id],
        )?)
    }
}
