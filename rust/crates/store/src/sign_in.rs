//! Dashboard sign-in state: challenges, sessions, single-use factors and rate budgets.
//!
//! Tokens arrive as digests; the store never sees a plain one. Every change that consumes a
//! factor commits together with what it unlocks and its audit line.

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::admin::{audit, replace_recovery_codes};
use crate::{Expiring, Store, StoreError};

/// What a challenge was issued for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengePurpose {
    /// Password accepted at sign-in; a second factor opens a session.
    Login,
    /// Password accepted inside a session; a second factor makes the session recent.
    Reauth,
    /// A five-minute password confirmation for everyday operations.
    Confirmation,
}

impl ChallengePurpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Reauth => "reauth",
            Self::Confirmation => "confirmation",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Login, Self::Reauth, Self::Confirmation]
            .into_iter()
            .find(|purpose| purpose.as_str() == text)
    }
}

/// A challenge between the password and the second factor, or a confirmation grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    /// Digest of the token the client holds.
    pub digest: String,
    /// What it was issued for.
    pub purpose: ChallengePurpose,
    /// Digest of the session it belongs to (re-authentication and confirmation).
    pub session: Option<String>,
    /// The sign-in revision it was issued under.
    pub revision: i64,
    /// Unix time it was issued.
    pub created: i64,
    /// First Unix time it is no longer valid.
    pub expires: i64,
}

/// A signed-in browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Digest of the cookie value.
    pub digest: String,
    /// The sign-in revision it was opened under.
    pub revision: i64,
    /// Unix time it was opened.
    pub created: i64,
    /// Unix time of its last request.
    pub last_activity: i64,
    /// First Unix time it is no longer valid, however active.
    pub expires: i64,
    /// Unix time of its last full re-authentication.
    pub recent_auth: Option<i64>,
}

/// A second factor, already checked against its secret where that needs one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Factor {
    /// The time step of a TOTP code that matched; it must be newer than the last one used.
    TotpStep(i64),
    /// Digest of a recovery code; it must be unused.
    Recovery(String),
    /// Digest of an emailed code; it must match the one sent for this challenge, unused,
    /// unexpired, within five attempts.
    Email(String),
}

/// Attempts an emailed code allows.
const EMAIL_ATTEMPTS: i64 = 5;
/// How long an emailed code is valid.
const EMAIL_CODE_SECONDS: i64 = 300;
/// How long before another code may be sent for the same challenge.
const EMAIL_RESEND_SECONDS: i64 = 60;

/// A challenge answered with a factor.
#[derive(Debug, Clone, Copy)]
pub struct Answer<'a> {
    /// The challenge being answered.
    pub challenge: &'a Challenge,
    /// The factor offered.
    pub factor: &'a Factor,
    /// The session a sign-in opens (ignored for re-authentication).
    pub new_session: Option<&'a Session>,
    /// Unix time.
    pub now: i64,
}

/// A rolling budget: at most `total` reservations in `window` seconds, `per_peer` of them
/// from one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetLimits {
    /// Reservations by everyone.
    pub total: usize,
    /// Reservations by one client.
    pub per_peer: usize,
    /// Length of the window in seconds.
    pub window: i64,
}

/// One reservation against a budget.
#[derive(Debug, Clone, Copy)]
pub struct Reservation<'a> {
    /// The budget's name (`auth`, `send`).
    pub bucket: &'a str,
    /// The client.
    pub peer: &'a str,
    /// Its limits.
    pub limits: BudgetLimits,
    /// Unix time.
    pub now: i64,
}

/// The session a security change is made from: it must still exist and have re-authenticated
/// after `since`, checked inside the change's own transaction.
#[derive(Debug, Clone, Copy)]
pub struct RecentSession<'a> {
    /// Digest of the session.
    pub digest: &'a str,
    /// Its last full re-authentication must be later than this Unix time.
    pub since: i64,
}

