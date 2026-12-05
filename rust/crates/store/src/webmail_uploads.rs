//! Files a webmail user attached to mail they have not sent yet (R9 10.4). Each belongs to
//! one account; compose takes them by id, and they are cleared once used or a day old.

use rusqlite::{OptionalExtension, params};

use crate::{AccountId, Store, StoreError};

/// One uploaded file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    /// The file name the user gave.
    pub name: String,
    /// Its media type.
    pub content_type: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
}

impl Store {
    /// Keeps an upload for `account`; returns its id.
    pub fn save_upload(
        &mut self,
        account: AccountId,
        upload: &Upload,
        now: i64,
    ) -> Result<i64, StoreError> {
        self.connection.execute(
            "INSERT INTO webmail_uploads (account_id, name, content_type, bytes, created)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                account.0,
                upload.name,
                upload.content_type,
                upload.bytes,
                now
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// One of the account's uploads; `NotFound` for another account's or a missing one.
    pub fn upload(&self, account: AccountId, id: i64) -> Result<Upload, StoreError> {
        self.connection
            .query_row(
                "SELECT name, content_type, bytes FROM webmail_uploads
                 WHERE id = ?1 AND account_id = ?2",
                params![id, account.0],
                |row| {
                    Ok(Upload {
                        name: row.get(0)?,
                        content_type: row.get(1)?,
                        bytes: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    /// Bytes the account holds in uploads now.
    pub fn uploaded_bytes(&self, account: AccountId) -> Result<i64, StoreError> {
        Ok(self.connection.query_row(
            "SELECT coalesce(sum(length(bytes)), 0) FROM webmail_uploads WHERE account_id = ?1",
            [account.0],
            |row| row.get(0),
        )?)
    }

    /// Removes the account's uploads `ids` (once used); ids not the account's are left alone.
    pub fn remove_uploads(&mut self, account: AccountId, ids: &[i64]) -> Result<(), StoreError> {
        for id in ids {
            self.connection.execute(
                "DELETE FROM webmail_uploads WHERE id = ?1 AND account_id = ?2",
                params![id, account.0],
            )?;
        }
        Ok(())
    }

    /// Removes every upload made before `before`.
    pub fn remove_old_uploads(&mut self, before: i64) -> Result<(), StoreError> {
        self.connection
            .execute("DELETE FROM webmail_uploads WHERE created < ?1", [before])?;
        Ok(())
    }
}
