//! Forward-only schema migrations. A migration that has shipped is never edited.

use rusqlite::{Connection, TransactionBehavior};

use crate::StoreError;

const MIGRATIONS: &[&str] = &[
    MAIL_SCHEMA,
    ADMIN_SCHEMA,
    QUEUE_SCHEMA,
    FORWARDING_SCHEMA,
    SIGN_IN_SCHEMA,
    OPERATIONS_SCHEMA,
    RELAY_SCHEMA,
    FORWARD_FLAG_SCHEMA,
    MONITOR_SCHEMA,
    RECOVERY_SCHEMA,
    BACKUP_SCHEMA,
    DNS_AUTOMATION_SCHEMA,
    SITE_SCHEMA,
    SETUP_FINISHED_SCHEMA,
    WEBMAIL_SCHEMA,
    WEBMAIL_UPLOADS_SCHEMA,
    SIGNATURE_SCHEMA,
    LABEL_SENDERS_SCHEMA,
    TWO_STEP_SCHEMA,
    TWO_STEP_REQUIRED_SCHEMA,
];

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

/// The sign-in tables, with the old dashboard's columns so its API shapes stay true. Sessions,
/// challenges and rate limits arrive with the routes that use them.
const ADMIN_SCHEMA: &str = "
CREATE TABLE admin_auth (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    initialized INTEGER NOT NULL DEFAULT 0,
    password_hash TEXT NOT NULL DEFAULT '',
    totp_secret TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 0,
    last_step INTEGER NOT NULL DEFAULT -1,
    bootstrap_hash TEXT,
    bootstrap_expiry INTEGER NOT NULL DEFAULT 0,
    enrollment_secret TEXT,
    enrollment_expiry INTEGER NOT NULL DEFAULT 0,
    pending_secret TEXT,
    pending_expiry INTEGER NOT NULL DEFAULT 0,
    pending_session TEXT,
    recovery_required INTEGER NOT NULL DEFAULT 0
);
INSERT INTO admin_auth (id) VALUES (1);
CREATE TABLE recovery_codes (verifier TEXT PRIMARY KEY, consumed INTEGER NOT NULL DEFAULT 0);
CREATE TABLE audit_logs (
    id INTEGER PRIMARY KEY,
    created INTEGER NOT NULL,
    action TEXT NOT NULL,
    outcome TEXT NOT NULL,
    request_id TEXT NOT NULL
);
";

/// The outbound queue: one row per recipient of a message file in `queue/` (03 section 3).
/// `sender` is empty for the null sender. `bounce_pending` marks a recipient that is given up
/// and waits only for its bounce to be stored; it is never sent again.
const QUEUE_SCHEMA: &str = "
CREATE TABLE outbound (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file TEXT NOT NULL,
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    created INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt INTEGER NOT NULL,
    last_error TEXT NOT NULL DEFAULT '',
    bounce_pending INTEGER NOT NULL DEFAULT 0 CHECK (bounce_pending IN (0, 1))
);
CREATE INDEX outbound_due ON outbound (next_attempt);
CREATE INDEX outbound_file ON outbound (file);
";

/// Forwarding rules (6.5): one per full address of ours, to one outside address.
const FORWARDING_SCHEMA: &str = "
CREATE TABLE forwarding_rules (
    address TEXT PRIMARY KEY,
    destination TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    keep_local INTEGER NOT NULL DEFAULT 0 CHECK (keep_local IN (0, 1)),
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
";

/// Dashboard sign-in state (7.3), with the old dashboard's columns: challenges between the
/// password and the second factor (and five-minute password confirmations), sessions,
/// emailed codes, and the rolling rate budgets. Only digests of tokens are stored.
const SIGN_IN_SCHEMA: &str = "
CREATE TABLE auth_challenges (
    token_hash TEXT PRIMARY KEY,
    purpose TEXT NOT NULL CHECK (purpose IN ('login', 'reauth', 'confirmation')),
    session_hash TEXT,
    revision INTEGER NOT NULL,
    created INTEGER NOT NULL,
    expiry INTEGER NOT NULL
);
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    revision INTEGER NOT NULL,
    created INTEGER NOT NULL,
    last_activity INTEGER NOT NULL,
    absolute_expiry INTEGER NOT NULL,
    recent_auth INTEGER
);
CREATE TABLE otp_codes (
    challenge_hash TEXT PRIMARY KEY,
    verifier TEXT NOT NULL,
    expiry INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    resend_after INTEGER NOT NULL,
    consumed INTEGER NOT NULL DEFAULT 0 CHECK (consumed IN (0, 1))
);
CREATE TABLE auth_rate_limits (
    id INTEGER PRIMARY KEY,
    bucket TEXT NOT NULL,
    peer TEXT NOT NULL,
    reserved_at INTEGER NOT NULL
);
CREATE INDEX auth_rate_limits_recent ON auth_rate_limits (bucket, reserved_at);
";