/// A replacement TOTP secret proved by a code, with the recovery codes that come with it.
#[derive(Debug, Clone)]
pub struct TotpReplacement {
    /// Sealed new secret.
    pub sealed_secret: String,
    /// The sealed offer it was read from; a newer offer voids this replacement.
    pub offered: String,
    /// Time step of the code that proved it.
    pub step: i64,
    /// Digest of the session that started the replacement.
    pub session: String,
    /// The session's last full re-authentication must be later than this Unix time.
    pub recent_since: i64,
    /// Digests of the new recovery codes.
    pub recovery_verifiers: Vec<String>,
    /// Unix time.
    pub now: i64,
}

impl Store {
    /// Records a challenge.
    pub fn add_challenge(&mut self, challenge: &Challenge) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO auth_challenges (token_hash, purpose, session_hash, revision, created,
             expiry) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                challenge.digest,
                challenge.purpose.as_str(),
                challenge.session,
                challenge.revision,
                challenge.created,
                challenge.expires
            ],
        )?;
        Ok(())
    }

    /// The challenge with this digest, if any.
    pub fn challenge(&self, digest: &str) -> Result<Option<Challenge>, StoreError> {
        let challenge = self
            .connection
            .query_row(
                "SELECT token_hash, purpose, session_hash, revision, created, expiry
                 FROM auth_challenges WHERE token_hash = ?1",
                [digest],
                challenge_from,
            )
            .optional()?;
        Ok(challenge.flatten())
    }

    /// Whether the session holds a password confirmation of this revision still valid at `now`.
    pub fn confirmed(&self, session: &str, revision: i64, now: i64) -> Result<bool, StoreError> {
        let found = self
            .connection
            .query_row(
                "SELECT 1 FROM auth_challenges WHERE purpose = 'confirmation'
                 AND session_hash = ?1 AND revision = ?2 AND expiry > ?3",
                params![session, revision, now],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Consumes the factor and, if it was valid, the challenge, opening the new session (sign-in)
    /// or marking the challenge's session recent (re-authentication). Audited either way.
    ///
    /// The challenge is checked again inside the transaction, so it is answered at most once
    /// and never after it expired or a security change voided it; then nothing is consumed.
    pub fn answer_challenge(&mut self, answer: &Answer<'_>) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let valid = still_open(&transaction, answer)? && consume(&transaction, answer)?;
        if valid {
            complete(&transaction, answer)?;
        }
        let outcome = if valid { "verified" } else { "rejected" };
        audit(
            &transaction,
            answer.now,
            (answer.challenge.purpose.as_str(), outcome),
        )?;
        transaction.commit()?;
        Ok(valid)
    }

    /// Records the code emailed for a challenge, replacing an earlier one. Returns the seconds
    /// to wait instead when the last code went out less than a minute ago.
    pub fn issue_email_code(
        &mut self,
        challenge: &str,
        verifier: &str,
        now: i64,
    ) -> Result<Option<i64>, StoreError> {
        let transaction = self.immediate()?;
        let resend_after: Option<i64> = transaction
            .query_row(
                "SELECT resend_after FROM otp_codes WHERE challenge_hash = ?1",
                [challenge],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(after) = resend_after.filter(|after| *after > now) {
            return Ok(Some(after - now));
        }
        transaction.execute(
            "INSERT OR REPLACE INTO otp_codes
             (challenge_hash, verifier, expiry, attempts, resend_after, consumed)
             VALUES (?1, ?2, ?3, 0, ?4, 0)",
            params![
                challenge,
                verifier,
                now.saturating_add(EMAIL_CODE_SECONDS),
                now.saturating_add(EMAIL_RESEND_SECONDS)
            ],
        )?;
        transaction.commit()?;
        Ok(None)
    }

    /// Voids the code of a challenge whose mail could not be sent.
    pub fn void_email_code(&mut self, challenge: &str) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE otp_codes SET consumed = 1 WHERE challenge_hash = ?1",
            [challenge],
        )?;
        Ok(())
    }

    /// The session with this digest, if any.
    pub fn session(&self, digest: &str) -> Result<Option<Session>, StoreError> {
        let session = self
            .connection
            .query_row(
                "SELECT token_hash, revision, created, last_activity, absolute_expiry,
                 recent_auth FROM sessions WHERE token_hash = ?1",
                [digest],
                session_from,
            )
            .optional()?;
        Ok(session)
    }

    /// Records activity of a session.
    pub fn touch_session(&mut self, digest: &str, now: i64) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE sessions SET last_activity = ?2 WHERE token_hash = ?1",
            params![digest, now],
        )?;
        Ok(())
    }

    /// Ends a session (sign-out).
    pub fn end_session(&mut self, digest: &str, now: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute("DELETE FROM sessions WHERE token_hash = ?1", [digest])?;
        transaction.execute(
            "DELETE FROM auth_challenges WHERE session_hash = ?1",
            [digest],
        )?;
        audit(&transaction, now, ("logout", "revoked"))?;
        transaction.commit()?;
        Ok(())
    }

    /// Reserves one unit of a rolling budget, or returns the seconds to wait when it is spent.
    pub fn reserve(&mut self, reservation: &Reservation<'_>) -> Result<Option<i64>, StoreError> {
        let transaction = self.immediate()?;
        let since = reservation.now.saturating_sub(reservation.limits.window);
        let all = reserved_times(&transaction, reservation.bucket, None, since)?;
        let mine = reserved_times(
            &transaction,
            reservation.bucket,
            Some(reservation.peer),
            since,
        )?;
        let window = reservation.limits.window;
        let wait = [
            wait_for(&all, reservation.limits.total, window),
            wait_for(&mine, reservation.limits.per_peer, window),
        ]
        .into_iter()
        .flatten()
        .max();
        if let Some(seconds) = wait {
            return Ok(Some(seconds.saturating_sub(reservation.now).max(1)));
        }
        transaction.execute(
            "INSERT INTO auth_rate_limits (bucket, peer, reserved_at) VALUES (?1, ?2, ?3)",
            params![reservation.bucket, reservation.peer, reservation.now],
        )?;
        transaction.execute(
            "DELETE FROM auth_rate_limits WHERE bucket = ?1 AND reserved_at <= ?2",
            params![reservation.bucket, since],
        )?;
        transaction.commit()?;
        Ok(None)
    }

    /// Sets a new dashboard password and ends every session and challenge; `false` (nothing
    /// changed) if `session` is gone or no longer recent.
    pub fn change_admin_password(
        &mut self,
        hash: &str,
        session: &RecentSession<'_>,
        now: i64,
    ) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        if !recent(&transaction, session)? {
            return Ok(false);
        }
        invalidate(&transaction)?;
        transaction.execute(
            "UPDATE admin_auth SET password_hash = ?1 WHERE id = 1",
            [hash],
        )?;
        audit(&transaction, now, ("master-password", "changed"))?;
        transaction.commit()?;
        Ok(true)
    }

    /// Replaces the recovery codes and ends every session and challenge; `false` (nothing
    /// changed) if `session` is gone or no longer recent.
    pub fn renew_recovery_codes(
        &mut self,
        verifiers: &[String],
        session: &RecentSession<'_>,
        now: i64,
    ) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        if !recent(&transaction, session)? {
            return Ok(false);
        }
        replace_recovery_codes(&transaction, verifiers)?;
        invalidate(&transaction)?;
        audit(&transaction, now, ("recovery-codes", "replaced"))?;
        transaction.commit()?;
        Ok(true)
    }

    /// Offers a replacement TOTP secret to the session that asked for it.
    pub fn offer_totp(&mut self, secret: &Expiring, session: &str) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE admin_auth SET pending_secret = ?1, pending_expiry = ?2, pending_session = ?3
             WHERE id = 1",
            params![secret.value.expose(), secret.expires, session],
        )?;
        Ok(())
    }

    /// The replacement TOTP secret on offer and the session it belongs to.
    pub fn offered_totp(&self) -> Result<Option<(Expiring, String)>, StoreError> {
        let offered = self.connection.query_row(
            "SELECT pending_secret, pending_expiry, pending_session FROM admin_auth WHERE id = 1",
            [],
            |row| {
                let secret: Option<String> = row.get(0)?;
                let session: Option<String> = row.get(2)?;
                let expires: i64 = row.get(1)?;
                Ok(secret.zip(session).map(|(secret, session)| {
                    let value = mailadmin_core::Secret::new(secret);
                    (Expiring { value, expires }, session)
                }))
            },
        )?;
        Ok(offered)
    }

    /// Puts the offered TOTP secret in place with new recovery codes, if this very offer is
    /// still open to this session, the session is still recent, and the code is newer than the
    /// last one used. Ends every session.
    pub fn replace_totp(&mut self, replacement: &TotpReplacement) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let session = RecentSession {
            digest: &replacement.session,
            since: replacement.recent_since,
        };
        if !recent(&transaction, &session)? {
            return Ok(false);
        }
        let changed = transaction.execute(
            "UPDATE admin_auth SET totp_secret = ?1, last_step = ?2 WHERE id = 1
             AND pending_session = ?3 AND pending_expiry > ?4 AND last_step < ?2
             AND pending_secret = ?5",
            params![
                replacement.sealed_secret,
                replacement.step,
                replacement.session,
                replacement.now,
                replacement.offered
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        replace_recovery_codes(&transaction, &replacement.recovery_verifiers)?;
        invalidate(&transaction)?;
        audit(&transaction, replacement.now, ("totp", "replaced"))?;
        transaction.commit()?;
        Ok(true)
    }

    /// Deletes sessions and challenges that can no longer be used.
    pub fn prune_sign_in(&mut self, now: i64) -> Result<(), StoreError> {
        for statement in [
            "DELETE FROM sessions WHERE absolute_expiry <= ?1",
            "DELETE FROM auth_challenges WHERE expiry <= ?1",
            "DELETE FROM otp_codes WHERE expiry <= ?1",
        ] {
            self.connection.execute(statement, [now])?;
        }
        Ok(())
    }

    /// A write transaction that takes the lock at once.
    pub(crate) fn immediate(&mut self) -> Result<Transaction<'_>, StoreError> {
        Ok(self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

fn challenge_from(row: &Row<'_>) -> rusqlite::Result<Option<Challenge>> {
    let purpose: String = row.get(1)?;
    let Some(purpose) = ChallengePurpose::parse(&purpose) else {
        return Ok(None);
    };
    Ok(Some(Challenge {
        digest: row.get(0)?,
        purpose,
        session: row.get(2)?,
        revision: row.get(3)?,
        created: row.get(4)?,
        expires: row.get(5)?,
    }))
}

fn session_from(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        digest: row.get(0)?,
        revision: row.get(1)?,
        created: row.get(2)?,
        last_activity: row.get(3)?,
        expires: row.get(4)?,
        recent_auth: row.get(5)?,
    })
}

