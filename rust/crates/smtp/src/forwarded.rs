//! A message forwarded to an outside address (D-175): sent in the name of the forwarding
//! address, so the relay accepts it and DMARC at the destination passes. The original author
//! stays reachable through `Reply-To`; `X-Forwarded-By` counts the hops (03-PROTOCOLS 1.3).

use mail_parser::MessageParser;

use crate::trace::{header_section, is_named};

/// Forwarded this many times already, a message is not forwarded again: a loop.
pub const MOST_HOPS: usize = 3;
/// Characters of the original author's name kept in the new `From`.
const LONGEST_NAME: usize = 64;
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
        // The original value, as written: replies go to the author.
        out.extend_from_slice(b"Reply-To:");
        let colon = from
            .iter()
            .position(|&byte| byte == b':')
            .map_or(from.len(), |at| at + 1);
        out.extend_from_slice(from.get(colon..).unwrap_or_default());
    }
    for field in fields {
        if !REPLACED.iter().any(|name| is_named(field, name)) {
            out.extend_from_slice(field);
        }
    }
    out.extend_from_slice(rest);
    out
}

/// The author's display name, or address, as plain text safe inside a quoted string.
fn author_name(field: &[u8]) -> String {
    let mut alone = field.to_vec();
    alone.extend_from_slice(b"\r\n");
    let parsed = MessageParser::new().parse(&alone);
    let first = parsed
        .as_ref()
        .and_then(|message| message.from())
        .and_then(|list| list.mailboxes().next())
        .and_then(|mailbox| mailbox.name().or(mailbox.address()).map(str::to_owned));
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