/// Dashboard operations by the client's `request_id` (7.4): a repeated request gets the first
/// outcome back instead of running twice.
const OPERATIONS_SCHEMA: &str = "
CREATE TABLE operations (
    request_id TEXT PRIMARY KEY,
    action TEXT NOT NULL,
    subject TEXT NOT NULL,
    outcome TEXT NOT NULL,
    created INTEGER NOT NULL
);
";

/// Relay settings edited in the dashboard (7.5, D-195), with the login and API key sealed by
/// the caller; delivery tests by sender; and the owner's choice of emailed sign-in codes.
const RELAY_SCHEMA: &str = "
CREATE TABLE relay_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    username TEXT NOT NULL,
    credential TEXT NOT NULL,
    api_key TEXT NOT NULL,
    revision INTEGER NOT NULL,
    readiness_test TEXT
);
CREATE TABLE relay_tests (
    id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL,
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    connection_ok INTEGER NOT NULL DEFAULT 0 CHECK (connection_ok IN (0, 1)),
    accepted INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0, 1)),
    confirmed INTEGER NOT NULL DEFAULT 0 CHECK (confirmed IN (0, 1)),
    created INTEGER NOT NULL
);
CREATE INDEX relay_tests_by_sender ON relay_tests (sender, created);
CREATE TABLE security_preferences (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL CHECK (value IN (0, 1))
);
";

/// Marks queued copies made by a forwarding rule (7.6 break-test, D-202): changing or removing
/// the rule can then take back exactly those, never the mailbox user's own mail.
const FORWARD_FLAG_SCHEMA: &str = "
ALTER TABLE outbound ADD COLUMN forward INTEGER NOT NULL DEFAULT 0 CHECK (forward IN (0, 1));
CREATE INDEX outbound_forwards ON outbound (sender) WHERE forward = 1;
";

/// Monitors and alerts (7.9, D-204): events counted over a window, the last condition of each
/// alert (an alert mail goes only when it changes), and the outbox of alert mails.
const MONITOR_SCHEMA: &str = "
CREATE TABLE monitor_events (
    kind TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX monitor_events_by_kind ON monitor_events (kind, at);
CREATE TABLE alert_state (
    name TEXT PRIMARY KEY,
    condition TEXT NOT NULL,
    observed_at INTEGER NOT NULL
);
CREATE TABLE alert_outbox (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    condition TEXT NOT NULL,
    observed_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt INTEGER NOT NULL
);
CREATE INDEX alert_outbox_due ON alert_outbox (next_attempt);
";

/// Deleted mailboxes (7.10): the deletion policy, the mailboxes it protects, and one record
/// per deletion; archives live in `archive/<id>.enc`.
const RECOVERY_SCHEMA: &str = "
CREATE TABLE recovery_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL DEFAULT 1,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    permanent_deletion_enabled INTEGER NOT NULL DEFAULT 0
        CHECK (permanent_deletion_enabled IN (0, 1)),
    default_retention TEXT NOT NULL DEFAULT '7_days'
);
INSERT INTO recovery_policy (id) VALUES (1);
CREATE TABLE recovery_protected (email TEXT PRIMARY KEY, reason TEXT NOT NULL);
CREATE TABLE recovery_records (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('deleted', 'restored', 'removed')),
    retention TEXT NOT NULL,
    deleted_at INTEGER NOT NULL,
    deadline INTEGER,
    policy_revision INTEGER NOT NULL,
    display_name TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX recovery_records_by_time ON recovery_records (deleted_at);