/// Uses up a factor; `false` if it was already used or never valid.
fn consume(connection: &Connection, answer: &Answer<'_>) -> Result<bool, StoreError> {
    let changed = match answer.factor {
        Factor::TotpStep(step) => connection.execute(
            "UPDATE admin_auth SET last_step = ?1 WHERE id = 1 AND last_step < ?1",
            [step],
        )?,
        Factor::Recovery(verifier) => connection.execute(
            "UPDATE recovery_codes SET consumed = 1 WHERE verifier = ?1 AND consumed = 0",
            [verifier],
        )?,
        Factor::Email(verifier) => email_code(connection, answer, verifier)?,
    };
    Ok(changed == 1)
}

/// Counts an attempt at the emailed code of the challenge, then uses it up if it matches.
fn email_code(
    connection: &Connection,
    answer: &Answer<'_>,
    verifier: &str,
) -> Result<usize, StoreError> {
    let challenge = &answer.challenge.digest;
    let counted = connection.execute(
        "UPDATE otp_codes SET attempts = attempts + 1 WHERE challenge_hash = ?1
         AND consumed = 0 AND expiry > ?2 AND attempts < ?3",
        params![challenge, answer.now, EMAIL_ATTEMPTS],
    )?;
    if counted == 0 {
        return Ok(0);
    }
    Ok(connection.execute(
        "UPDATE otp_codes SET consumed = 1 WHERE challenge_hash = ?1 AND verifier = ?2",
        params![challenge, verifier],
    )?)
}

