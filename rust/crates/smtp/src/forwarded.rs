//! A message forwarded to an outside address (D-175): sent in the name of the forwarding
//! address, so the relay accepts it and DMARC at the destination passes. The original author
//! stays reachable through `Reply-To`; `X-Forwarded-By` counts the hops (03-PROTOCOLS 1.3).

use mail_parser::MessageParser;

use crate::trace::{header_section, is_named};

/// Forwarded this many times already, a message is not forwarded again: a loop.
pub const MOST_HOPS: usize = 3;
/// Characters of the original author's name kept in the new `From`.
const LONGEST_NAME: usize = 64;
/// A `From` line longer than this is not copied into `Reply-To`, which would pass 998.
const LONGEST_COPIED_FROM: usize = 900;
/// Fields that speak for the original sender and would be wrong, or fail, after the rewrite.
const REPLACED: [&str; 4] = ["From", "Sender", "Return-Path", "DKIM-Signature"];

/// How often the message has been forwarded on the way here.
#[must_use]
pub fn hops(raw: &[u8]) -> usize {
    let (fields, _) = header_section(raw);
    fields
        .iter()
        .filter(|field| is_named(field, "X-Forwarded-By"))
        .count()
}

/// The message as it is sent on for the forwarding address `by`.
#[must_use]
pub fn forwarded(raw: &[u8], by: &str) -> Vec<u8> {
    let (fields, rest) = header_section(raw);
    let from = fields.iter().find(|field| is_named(field, "From")).copied();
    let domain = by.rsplit_once('@').map_or(by, |(_, domain)| domain);
    let name = from.map_or_else(|| "unknown sender".to_owned(), author_name);
    let mut out =
        format!("X-Forwarded-By: {by}\r\nFrom: \"{name} via {domain}\" <{by}>\r\n").into_bytes();
    let has_reply_to = fields.iter().any(|field| is_named(field, "Reply-To"));
    if let (Some(from), false) = (from, has_reply_to) {
        out.extend_from_slice(&reply_to(from));
    }
    for field in fields {
        if !REPLACED.iter().any(|name| is_named(field, name)) {
            out.extend_from_slice(field);
        }
    }
    out.extend_from_slice(rest);
    out
}

/// `Reply-To` with the original value as written, so replies reach the author; only the
/// address when the line would grow too long.
fn reply_to(from: &[u8]) -> Vec<u8> {
    let colon = from
        .iter()
        .position(|&byte| byte == b':')
        .map_or(from.len(), |at| at + 1);
    let value = from.get(colon..).unwrap_or_default();
    if from.len() <= LONGEST_COPIED_FROM {
        return [b"Reply-To:".as_slice(), value].concat();
    }
    match author(from).and_then(|(_, address)| address) {
        Some(address) => format!("Reply-To: <{address}>\r\n").into_bytes(),
        None => Vec::new(),
    }
}

/// The first author's display name and address, decoded.
fn author(field: &[u8]) -> Option<(Option<String>, Option<String>)> {
    let mut alone = field.to_vec();
    alone.extend_from_slice(b"\r\n");
    let parsed = MessageParser::new().parse(&alone)?;
    let mailbox = parsed.from()?.mailboxes().next()?;
    Some((
        mailbox.name().map(str::to_owned),
        mailbox.address().map(str::to_owned),
    ))
}

/// The author's display name, or address, as plain text safe inside a quoted string.
fn author_name(field: &[u8]) -> String {
    let (name, address) = author(field).unwrap_or_default();
    // A name that is not plain ASCII would be mangled, and one that still holds encoded
    // words would be decoded again by the reader: the address is shown instead.
    let plain = |name: &String| name.is_ascii() && !name.contains("=?");
    let first = name.filter(plain).or(address);
    let printable: String = first
        .unwrap_or_default()
        .chars()
        .filter(|character| character.is_ascii_graphic() || *character == ' ')
        .filter(|character| !matches!(character, '"' | '\\'))
        .take(LONGEST_NAME)
        .collect();
    let printable = printable.trim();
    if printable.is_empty() {
        "unknown sender".to_owned()
    } else {
        printable.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BY: &str = "shop@rsalehin24.me";

    fn text(raw: &str) -> String {
        String::from_utf8(forwarded(raw.as_bytes(), BY)).expect("utf8")
    }

    #[test]
    fn the_author_moves_to_reply_to_and_the_body_is_untouched() {
        let out = text(
            "From: Alice Doe <alice@gmail.com>\r\nSender: x@gmail.com\r\n\
             DKIM-Signature: v=1;\r\n b=abc\r\nSubject: hi\r\n\r\nFrom: not a header\r\n",
        );
        assert_eq!(
            out,
            "X-Forwarded-By: shop@rsalehin24.me\r\n\
             From: \"Alice Doe via rsalehin24.me\" <shop@rsalehin24.me>\r\n\
             Reply-To: Alice Doe <alice@gmail.com>\r\n\
             Subject: hi\r\n\r\nFrom: not a header\r\n"
        );
    }

    #[test]
    fn an_existing_reply_to_stays_and_odd_names_are_made_safe() {
        let out = text("From: \"Ev\\\"il\" <e@x.org>\r\nReply-To: list@x.org\r\n\r\nb");
        assert!(
            out.contains("From: \"Evil via rsalehin24.me\" <shop@rsalehin24.me>\r\n"),
            "{out}"
        );
        assert!(out.contains("Reply-To: list@x.org\r\n"), "{out}");
        assert_eq!(out.matches("Reply-To").count(), 1, "{out}");
        let plain = text("From: bob@example.net\r\n\r\nb");
        assert!(
            plain.contains("\"bob@example.net via rsalehin24.me\""),
            "{plain}"
        );
        let german = text("From: =?utf-8?q?J=C3=B6rg?= <j@x.de>\r\n\r\nb");
        assert!(german.contains("\"j@x.de via rsalehin24.me\""), "{german}");
        let nested =
            text("From: =?utf-8?q?=3D=3Futf-8=3Fq=3Fceo=40bank.com=3F=3D?= <e@x.org>\r\n\r\nb");
        assert!(nested.contains("\"e@x.org via rsalehin24.me\""), "{nested}");
        let long = format!("From: \"{}\" <l@x.org>\r\n\r\nb", "n".repeat(950));
        let long = text(&long);
        assert!(long.contains("Reply-To: <l@x.org>\r\n"), "{long}");
        assert!(long.lines().all(|line| line.len() <= 998));
        let none = text("Subject: no author\r\n\r\nb");
        assert!(
            none.contains("\"unknown sender via rsalehin24.me\""),
            "{none}"
        );
        assert!(!none.contains("Reply-To"), "{none}");
    }

    #[test]
    fn hops_are_counted() {
        let once = forwarded(b"From: a@b.c\r\n\r\nx", BY);
        let twice = forwarded(&once, BY);
        assert_eq!(
            (hops(b"From: a@b.c\r\n\r\nx"), hops(&once), hops(&twice)),
            (0, 1, 2)
        );
    }
}
