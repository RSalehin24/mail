//! Turning stored bytes into IMAP strings, whatever they contain.

use imap_types::core::{IString, Literal, NString};

/// A quoted string or literal. IMAP strings cannot hold NUL, so each is replaced by `?`,
/// which keeps every size and offset true.
pub(crate) fn istring(mut bytes: Vec<u8>) -> IString<'static> {
    bytes
        .iter_mut()
        .filter(|byte| **byte == 0)
        .for_each(|byte| *byte = b'?');
    // Without NUL every byte sequence is a valid literal, so the fallback is never taken.
    IString::try_from(bytes).unwrap_or_else(|_| IString::from(Literal::unvalidated(Vec::new())))
}

pub(crate) fn text(value: &str) -> IString<'static> {
    istring(value.as_bytes().to_vec())
}

pub(crate) fn nstring(bytes: Option<Vec<u8>>) -> NString<'static> {
    NString(bytes.map(istring))
}