/// Whether the challenge still exists unexpired under the current revision, with its session
/// (re-authentication) still there.
fn still_open(connection: &Connection, answer: &Answer<'_>) -> Result<bool, StoreError> {
    let challenge = answer.challenge;
    let open = connection
        .query_row(
            "SELECT 1 FROM auth_challenges WHERE token_hash = ?1 AND purpose = ?2 AND expiry > ?3
             AND revision = (SELECT revision FROM admin_auth WHERE id = 1)
             AND session_hash IS ?4
             AND (session_hash IS NULL OR session_hash IN (SELECT token_hash FROM sessions))",
            params![
                challenge.digest,
                challenge.purpose.as_str(),
                answer.now,
                challenge.session
            ],
            |_| Ok(()),
        )
        .optional()?;
    Ok(open.is_some())
}

fn complete(connection: &Connection, answer: &Answer<'_>) -> Result<(), StoreError> {
    let challenge = answer.challenge;
    connection.execute(
        "DELETE FROM auth_challenges WHERE token_hash = ?1",
        [&challenge.digest],
    )?;
    match (challenge.purpose, answer.new_session) {
        (ChallengePurpose::Login, Some(session)) => insert_session(connection, session),
        (ChallengePurpose::Reauth, _) => {
            connection.execute(
                "UPDATE sessions SET recent_auth = ?2 WHERE token_hash = ?1",
                params![challenge.session, answer.now],
            )?;
            Ok(())
        }
        _ => Err(StoreError::NotFound),
    }
}

