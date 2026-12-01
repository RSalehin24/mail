//! Base64 as `AUTH` and `AUTHENTICATE` carry it (RFC 4648 section 4), read strictly: padded,
//! nothing but the alphabet, and unused bits zero, so that bytes have one spelling only.

/// The bytes `text` encodes, or `None` if it is not canonical base64.
#[must_use]
pub fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let padding = text.iter().rev().take_while(|&&byte| byte == b'=').count();
    if padding > 2 {
        return None;
    }
    let digits = text.get(..text.len() - padding)?;
    let mut bytes = Vec::with_capacity(digits.len() / 4 * 3 + 2);
    let mut bits: u32 = 0;
    let mut held = 0;
    for &digit in digits {
        bits = (bits << 6) | u32::from(value(digit)?);
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push(u8::try_from((bits >> held) & 0xff).ok()?);
        }
    }
    let unused = bits & ((1 << held) - 1);
    (unused == 0).then_some(bytes)
}

fn value(digit: u8) -> Option<u8> {
    match digit {
        b'A'..=b'Z' => Some(digit - b'A'),
        b'a'..=b'z' => Some(digit - b'a' + 26),
        b'0'..=b'9' => Some(digit - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The encoding the property test checks the decoder against.
    fn encode(bytes: &[u8]) -> Vec<u8> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut text = Vec::new();
        for group in bytes.chunks(3) {
            let mut padded = [0_u8; 4];
            padded
                .iter_mut()
                .skip(1)
                .zip(group)
                .for_each(|(to, from)| *to = *from);
            let bits = u32::from_be_bytes(padded);
            for position in 0..4 {
                let digit = (bits >> (18 - 6 * position)) & 0x3f;
                text.push(if position > group.len() {
                    b'='
                } else {
                    ALPHABET.get(digit as usize).copied().unwrap_or(b'?')
                });
            }
        }
        text
    }

    #[test]
    fn the_rfc_4648_examples() {
        for (text, bytes) in [
            ("", ""),
            ("Zg==", "f"),
            ("Zm8=", "fo"),
            ("Zm9v", "foo"),
            ("Zm9vYg==", "foob"),
            ("Zm9vYmE=", "fooba"),
            ("Zm9vYmFy", "foobar"),
        ] {
            assert_eq!(
                decode_base64(text.as_bytes()),
                Some(bytes.as_bytes().to_vec()),
                "{text}"
            );
        }
    }

    #[test]
    fn anything_but_the_canonical_form_is_refused() {
        for text in [
            "Zg",
            "Zg=",
            "Zg===",
            "Z===",
            "====",
            "Zh==",
            "Zm9=",
            "Zm=v",
            "Zm9v Zm9v",
            "Zm9v\r\n",
            "Zm-v",
            "Zm9",
            "=",
        ] {
            assert_eq!(decode_base64(text.as_bytes()), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn what_is_encoded_is_read_back(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
            prop_assert_eq!(decode_base64(&encode(&bytes)), Some(bytes));
        }

        #[test]
        fn whatever_is_read_has_one_spelling(text in "[A-Za-z0-9+/=]{0,40}") {
            if let Some(bytes) = decode_base64(text.as_bytes()) {
                prop_assert_eq!(encode(&bytes), text.into_bytes());
            }
        }
    }
}