";

/// Backups (7.8): one row per run (the old `jobs`) and one per snapshot in the bucket (the
/// old catalog), for `GET /api/backups`, the Server page and the backup alert.
const BACKUP_SCHEMA: &str = "
CREATE TABLE backup_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    snapshot TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    error TEXT NOT NULL DEFAULT ''
);
CREATE TABLE backup_snapshots (
    id TEXT PRIMARY KEY,
    cutoff INTEGER NOT NULL,
    observed INTEGER NOT NULL,
    verified INTEGER NOT NULL CHECK (verified IN (0, 1)),
    files INTEGER NOT NULL,
    missing INTEGER NOT NULL
);
";

/// Automatic DNS for subdomains (7.15, D-231, D-232): the Cloudflare zone and its sealed
/// DNS-edit token, the records the server created for each domain (deleting the domain removes
/// exactly those), and how far each domain's setup has come.
const DNS_AUTOMATION_SCHEMA: &str = "
CREATE TABLE dns_provider (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    zone_id TEXT NOT NULL,
    token TEXT NOT NULL,
    revision INTEGER NOT NULL
);
CREATE TABLE domain_dns_records (
    domain TEXT NOT NULL REFERENCES domains (name),
    record_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    content TEXT NOT NULL,
    PRIMARY KEY (domain, record_id)
);
ALTER TABLE domains ADD COLUMN setup TEXT NOT NULL DEFAULT 'manual'
    CHECK (setup IN ('manual', 'publishing', 'authenticating', 'done', 'failed'));
ALTER TABLE domains ADD COLUMN setup_error TEXT NOT NULL DEFAULT '';
";

/// The product's settings in the database (R9 10.1, D-239): the site (domain, host names,
/// postmaster, owner, certificate and IP update switches) and the backup bucket with its
/// sealed secrets. `config.toml` keeps only what is needed before the database opens.
const SITE_SCHEMA: &str = "
CREATE TABLE site_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    primary_domain TEXT NOT NULL,
    mail_host TEXT NOT NULL,
    admin_host TEXT NOT NULL,
    postmaster TEXT NOT NULL,
    owner TEXT NOT NULL,
    acme_directory TEXT NOT NULL CHECK (acme_directory IN ('off', 'staging', 'production')),
    dns_update INTEGER NOT NULL CHECK (dns_update IN (0, 1)),
    revision INTEGER NOT NULL
);
CREATE TABLE backup_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    endpoint TEXT NOT NULL,
    bucket TEXT NOT NULL,
    region TEXT NOT NULL,
    prefix TEXT NOT NULL,
    sealed_secrets TEXT NOT NULL,
    revision INTEGER NOT NULL
);
";

/// Whether setup is finished (R9 10.2): until then the dashboard also answers on the server's
/// IP address. Sites imported from a configuration file were already finished.
const SETUP_FINISHED_SCHEMA: &str = "
ALTER TABLE site_settings ADD COLUMN finished INTEGER NOT NULL DEFAULT 1 CHECK (finished IN (0, 1));
";

/// Webmail (R9 10.4, 11-PRODUCT 4a): a header index and full-text search per message, the
/// account's label names (a label on a message is the IMAP keyword of that name, so clients
/// see it), and the mailbox users' sessions. Index rows go with their message; the search row through
/// a trigger (FTS5 tables take no foreign keys).
const WEBMAIL_SCHEMA: &str = "
CREATE TABLE message_index (
    message_id INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    from_name TEXT NOT NULL,
    from_address TEXT NOT NULL,
    recipients TEXT NOT NULL,
    subject TEXT NOT NULL,
    date INTEGER NOT NULL,
    snippet TEXT NOT NULL,
    attachments INTEGER NOT NULL CHECK (attachments IN (0, 1)),
    thread TEXT NOT NULL
);
CREATE VIRTUAL TABLE message_search USING fts5(subject, people, body, tokenize = 'unicode61');
CREATE TRIGGER message_search_follows AFTER DELETE ON messages BEGIN
    DELETE FROM message_search WHERE rowid = old.id;
