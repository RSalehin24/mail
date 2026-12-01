//! Reading one command line and checking what it carries.

use smtp_proto::{
    Error as ParseError, MAIL_BODY_7BIT, MAIL_BODY_8BITMIME, MailFrom, RcptTo, Request,
};

const LONGEST_NAME: usize = 255;

/// Parses a line already cut at its CR LF, so it holds no other CR or LF.
pub(crate) fn parse(mut line: Vec<u8>) -> Result<Request<String>, ParseError> {
    line.extend_from_slice(b"\r\n");
    let mut request = Request::parse(&mut line.iter()).map(Request::into_owned)?;
    // The parser returns `<postmaster>`, which every server must accept, as an empty address,
    // the same as `<>`.
    if let Request::Rcpt { to } = &mut request
        && to.address.is_empty()
        && path_of(&line).is_some_and(|path| path.eq_ignore_ascii_case(b"postmaster"))
    {
        "postmaster".clone_into(&mut to.address);
    }
    Ok(request)
}

/// What is between the first `<` and the `>` after it.
fn path_of(line: &[u8]) -> Option<&[u8]> {
    let from = line.iter().position(|&byte| byte == b'<')? + 1;
    let rest = line.get(from..)?;
    rest.get(..rest.iter().position(|&byte| byte == b'>')?)
}

/// Visible ASCII of a sensible length. Host names and addresses end up in headers and logs.
pub(crate) fn is_plain(text: &str) -> bool {
    !text.is_empty() && text.len() <= LONGEST_NAME && text.bytes().all(|b| b.is_ascii_graphic())
}

/// An address that means the same to everyone who reads it later: plain, at most one `@`, and
/// none of the characters only a quoted local part could carry (the parser drops the quotes,
/// which would change where the address ends).
pub(crate) fn is_address(text: &str) -> bool {
    is_plain(text)
        && text.matches('@').count() <= 1
        && !text.contains(['<', '>', '(', ')', '[', ']', '\\', ',', ';', ':', '"'])
}

/// Only `SIZE`, `BODY=7BIT|8BITMIME` and `AUTH=` (ignored) are supported on `MAIL`.
pub(crate) fn sender_parameters_supported(from: &MailFrom<String>) -> bool {
    from.flags & !(MAIL_BODY_7BIT | MAIL_BODY_8BITMIME) == 0
        && from.trans_id.is_none()
        && from.by == 0
        && from.env_id.is_none()
        && from.solicit.is_none()
        && from.mtrk.is_none()
        && from.hold_for == 0
        && from.hold_until == 0
        && from.mt_priority == 0
}

/// No `RCPT` parameter is supported: no extension that defines one is offered.
pub(crate) fn recipient_parameters_supported(to: &RcptTo<String>) -> bool {
    to.flags == 0 && to.orcpt.is_none() && to.rrvs == 0
}
