//! What submission checks and adds in a message a signed-in user sends (03-PROTOCOLS
//! section 2): the author must be the account, and `Date` and `Message-ID` are added if
//! missing. No `Received` line is added, so the client's address is not handed on.

use mail_parser::MessageParser;

use crate::trace::{date_text, header_section, is_named};

/// What a completed message is stamped with.
#[derive(Debug, Clone, Copy)]
pub struct Completion<'a> {
    /// This server's name, the right side of a new `Message-ID`.
    pub hostname: &'a str,
    /// Unix seconds, for a new `Date`.
    pub now: i64,
    /// The left side of a new `Message-ID`; unique on this server.
    pub unique: &'a str,
}

/// Whether the message has exactly one `From` field and every address in it is `account`.
/// The header section must end at a blank line (or the end): a line that is not a header
/// would hide the fields after it from this check but not from other readers.
#[must_use]
pub fn written_by(raw: &[u8], account: &str) -> bool {
    let (fields, rest) = header_section(raw);
    if !(rest.is_empty() || rest.starts_with(b"\r\n")) {
        return false;
    }
    let mut from = fields.iter().filter(|field| is_named(field, "From"));
    let (Some(field), None) = (from.next(), from.next()) else {
        return false;
    };
    // Parsing the one field alone keeps the cost bounded by its size.
    let mut alone = field.to_vec();
    alone.extend_from_slice(b"\r\n");
    let Some(parsed) = MessageParser::new().parse(&alone) else {
        return false;
    };
    let Some(list) = parsed.from() else {
        return false;
    };
    let is_account = |text: &str| text.eq_ignore_ascii_case(account);
    let mut mailboxes = list.mailboxes().peekable();
    mailboxes.peek().is_some()
        && mailboxes.all(|mailbox| {
            // A display name that is an address is what readers see; it must be this one too.
            let name_ok = mailbox
                .name()
                .is_none_or(|name| !name.contains('@') || is_account(name));
            name_ok && mailbox.address().is_some_and(is_account)
        })
}

/// The message with `Date` and `Message-ID` in front where it has none.
#[must_use]
pub fn completed(raw: &[u8], completion: Completion<'_>) -> Vec<u8> {
    let (fields, _) = header_section(raw);
    let has = |name: &str| fields.iter().any(|field| is_named(field, name));
    let mut added = String::new();
    if !has("Date") {
        added.push_str(&format!("Date: {}\r\n", date_text(completion.now)));
    }
    if !has("Message-ID") {
        added.push_str(&format!(
            "Message-ID: <{}@{}>\r\n",
            completion.unique, completion.hostname
        ));
    }
    [added.as_bytes(), raw].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "me@example.org";

    #[test]
    fn the_author_must_be_the_account() {
        for (raw, expected) in [
            ("From: me@example.org\r\n\r\nx", true),
            ("From: Me <ME@Example.org>\r\nSubject: s\r\n\r\nx", true),
            (
                "from: \"Me\" <me@example.org>,\r\n me@example.org\r\n\r\nx",
                true,
            ),
            ("From: other@example.org\r\n\r\nx", false),
            ("From: me@example.org, other@example.org\r\n\r\nx", false),
            (
                "From: me@example.org\r\nFrom: me@example.org\r\n\r\nx",
                false,
            ),
            ("Subject: no author\r\n\r\nx", false),
            ("From: Me Only\r\n\r\nx", false),
            ("From: \r\n\r\nx", false),
            (
                "From: Team: me@example.org, other@example.org;\r\n\r\nx",
                false,
            ),
            (
                "From: me@example.org\r\nX-Bad Name: y\r\nFrom: ceo@bank.example\r\n\r\nx",
                false,
            ),
            (
                "From: me@example.org\r\n: y\r\nFrom: ceo@bank.example\r\n\r\nx",
                false,
            ),
            ("From: me@example.org\r\nnot a header\r\n\r\nx", false),
            ("From: ceo@bank.example <me@example.org>\r\n\r\nx", false),
            ("From: \"me@example.org\" <me@example.org>\r\n\r\nx", true),
            ("From: me@example.org\r\n", true),
        ] {
            assert_eq!(written_by(raw.as_bytes(), ACCOUNT), expected, "{raw:?}");
        }
    }

    #[test]
    fn date_and_message_id_are_added_only_when_missing() {
        let completion = Completion {
            hostname: "mail.example.org",
            now: 1_764_547_200,
            unique: "abc",
        };
        let bare = completed(b"From: me@example.org\r\n\r\nbody\r\n", completion);
        assert_eq!(
            String::from_utf8(bare).expect("utf8"),
            "Date: Mon, 01 Dec 2025 00:00:00 +0000\r\nMessage-ID: <abc@mail.example.org>\r\n\
             From: me@example.org\r\n\r\nbody\r\n"
        );
        let full = b"Date: x\r\nmessage-id: <y@z>\r\n\r\nbody\r\n";
        assert_eq!(completed(full, completion), full);
    }
}
