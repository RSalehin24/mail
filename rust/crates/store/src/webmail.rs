//! What the webmail reads and keeps (R9 10.4, 11-PRODUCT 4a): the header index and full-text
//! search of each message, pages of a folder, a label or a search, labels, and the mailbox
//! users' sessions. The index is filled by the web crate's indexer; the store only keeps it.

use rusqlite::{OptionalExtension, Row, params};

use crate::{AccountId, Flags, FolderId, Store, StoreError, Uid};

/// What the list and the message view show about a message, read from its headers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexEntry {
    /// The sender's display name, if any.
    pub from_name: String,
    /// The sender's address.
    pub from_address: String,
    /// The `To` and `Cc` addresses, comma-separated.
    pub recipients: String,
    /// The subject.
    pub subject: String,
    /// The `Date` header (Unix time), or the arrival time.
    pub date: i64,
    /// The start of the text.
    pub snippet: String,
    /// Whether it carries attachments.
    pub attachments: bool,
    /// The conversation it belongs to.
    pub thread: String,
}

/// The words a search finds a message by.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchText {
    /// The subject.
    pub subject: String,
    /// Senders and recipients, names and addresses.
    pub people: String,
    /// The body text.
    pub body: String,
}

/// One message in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The message's row id.
    pub id: i64,
    /// Its folder.
    pub folder: FolderId,
    /// Its UID there.
    pub uid: Uid,
    /// Its system flags.
    pub flags: Flags,
    /// Its size in bytes.
    pub size: u64,
    /// When it arrived.
    pub internal_date: i64,
    /// What its headers say; `None` until indexed.
    pub index: Option<IndexEntry>,
}

/// One page of a list, with the total it is part of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The messages, newest first.
    pub items: Vec<Listed>,
    /// How many there are in all.
    pub total: i64,
}

/// A folder's counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderCounts {
    /// The folder.
    pub folder: FolderId,
    /// Messages not yet read.
    pub unread: i64,
    /// All messages.
    pub total: i64,
}

/// A mailbox user's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebmailSession {
    /// Whose it is.
    pub account: AccountId,
    /// Last request.
    pub last_activity: i64,
    /// When it ends whatever happens.
    pub absolute_expiry: i64,
}

const LISTED: &str = "m.id, m.folder_id, m.uid, m.flags, m.size, m.internal_date,
     i.from_name, i.from_address, i.recipients, i.subject, i.date, i.snippet, i.attachments, i.thread";

const SEEN_BIT: u8 = Flags::SEEN.0;
/// The most messages one conversation shows.
const MAX_CONVERSATION: i64 = 200;