fn insert_session(connection: &Connection, session: &Session) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO sessions (token_hash, revision, created, last_activity, absolute_expiry,
         recent_auth) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session.digest,
            session.revision,
            session.created,
            session.last_activity,
            session.expires,
            session.recent_auth
        ],
    )?;
    Ok(())
}

/// Whether the session exists and re-authenticated after `since`.
fn recent(connection: &Connection, session: &RecentSession<'_>) -> Result<bool, StoreError> {
    let found = connection
        .query_row(
            "SELECT 1 FROM sessions WHERE token_hash = ?1 AND recent_auth > ?2",
            params![session.digest, session.since],
            |_| Ok(()),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Ends every session, challenge and emailed code, voids offers, and raises the revision.
fn invalidate(connection: &Connection) -> Result<(), StoreError> {
    connection.execute_batch(
        "DELETE FROM sessions; DELETE FROM auth_challenges; DELETE FROM otp_codes;
         UPDATE admin_auth SET revision = revision + 1, pending_secret = NULL,
         pending_expiry = 0, pending_session = NULL, enrollment_secret = NULL,
         bootstrap_hash = NULL, bootstrap_expiry = 0 WHERE id = 1;",
    )?;
    Ok(())
}

/// Reservation times of a bucket since `since`, oldest first, of one peer or of everyone.
fn reserved_times(
    connection: &Connection,
    bucket: &str,
    peer: Option<&str>,
    since: i64,
) -> Result<Vec<i64>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT reserved_at FROM auth_rate_limits WHERE bucket = ?1 AND reserved_at > ?2
         AND (?3 IS NULL OR peer = ?3) ORDER BY reserved_at",
    )?;
    let rows = statement.query_map(params![bucket, since, peer], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// When a full window frees its oldest slot, or `None` while there is room.
fn wait_for(times: &[i64], limit: usize, window: i64) -> Option<i64> {
    let first_counted = times.len().checked_sub(limit)?;
    times
        .get(first_counted)
        .map(|oldest| oldest.saturating_add(window))
}
