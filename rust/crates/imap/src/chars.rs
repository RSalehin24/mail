//! The character classes of RFC 3501 section 9.

/// `TEXT-CHAR`: what a quoted string can hold (7-bit, no NUL, CR or LF).
pub(crate) fn is_text(byte: u8) -> bool {
    matches!(byte, 0x01..=0x7f) && !matches!(byte, b'\r' | b'\n')
}

/// `ATOM-CHAR`
pub(crate) fn is_atom(byte: u8) -> bool {
    matches!(byte, 0x21..=0x7e)
        && !matches!(byte, b'(' | b')' | b'{' | b'%' | b'*' | b'"' | b'\\' | b']')
}

/// `ASTRING-CHAR`
pub(crate) fn is_astring(byte: u8) -> bool {
    is_atom(byte) || byte == b']'
}

/// `list-char`
pub(crate) fn is_list(byte: u8) -> bool {
    is_astring(byte) || matches!(byte, b'%' | b'*')
}
