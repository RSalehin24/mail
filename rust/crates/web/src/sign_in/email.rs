//! Emailed sign-in codes (7.3 with 7.5): a second factor the owner may turn on once a delivery
//! test from the code sender is confirmed under the current relay settings, as in the old
//! dashboard. Sending the mail is the caller's job (`RelayDesk::send_code`).

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::Secret;
use mailadmin_store::{ChallengePurpose, Factor};

use super::{AuthError, Authenticator, CHALLENGE_PURPOSE, FactorAttempt, Need};

const EMAIL_CODE_PURPOSE: &str = "email-otp";
const CODE_MODULUS: u32 = 1_000_000;
/// The largest multiple of a million below 2^32, so every code is equally likely.
const UNBIASED_BELOW: u32 = 4_294_000_000;

/// The email factor as the security page shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmailStatus {
    /// The owner turned it on.
    pub enabled: bool,
    /// A delivery from the code sender to the owner is confirmed under the current settings.
    pub delivery_verified: bool,
}

impl EmailStatus {
    /// Codes can be sent and used.
    #[must_use]
    pub fn available(self) -> bool {
        self.enabled && self.delivery_verified
    }
}

impl Authenticator {
    /// Lets this sign-in offer emailed codes, sent from `sender` (the postmaster mailbox).
    #[must_use]
    pub fn with_email_codes(mut self, sender: &str) -> Self {
        self.code_sender = Some(sender.to_owned());
        self
    }

    /// Whether emailed codes are on and deliverable. Blocking: reads the store.
    pub fn email_status(&self) -> Result<EmailStatus, AuthError> {
        let Some(sender) = &self.code_sender else {
            return Ok(EmailStatus {
                enabled: false,
                delivery_verified: false,
            });
        };
        let store = self.lock()?;
        Ok(EmailStatus {
            enabled: store.email_codes_enabled()?,
            delivery_verified: store.codes_deliverable(sender, &self.owner)?,
        })
    }

    /// Whether emailed codes can be used now; a failure to read counts as no.
    #[must_use]
    pub fn email_available(&self) -> bool {
        self.email_status().is_ok_and(EmailStatus::available)
    }

    /// Turns emailed codes on or off for a recently re-authenticated session; on needs a
    /// confirmed delivery.
    pub fn set_email_codes(
        &self,
        session: &Secret<String>,
        enabled: bool,
        now: i64,
    ) -> Result<EmailStatus, AuthError> {
        self.session(session, Need::Recent, now)?;
        if enabled && !self.email_status()?.delivery_verified {
            return Err(AuthError::DeliveryUnconfirmed);
        }
        self.lock()?.set_email_codes(enabled, now)?;
        self.email_status()
    }

    /// A new code for a challenge (owned by `session` for re-authentication), recorded as a
    /// digest; the caller mails it to the owner.
    pub fn issue_email_code(
        &self,
        challenge: &Secret<String>,
        session: Option<&Secret<String>>,
        now: i64,
    ) -> Result<Secret<String>, AuthError> {
        let (purpose, owner) = match session {
            Some(token) => (
                ChallengePurpose::Reauth,
                Some(self.session(token, Need::Session, now)?),
            ),
            None => (ChallengePurpose::Login, None),
        };
        let open = self.valid_challenge(challenge, (purpose, owner.as_deref()), now)?;
        if !self.email_available() {
            return Err(AuthError::EmailUnavailable);
        }
        let code = random_code()?;
        let verifier = self.code_verifier(&open.digest, &code);
        match self
            .lock()?
            .issue_email_code(&open.digest, &verifier, now)?
        {
            Some(wait) => Err(AuthError::ResendLimited(wait)),
            None => Ok(Secret::new(code)),
        }
    }

    /// Voids the code of a challenge whose mail could not be sent.
    pub fn void_email_code(&self, challenge: &Secret<String>) -> Result<(), AuthError> {
        let digest = self.keys.digest(challenge.expose(), CHALLENGE_PURPOSE);
        self.lock()?.void_email_code(&digest)?;
        Ok(())
    }

    /// The email factor as the store checks it.
    pub(super) fn email_factor(&self, attempt: &FactorAttempt) -> Result<Factor, AuthError> {
        if !self.email_available() {
            return Err(AuthError::EmailUnavailable);
        }
        let challenge = self
            .keys
            .digest(attempt.challenge.expose(), CHALLENGE_PURPOSE);
        Ok(Factor::Email(
            self.code_verifier(&challenge, attempt.code.expose()),
        ))
    }

    fn code_verifier(&self, challenge_digest: &str, code: &str) -> String {
        self.keys
            .digest(&format!("{challenge_digest}:{code}"), EMAIL_CODE_PURPOSE)
    }
}

/// Six random digits.
fn random_code() -> Result<String, AuthError> {
    let random = SystemRandom::new();
    loop {
        let mut bytes = [0_u8; 4];
        random.fill(&mut bytes).map_err(|_| AuthError::Internal)?;
        let value = u32::from_be_bytes(bytes);
        if value < UNBIASED_BELOW {
            return Ok(format!("{:06}", value % CODE_MODULUS));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_six_digits_and_vary() {
        let codes: Vec<String> = (0..20).map(|_| random_code().expect("code")).collect();
        assert!(
            codes
                .iter()
                .all(|code| code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()))
        );
        assert!(
            codes
                .iter()
                .any(|code| code != codes.first().expect("first"))
        );
    }
}