impl Store {
    /// Messages with no index row yet (at most `limit`), as (row id, folder, UID).
    pub fn unindexed(&self, limit: i64) -> Result<Vec<(i64, FolderId, Uid)>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT m.id, m.folder_id, m.uid FROM messages m
             LEFT JOIN message_index i ON i.message_id = m.id
             WHERE i.message_id IS NULL ORDER BY m.id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            Ok((row.get(0)?, FolderId(row.get(1)?), Uid(row.get(2)?)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Keeps a message's index and search words (replacing earlier ones).
    pub fn save_index(
        &mut self,
        id: i64,
        (entry, search): (&IndexEntry, &SearchText),
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "INSERT OR REPLACE INTO message_index (message_id, from_name, from_address, recipients,
                 subject, date, snippet, attachments, thread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                entry.from_name,
                entry.from_address,
                entry.recipients,
                entry.subject,
                entry.date,
                entry.snippet,
                entry.attachments,
                entry.thread
            ],
        )?;
        transaction.execute("DELETE FROM message_search WHERE rowid = ?1", [id])?;
        transaction.execute(
            "INSERT INTO message_search (rowid, subject, people, body) VALUES (?1, ?2, ?3, ?4)",
            params![id, search.subject, search.people, search.body],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// A page of one folder, newest first.
    pub fn folder_page(
        &self,
        folder: FolderId,
        (offset, limit): (i64, i64),
    ) -> Result<Page, StoreError> {
        let items = self.listed(
            &format!(
                "SELECT {LISTED} FROM messages m LEFT JOIN message_index i ON i.message_id = m.id
                 WHERE m.folder_id = ?1 ORDER BY m.internal_date DESC, m.id DESC LIMIT ?2 OFFSET ?3"
            ),
            params![folder.0, limit, offset],
        )?;
        let total = self.connection.query_row(
            "SELECT count(*) FROM messages WHERE folder_id = ?1",
            [folder.0],
            |row| row.get(0),
        )?;
        Ok(Page { items, total })
    }

    /// A page of `account`'s unread messages in every folder but Trash and Junk, newest first
    /// (the webmail's Unread view).
    pub fn unread_page(
        &self,
        account: AccountId,
        (offset, limit): (i64, i64),
    ) -> Result<Page, StoreError> {
        let scope = "FROM messages m JOIN folders f ON f.id = m.folder_id AND f.account_id = ?1
             LEFT JOIN message_index i ON i.message_id = m.id
             WHERE (m.flags & ?2) = 0
               AND coalesce(f.special_use, '') NOT IN ('\\Trash', '\\Junk')";
        let items = self.listed(
            &format!("SELECT {LISTED} {scope} ORDER BY m.internal_date DESC, m.id DESC LIMIT ?3 OFFSET ?4"),
            params![account.0, SEEN_BIT, limit, offset],
        )?;
        let total = self.connection.query_row(
            &format!("SELECT count(*) {scope}"),
            params![account.0, SEEN_BIT],
            |row| row.get(0),
        )?;
        Ok(Page { items, total })
    }

    /// A page of one label's messages in `account`, newest first. A label on a message is
    /// the IMAP keyword of the same name, so mail clients show it too.
    pub fn label_page(
        &self,
        (account, label): (AccountId, i64),
        (offset, limit): (i64, i64),
    ) -> Result<Page, StoreError> {
        let scope = "FROM messages m JOIN folders f ON f.id = m.folder_id AND f.account_id = ?1
             JOIN labels b ON b.id = ?2 AND b.account_id = ?1
             JOIN keywords k ON k.message_id = m.id AND k.keyword = b.name
             LEFT JOIN message_index i ON i.message_id = m.id";
        let items = self.listed(
            &format!("SELECT {LISTED} {scope} ORDER BY m.internal_date DESC, m.id DESC LIMIT ?3 OFFSET ?4"),
            params![account.0, label, limit, offset],
        )?;
        let total = self.connection.query_row(
            &format!("SELECT count(*) {scope}"),
            params![account.0, label],
            |row| row.get(0),
        )?;
        Ok(Page { items, total })
    }

    /// A page of `account`'s messages matching every word of `query`, newest first.
    pub fn search_page(
        &self,
        account: AccountId,
        query: &str,
        (offset, limit): (i64, i64),
    ) -> Result<Page, StoreError> {
        let Some(matching) = fts_query(query) else {
            return Ok(Page {
                items: Vec::new(),
                total: 0,
            });
        };
        let scope = "FROM message_search s JOIN messages m ON m.id = s.rowid
             JOIN folders f ON f.id = m.folder_id AND f.account_id = ?1
             LEFT JOIN message_index i ON i.message_id = m.id
             WHERE message_search MATCH ?2";
        let items = self.listed(
            &format!("SELECT {LISTED} {scope} ORDER BY m.internal_date DESC, m.id DESC LIMIT ?3 OFFSET ?4"),
            params![account.0, matching, limit, offset],
        )?;
        let total = self.connection.query_row(
            &format!("SELECT count(*) {scope}"),
            params![account.0, matching],
            |row| row.get(0),
        )?;
        Ok(Page { items, total })
    }

    fn listed(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
    ) -> Result<Vec<Listed>, StoreError> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map(parameters, listed_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Unread and total counts of each of `account`'s folders.
    pub fn folder_counts(&self, account: AccountId) -> Result<Vec<FolderCounts>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT f.id, coalesce(sum((m.flags & ?2) = 0 AND m.id IS NOT NULL), 0), count(m.id)
             FROM folders f LEFT JOIN messages m ON m.folder_id = f.id
             WHERE f.account_id = ?1 GROUP BY f.id ORDER BY f.id",
        )?;
        let rows = statement.query_map(params![account.0, SEEN_BIT], |row| {
            Ok(FolderCounts {
                folder: FolderId(row.get(0)?),
                unread: row.get(1)?,
                total: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The row id of the message `uid` in `folder`.
    pub fn message_id(&self, folder: FolderId, uid: Uid) -> Result<Option<i64>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The account, folder and UID of message `id`, so a request can be checked against its
    /// owner.
    pub fn message_place(&self, id: i64) -> Result<Option<(AccountId, FolderId, Uid)>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT f.account_id, m.folder_id, m.uid FROM messages m
                 JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
                [id],
                |row| {
                    Ok((
                        AccountId(row.get(0)?),
                        FolderId(row.get(1)?),
                        Uid(row.get(2)?),
                    ))
                },
            )
            .optional()?)
    }

    /// `account`'s labels as (id, name), by name.
    pub fn labels(&self, account: AccountId) -> Result<Vec<(i64, String)>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT id, name FROM labels WHERE account_id = ?1 ORDER BY name")?;
        let rows = statement.query_map([account.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A new label; a name `account` already has is refused.
    pub fn create_label(&mut self, account: AccountId, name: &str) -> Result<i64, StoreError> {
        let added = self.connection.execute(
            "INSERT INTO labels (account_id, name) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![account.0, name],
        )?;
        if added == 0 {
            return Err(StoreError::LabelExists);
        }
        Ok(self.connection.last_insert_rowid())
    }

    /// Renames or deletes one of `account`'s labels (`None` deletes it), with the keyword on
    /// every message of the account.
    pub fn change_label(
        &mut self,
        (account, label): (AccountId, i64),
        name: Option<&str>,
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let old: String = transaction
            .query_row(
                "SELECT name FROM labels WHERE id = ?1 AND account_id = ?2",
                params![label, account.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        // Renaming to the same name changes nothing (and must not clear the keyword below).
        if name == Some(old.as_str()) {
            return Ok(());
        }
        let of_account =
            "message_id IN (SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id
                                         WHERE f.account_id = ?1)";
        match name {
            Some(name) => {
                let taken: i64 = transaction.query_row(
                    "SELECT count(*) FROM labels WHERE account_id = ?1 AND name = ?2 AND id <> ?3",
                    params![account.0, name, label],
                    |row| row.get(0),
                )?;
                if taken > 0 {
                    return Err(StoreError::LabelExists);
                }
                transaction.execute(
                    "UPDATE labels SET name = ?2 WHERE id = ?1",
                    params![label, name],
                )?;
                transaction.execute(
                    &format!("UPDATE OR IGNORE keywords SET keyword = ?3 WHERE keyword = ?2 AND {of_account}"),
                    params![account.0, old, name],
                )?;
            }
            None => {
                transaction.execute("DELETE FROM labels WHERE id = ?1", [label])?;
            }
        }
        // What a rename could not move (the message had both) and a deleted label's keywords.
        transaction.execute(
            &format!("DELETE FROM keywords WHERE keyword = ?2 AND {of_account}"),
            params![account.0, old],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Puts message `id` under a label of the same account, or takes it off.
    pub fn set_label(
        &mut self,
        (account, label): (AccountId, i64),
        id: i64,
        on: bool,
    ) -> Result<(), StoreError> {
        let owner = self.message_place(id)?.map(|(owner, _, _)| owner);
        let name: Option<String> = self
            .connection
            .query_row(
                "SELECT name FROM labels WHERE id = ?1 AND account_id = ?2",
                params![label, account.0],
                |row| row.get(0),
            )
            .optional()?;
        let (Some(name), true) = (name, owner == Some(account)) else {
            return Err(StoreError::NotFound);
        };
        let sql = if on {
            "INSERT OR IGNORE INTO keywords (message_id, keyword) VALUES (?1, ?2)"
        } else {
            "DELETE FROM keywords WHERE message_id = ?1 AND keyword = ?2"
        };
        self.connection.execute(sql, params![id, name])?;
        Ok(())
    }

    /// The ids of the account's labels on message `id`.
    pub fn message_labels(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT b.id FROM keywords k
             JOIN messages m ON m.id = k.message_id JOIN folders f ON f.id = m.folder_id
             JOIN labels b ON b.account_id = f.account_id AND b.name = k.keyword
             WHERE k.message_id = ?1 ORDER BY b.id",
        )?;
        let rows = statement.query_map([id], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Starts a mailbox user's session (the token is stored hashed by the caller).
    pub fn create_webmail_session(
        &mut self,
        token_hash: &str,
        session: &WebmailSession,
        now: i64,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO webmail_sessions (token_hash, account_id, created, last_activity, absolute_expiry)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![token_hash, session.account.0, now, session.last_activity, session.absolute_expiry],
        )?;
        Ok(())
    }

    /// A session by its token hash; only an active account's session counts.
    pub fn webmail_session(&self, token_hash: &str) -> Result<Option<WebmailSession>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT s.account_id, s.last_activity, s.absolute_expiry
                 FROM webmail_sessions s JOIN accounts a ON a.id = s.account_id
                 WHERE s.token_hash = ?1 AND a.status = 'active'",
                [token_hash],
                |row| {
                    Ok(WebmailSession {
                        account: AccountId(row.get(0)?),
                        last_activity: row.get(1)?,
                        absolute_expiry: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Records activity on a session.
    pub fn touch_webmail_session(&mut self, token_hash: &str, now: i64) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE webmail_sessions SET last_activity = ?2 WHERE token_hash = ?1",
            params![token_hash, now],
        )?;
        Ok(())
    }

    /// Ends every session idle since before `idle_since` or past its absolute expiry at `now`.
    pub fn end_stale_webmail_sessions(
        &mut self,
        now: i64,
        idle_since: i64,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "DELETE FROM webmail_sessions WHERE absolute_expiry <= ?1 OR last_activity < ?2",
            params![now, idle_since],
        )?;
        Ok(())
    }

    /// A value that changes whenever the account's mail changes: messages arrive, go, move or
    /// change flags or keywords; folders or labels change. For the webmail's live updates,
    /// which tell a user about their own mail only.
    pub fn mail_fingerprint(&self, account: AccountId) -> Result<String, StoreError> {
        // `total` sums as floating point, so large ids cannot overflow the sum.
        let fingerprint: (i64, i64, f64, f64, i64, f64, i64, f64, i64, f64) =
            self.connection.query_row(
                "SELECT
                   (SELECT count(*) FROM messages m JOIN folders f ON f.id = m.folder_id
                     WHERE f.account_id = ?1),
                   (SELECT coalesce(max(m.id), 0) FROM messages m JOIN folders f ON f.id = m.folder_id
                     WHERE f.account_id = ?1),
                   (SELECT total(m.id * (m.flags + 1)) FROM messages m
                     JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1),
                   (SELECT total(m.id * m.folder_id) FROM messages m
                     JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1),
                   (SELECT count(*) FROM keywords k JOIN messages m ON m.id = k.message_id
                     JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1),
                   (SELECT total(k.message_id * length(k.keyword)) FROM keywords k
                     JOIN messages m ON m.id = k.message_id
                     JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1),
                   (SELECT count(*) FROM folders WHERE account_id = ?1),
                   (SELECT total(id * length(name)) FROM folders WHERE account_id = ?1),
                   (SELECT count(*) FROM labels WHERE account_id = ?1),
                   (SELECT total(id * length(name)) FROM labels WHERE account_id = ?1)",
                [account.0],
                |row| {
                    Ok((
                        row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                        row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?,
                    ))
                },
            )?;
        Ok(format!("{fingerprint:?}"))
    }

    /// The account's display name and signature (R9 10.5).
    pub fn account_settings(&self, account: AccountId) -> Result<(String, String), StoreError> {
        self.connection
            .query_row(
                "SELECT display_name, signature FROM accounts WHERE id = ?1",
                [account.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    /// Sets the account's display name and signature.
    pub fn set_account_settings(
        &mut self,
        account: AccountId,
        (display_name, signature): (&str, &str),
        now: i64,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE accounts SET display_name = ?2, signature = ?3, updated = ?4 WHERE id = ?1",
            params![account.0, display_name, signature, now],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// The account's messages in the conversation of message `id` (same thread key, any
    /// folder), oldest first; `NotFound` when `id` is not the account's or not indexed.
    pub fn conversation(&self, account: AccountId, id: i64) -> Result<Vec<Listed>, StoreError> {
        let thread: String = self
            .connection
            .query_row(
                "SELECT i.thread FROM message_index i JOIN messages m ON m.id = i.message_id
                 JOIN folders f ON f.id = m.folder_id WHERE i.message_id = ?1 AND f.account_id = ?2",
                params![id, account.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        if thread.is_empty() {
            return self.listed(
                &format!(
                    "SELECT {LISTED} FROM messages m JOIN message_index i ON i.message_id = m.id
                          WHERE m.id = ?1"
                ),
                params![id],
            );
        }
        self.listed(
            &format!(
                "SELECT {LISTED} FROM messages m JOIN folders f ON f.id = m.folder_id
                 JOIN message_index i ON i.message_id = m.id
                 WHERE f.account_id = ?1 AND i.thread = ?2
                 ORDER BY i.date, m.id LIMIT {MAX_CONVERSATION}"
            ),
            params![account.0, thread],
        )
    }

    /// How many of the account's emails carry each of its labels, as (label id, count).
    pub fn label_counts(&self, account: AccountId) -> Result<Vec<(i64, i64)>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT l.id, count(k.message_id) FROM labels l
             LEFT JOIN keywords k ON k.keyword = l.name AND k.message_id IN
               (SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?1)
             WHERE l.account_id = ?1 GROUP BY l.id",
        )?;
        let rows = statement.query_map([account.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Ends one session.
    pub fn end_webmail_session(&mut self, token_hash: &str) -> Result<(), StoreError> {
        self.connection.execute(
            "DELETE FROM webmail_sessions WHERE token_hash = ?1",
            [token_hash],
        )?;
        Ok(())
    }
}

fn listed_from(row: &Row<'_>) -> rusqlite::Result<Listed> {
    let subject: Option<String> = row.get(9)?;
    let index = match subject {
        Some(subject) => Some(IndexEntry {
            from_name: row.get(6)?,
            from_address: row.get(7)?,
            recipients: row.get(8)?,
            subject,
            date: row.get(10)?,
            snippet: row.get(11)?,
            attachments: row.get(12)?,
            thread: row.get(13)?,
        }),
        None => None,
    };
    Ok(Listed {
        id: row.get(0)?,
        folder: FolderId(row.get(1)?),
        uid: Uid(row.get(2)?),
        flags: Flags(row.get(3)?),
        size: row.get::<_, i64>(4)?.unsigned_abs(),
        internal_date: row.get(5)?,
        index,
    })
}

/// Every word of `query` as a quoted FTS5 phrase (so no word is read as syntax); `None` when
/// there is no word.
fn fts_query(query: &str) -> Option<String> {
    // Control characters split words too: FTS5 ends a quoted phrase at a NUL.
    let words: Vec<String> = query
        .split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|word| !word.is_empty())
        .take(MAX_SEARCH_WORDS)
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

const MAX_SEARCH_WORDS: usize = 16;
