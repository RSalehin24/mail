//! Mailbox addresses, with the same rules as the previous dashboard (`shared/validation.py`).

use std::fmt;

const MAX_LOCAL_LENGTH: usize = 64;
const MAX_DOMAIN_LENGTH: usize = 253;
/// The SMTP path limit (RFC 5321 section 4.5.3.1.3) leaves 254 characters for the address.
const MAX_ADDRESS_LENGTH: usize = 254;
const MAX_LABEL_LENGTH: usize = 63;
const RESERVED_LOCAL_PARTS: [&str; 4] = ["postmaster", "abuse", "hostmaster", "mailer-daemon"];

/// Why a text is not a valid mailbox address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// No `@`, or the local part breaks the rules.
    #[error("invalid local part")]
    LocalPart,
    /// The whole address is longer than SMTP allows.
    #[error("address too long")]
    Length,
    /// The domain is not a lower-case dotted name.
    #[error("invalid domain")]
    Domain,
}

/// A validated, lower-case `local@domain` address.
///
/// Whether the domain is one of ours is decided by the domain table, not here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address {
    text: String,
    at: usize,
}

impl Address {
    /// Parses and normalises (lower-cases) an address.
    pub fn parse(value: &str) -> Result<Self, AddressError> {
        if value.len() > MAX_ADDRESS_LENGTH {
            return Err(AddressError::Length);
        }
        // ASCII only: look-alikes such as the Kelvin sign stay non-ASCII and are rejected.
        let text = value.to_ascii_lowercase();
        let at = text.find('@').ok_or(AddressError::LocalPart)?;
        let (local, rest) = text.split_at(at);
        let domain = rest.get(1..).ok_or(AddressError::Domain)?;
        if !is_local_part(local) {
            return Err(AddressError::LocalPart);
        }
        if !is_domain(domain) {
            return Err(AddressError::Domain);
        }
        Ok(Self { text, at })
    }

    /// The part before the `@`.
    pub fn local(&self) -> &str {
        self.text.get(..self.at).unwrap_or_default()
    }

    /// The part after the `@`.
    pub fn domain(&self) -> &str {
        self.text.get(self.at + 1..).unwrap_or_default()
    }

    /// The whole address.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Names that may not be created as ordinary mailboxes.
    pub fn is_reserved(&self) -> bool {
        RESERVED_LOCAL_PARTS.contains(&self.local())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

fn is_alphanumeric(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn starts_and_ends_alphanumeric(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.first().copied().is_some_and(is_alphanumeric)
        && bytes.last().copied().is_some_and(is_alphanumeric)
}

fn is_local_part(local: &str) -> bool {
    local.len() <= MAX_LOCAL_LENGTH
        && starts_and_ends_alphanumeric(local)
        && !local.contains("..")
        && local
            .bytes()
            .all(|byte| is_alphanumeric(byte) || b"._-".contains(&byte))
}

/// Whether a text is a lower-case dotted domain name.
pub fn is_domain(domain: &str) -> bool {
    domain.len() <= MAX_DOMAIN_LENGTH && domain.contains('.') && domain.split('.').all(is_label)
}

fn is_label(label: &str) -> bool {
    label.len() <= MAX_LABEL_LENGTH
        && starts_and_ends_alphanumeric(label)
        && label
            .bytes()
            .all(|byte| is_alphanumeric(byte) || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn accepts_and_lowercases() {
        let address = Address::parse("No-Reply@Library.RSalehin24.me").expect("valid");
        assert_eq!(address.local(), "no-reply");
        assert_eq!(address.domain(), "library.rsalehin24.me");
        assert_eq!(address.to_string(), "no-reply@library.rsalehin24.me");
    }

    #[test]
    fn rejects_bad_local_parts() {
        let long = format!("{}@example.me", "a".repeat(65));
        for value in [
            "@a.me",
            ".a@a.me",
            "a.@a.me",
            "a..b@a.me",
            "a+b@a.me",
            "a b@a.me",
            "plain",
        ] {
            assert_eq!(
                Address::parse(value),
                Err(AddressError::LocalPart),
                "{value}"
            );
        }
        assert_eq!(Address::parse(&long), Err(AddressError::LocalPart));
        assert!(Address::parse(&format!("{}@example.me", "a".repeat(64))).is_ok());
    }

    #[test]
    fn rejects_bad_domains() {
        for value in [
            "a@", "a@me", "a@.me", "a@me.", "a@-x.me", "a@x-.me", "a@x_y.me", "a@b@c.me",
        ] {
            assert_eq!(Address::parse(value), Err(AddressError::Domain), "{value}");
        }
    }

    #[test]
    fn rejects_addresses_over_the_smtp_limit() {
        let label = "d".repeat(63);
        let domain = format!("{label}.{label}.{label}.me");
        let fits = format!("{}@{domain}", "a".repeat(253 - domain.len()));
        assert_eq!(fits.len(), 254);
        assert!(Address::parse(&fits).is_ok());
        assert_eq!(
            Address::parse(&format!("a{fits}")),
            Err(AddressError::Length)
        );
    }

    #[test]
    fn look_alike_letters_are_not_lowercased_into_ascii() {
        let kelvin = "\u{212A}ey@rsalehin24.me";
        assert_eq!(Address::parse(kelvin), Err(AddressError::LocalPart));
    }

    #[test]
    fn reserved_names_are_recognised() {
        assert!(
            Address::parse("postmaster@rsalehin24.me")
                .expect("valid")
                .is_reserved()
        );
        assert!(
            !Address::parse("mail@rsalehin24.me")
                .expect("valid")
                .is_reserved()
        );
    }

    proptest! {
        #[test]
        fn never_panics_and_is_idempotent(value in "\\PC{0,80}") {
            if let Ok(address) = Address::parse(&value) {
                prop_assert_eq!(Address::parse(address.as_str()), Ok(address.clone()));
            }
        }
    }
}
