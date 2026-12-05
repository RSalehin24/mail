//! What the owner sees when adding a TOTP secret to an authenticator: the secret, its
//! `otpauth://` link and that link as a QR code (`/api/setup`, `/api/security/totp`).

use std::fmt::Write;

use mailadmin_core::encode_base64;
use qrcodegen::{QrCode, QrCodeEcc};

use crate::TotpSecret;

/// The name authenticator apps show above the code, as the old dashboard used.
const ISSUER: &str = "Mail Admin";
/// Light modules around the code, as the QR standard asks.
const QUIET_ZONE: i32 = 4;

/// The secret in the three forms the UI shows.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpOffer {
    /// Unpadded base32, to type in.
    pub secret: String,
    /// `otpauth://totp/...`, to tap on a phone.
    pub uri: String,
    /// `data:image/svg+xml;base64,...`, to scan.
    pub qr: String,
}

impl std::fmt::Debug for TotpOffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TotpOffer(***)")
    }
}

impl TotpOffer {
    /// The offer of `secret` for the account `account` (the owner's address).
    #[must_use]
    pub fn new(secret: &TotpSecret, account: &str) -> Option<Self> {
        Self::for_issuer(secret, account, ISSUER)
    }

    /// The same, under another name in the authenticator (the webmail uses the server's name).
    #[must_use]
    pub fn for_issuer(secret: &TotpSecret, account: &str, issuer: &str) -> Option<Self> {
        let secret = secret.base32();
        let uri = format!(
            "otpauth://totp/{}:{}?secret={secret}&issuer={}",
            percent_encode(issuer),
            percent_encode(account),
            percent_encode(issuer)
        );
        let code = QrCode::encode_text(&uri, QrCodeEcc::Medium).ok()?;
        let svg = encode_base64(svg(&code).as_bytes());
        let qr = format!("data:image/svg+xml;base64,{}", String::from_utf8(svg).ok()?);
        Some(Self { secret, uri, qr })
    }
}

/// RFC 3986 percent-encoding of everything but the unreserved characters.
fn percent_encode(text: &str) -> String {
    text.bytes().fold(String::new(), |mut encoded, byte| {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(encoded, "%{byte:02X}");
        }
        encoded
    })
}

/// The code as one SVG path of unit squares, black on white.
fn svg(code: &QrCode) -> String {
    let side = code.size() + 2 * QUIET_ZONE;
    let mut path = String::new();
    for y in 0..code.size() {
        for x in (0..code.size()).filter(|&x| code.get_module(x, y)) {
            let _ = write!(path, "M{},{}h1v1h-1z", x + QUIET_ZONE, y + QUIET_ZONE);
        }
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" \
         shape-rendering=\"crispEdges\"><rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\
         <path d=\"{path}\" fill=\"#000\"/></svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_names_issuer_and_account_and_carries_the_secret() {
        let secret = TotpSecret::from_bytes(vec![0; 20]);
        let offer = TotpOffer::new(&secret, "owner@example.org").expect("offer");
        assert_eq!(offer.secret, "A".repeat(32));
        assert_eq!(
            offer.uri,
            format!(
                "otpauth://totp/Mail%20Admin:owner%40example.org?secret={}&issuer=Mail%20Admin",
                "A".repeat(32)
            )
        );
        assert!(offer.qr.starts_with("data:image/svg+xml;base64,PHN2Zy"));
        assert_eq!(format!("{offer:?}"), "TotpOffer(***)");
    }

    #[test]
    fn the_svg_has_a_quiet_zone_and_one_square_per_dark_module() {
        let code = QrCode::encode_text("x", QrCodeEcc::Medium).expect("code");
        let picture = svg(&code);
        let side = code.size() + 8;
        assert!(picture.contains(&format!("viewBox=\"0 0 {side} {side}\"")));
        let dark = (0..code.size())
            .flat_map(|y| (0..code.size()).map(move |x| (x, y)))
            .filter(|&(x, y)| code.get_module(x, y))
            .count();
        assert_eq!(picture.matches('M').count(), dark);
        // The top-left finder pattern starts at the quiet zone's edge.
        assert!(picture.contains("M4,4h1v1h-1z"));
    }
}