END;
CREATE TABLE labels (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    UNIQUE (account_id, name)
);
CREATE TABLE webmail_sessions (
    token_hash TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    created INTEGER NOT NULL,
    last_activity INTEGER NOT NULL,
    absolute_expiry INTEGER NOT NULL
);
";

/// Files a webmail user attached to mail not yet sent (R9 10.4): kept until sent, saved as a
/// draft, or a day old; they go with their account.
const WEBMAIL_UPLOADS_SCHEMA: &str = "
CREATE TABLE webmail_uploads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    content_type TEXT NOT NULL,
    bytes BLOB NOT NULL,
    created INTEGER NOT NULL
);
CREATE INDEX webmail_uploads_account ON webmail_uploads (account_id);
";

/// The signature a webmail user adds to the mail they write (R9 10.5).
const SIGNATURE_SCHEMA: &str = "
ALTER TABLE accounts ADD COLUMN signature TEXT NOT NULL DEFAULT '';
";

/// Senders whose mail a label takes automatically (R9 10.5, owner request): an address per row,
/// stored in lower case; rows go with their label.
const LABEL_SENDERS_SCHEMA: &str = "
CREATE TABLE label_senders (
    label_id INTEGER NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
    address TEXT NOT NULL,
    PRIMARY KEY (label_id, address)
);
";

/// Mailbox users' two-step sign-in (R9 10.5, D-261): a sealed TOTP secret (offered, then
/// enabled), hashed one-time recovery codes, and hashed app passwords for mail apps, which
/// replace the normal password there while two-step sign-in is on.
const TWO_STEP_SCHEMA: &str = "
CREATE TABLE account_two_step (
    account_id INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    sealed_secret TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    last_step INTEGER NOT NULL DEFAULT 0,
    updated INTEGER NOT NULL
);
CREATE TABLE account_recovery_codes (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    PRIMARY KEY (account_id, code_hash)
);
CREATE TABLE app_passwords (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    password_hash TEXT NOT NULL UNIQUE,
    created INTEGER NOT NULL,
    last_used INTEGER
);
";

/// The owner can require two-step sign-in for a mailbox (D-264).
const TWO_STEP_REQUIRED_SCHEMA: &str = "
ALTER TABLE accounts ADD COLUMN two_step_required INTEGER NOT NULL DEFAULT 0 CHECK (two_step_required IN (0, 1));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_from_the_first_version_keeps_its_data_when_migrated() {
        let mut connection = Connection::open_in_memory().expect("database");
        connection.execute_batch(MAIL_SCHEMA).expect("first schema");
        connection
            .execute_batch(
                "INSERT INTO meta (key, value) VALUES ('uidvalidity', 7);
                 PRAGMA user_version = 1;",
            )
            .expect("data");

        migrate(&mut connection).expect("migrate");

        let read = |sql: &str| {
            connection
                .query_row(sql, [], |row| row.get::<_, i64>(0))
                .expect("query")
        };
        assert_eq!(read("PRAGMA user_version"), 20);
        assert_eq!(read("SELECT value FROM meta WHERE key = 'uidvalidity'"), 7);
        assert_eq!(
            read("SELECT count(*) FROM admin_auth WHERE initialized = 0"),
            1
        );
        assert_eq!(read("SELECT count(*) FROM outbound"), 0);
        assert_eq!(read("SELECT count(*) FROM forwarding_rules"), 0);
        assert_eq!(read("SELECT count(*) FROM sessions"), 0);
        assert_eq!(read("SELECT count(*) FROM domain_dns_records"), 0);
        assert_eq!(read("SELECT count(*) FROM site_settings"), 0);
    }
}
