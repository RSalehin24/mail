//! TOTP (RFC 6238) as authenticator apps expect it: HMAC-SHA1, 30-second steps, 6 digits.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};

const SECRET_BYTES: usize = 20;
const STEP_SECONDS: i64 = 30;
const DIGITS: usize = 6;
const MODULUS: u32 = 1_000_000;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The shared secret between the server and the owner's authenticator.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpSecret(Vec<u8>);

impl std::fmt::Debug for TotpSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TotpSecret(***)")
    }
}

impl TotpSecret {
    /// A new random secret, or `None` if the random source fails.
    #[must_use]
    pub fn generate() -> Option<Self> {
        let mut bytes = vec![0_u8; SECRET_BYTES];
        SystemRandom::new().fill(&mut bytes).ok()?;
        Some(Self(bytes))
    }

    /// Restores a secret from its raw bytes.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The raw bytes, for sealing.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// The unpadded base32 form the owner types into an authenticator.
    #[must_use]
    pub fn base32(&self) -> String {
        let mut text = String::new();
        let (mut buffer, mut bits) = (0_u32, 0_u32);
        for byte in &self.0 {
            buffer = (buffer << 8) | u32::from(*byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                text.push(base32_digit(buffer >> bits));
            }
        }
        if bits > 0 {
            text.push(base32_digit(buffer << (5 - bits)));
        }
        text
    }

    /// The code of one time step (Unix time divided by 30).
    #[must_use]
    pub fn code(&self, step: i64) -> Option<String> {
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &self.0);
        let tag = hmac::sign(&key, &step.to_be_bytes());
        let tag = tag.as_ref();
        let offset = usize::from(tag.last()? & 0x0f);
        let word: [u8; 4] = tag.get(offset..offset + 4)?.try_into().ok()?;
        let value = (u32::from_be_bytes(word) & 0x7fff_ffff) % MODULUS;
        Some(format!("{value:0DIGITS$}"))
    }

    /// The time step `code` belongs to, allowing one step of clock difference either way.
    #[must_use]
    pub fn matching_step(&self, code: &str, now: i64) -> Option<i64> {
        let current = now.div_euclid(STEP_SECONDS);
        (current - 1..=current + 1).rev().find(|step| {
            self.code(*step).is_some_and(|expected| {
                verify_slices_are_equal(expected.as_bytes(), code.as_bytes()).is_ok()
            })
        })
    }
}

fn base32_digit(value: u32) -> char {
    let index = usize::try_from(value & 31).unwrap_or_default();
    BASE32.get(index).copied().map_or('A', char::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> TotpSecret {
        TotpSecret::from_bytes(b"12345678901234567890".to_vec())
    }

    /// RFC 6238 appendix B (SHA-1), cut to the last six digits.
    #[test]
    fn the_rfc_vectors_match() {
        for (time, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
        ] {
            assert_eq!(reference().code(time / 30).as_deref(), Some(code), "{time}");
        }
    }

    #[test]
    fn one_step_of_clock_difference_is_accepted_and_no_more() {
        let secret = reference();
        let code = secret.code(100).expect("code");
        for now in [99 * 30, 100 * 30, 101 * 30 + 29] {
            assert_eq!(secret.matching_step(&code, now), Some(100), "{now}");
        }
        for now in [99 * 30 - 1, 102 * 30] {
            assert_eq!(secret.matching_step(&code, now), None, "{now}");
        }
    }

    #[test]
    fn malformed_codes_match_nothing() {
        for code in ["", "28708", "2870821", "abcdef", " 87082"] {
            assert_eq!(reference().matching_step(code, 59), None, "{code:?}");
        }
    }

    /// RFC 4648 section 10, without padding.
    #[test]
    fn base32_matches_the_rfc_vectors() {
        for (bytes, text) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            let secret = TotpSecret::from_bytes(bytes.as_bytes().to_vec());
            assert_eq!(secret.base32(), text);
        }
    }

    #[test]
    fn generated_secrets_are_160_bits_differ_and_hide_from_debug() {
        let first = TotpSecret::generate().expect("secret");
        let second = TotpSecret::generate().expect("secret");
        assert_eq!(first.base32().len(), 32);
        assert_ne!(first, second);
        assert_eq!(format!("{first:?}"), "TotpSecret(***)");
    }
}
