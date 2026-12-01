//! Forward-only schema migrations. A migration that has shipped is never edited.

use rusqlite::{Connection, TransactionBehavior};

use crate::StoreError;

const MIGRATIONS: &[&str] = &[MAIL_SCHEMA];

const MAIL_SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE domains (
    name TEXT PRIMARY KEY,
    is_primary INTEGER NOT NULL DEFAULT 0 CHECK (is_primary IN (0, 1)),
    state TEXT NOT NULL CHECK (state IN ('pending', 'active')),
    inbound TEXT NOT NULL CHECK (inbound IN ('direct', 'cloudflare')),
    created INTEGER NOT NULL,
    checked_at INTEGER,
    last_checks TEXT
);
CREATE UNIQUE INDEX one_primary_domain ON domains (is_primary) WHERE is_primary = 1;
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    address TEXT NOT NULL UNIQUE,
    domain TEXT NOT NULL REFERENCES domains (name),
    password_hash TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    display_name TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE TABLE folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    special_use TEXT,
    uidvalidity INTEGER NOT NULL,
    uidnext INTEGER NOT NULL DEFAULT 1,
    subscribed INTEGER NOT NULL DEFAULT 1,
    UNIQUE (account_id, name)
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id INTEGER NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    file TEXT NOT NULL UNIQUE,
    size INTEGER NOT NULL,
    internal_date INTEGER NOT NULL,
    flags INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT NOT NULL,
    UNIQUE (folder_id, uid)
);
CREATE TABLE keywords (
    message_id INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    keyword TEXT NOT NULL,
    PRIMARY KEY (message_id, keyword)
);
";

/// Applies every migration the database does not have yet, each in its own transaction.
///
/// The version is read inside the write transaction, so two openers cannot both apply one.
pub(crate) fn migrate(connection: &mut Connection) -> Result<(), StoreError> {
    let supported = i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX);
    loop {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if found > supported {
            return Err(StoreError::NewerSchema { found, supported });
        }
        let next = usize::try_from(found)
            .ok()
            .and_then(|index| MIGRATIONS.get(index));
        let Some(statements) = next else {
            return Ok(());
        };
        transaction.execute_batch(statements)?;
        transaction.pragma_update(None, "user_version", found + 1)?;
        transaction.commit()?;
    }
}
