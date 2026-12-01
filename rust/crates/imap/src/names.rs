//! Mailbox names on the wire, and the `LIST` wildcards (RFC 3501 section 6.3.8).

use imap_types::mailbox::{ListMailbox, Mailbox, MailboxOther};

pub(crate) const DELIMITER: char = '/';
const LONGEST_PATTERN: usize = 512;

/// The name a client gave. Names are ASCII (clients encode other characters in modified
/// UTF-7, which is kept as it is).
pub(crate) fn name_of(mailbox: &Mailbox<'_>) -> Option<String> {
    match mailbox {
        Mailbox::Inbox => Some("INBOX".to_owned()),
        Mailbox::Other(other) => {
            let bytes: &[u8] = other.as_ref();
            let mut name = bytes
                .is_ascii()
                .then(|| String::from_utf8_lossy(bytes).into_owned())?;
            let first = name.find(DELIMITER).unwrap_or(name.len());
            if name
                .get(..first)
                .is_some_and(|level| level.eq_ignore_ascii_case("INBOX"))
            {
                name.replace_range(..first, "INBOX");
            }
            Some(name)
        }
    }
}

/// The wire form of a stored name.
pub(crate) fn mailbox(name: &str) -> Option<Mailbox<'static>> {
    if name.eq_ignore_ascii_case("INBOX") {
        Some(Mailbox::Inbox)
    } else {
        MailboxOther::try_from(name.to_owned())
            .ok()
            .map(Mailbox::Other)
    }
}

/// The text of a `LIST` or `LSUB` pattern, with the reference name in front.
pub(crate) fn pattern(reference: &Mailbox<'_>, wildcard: &ListMailbox<'_>) -> Option<String> {
    let reference = match reference {
        Mailbox::Inbox => "INBOX".to_owned(),
        Mailbox::Other(_) => name_of(reference)?,
    };
    let wildcard: &[u8] = match wildcard {
        ListMailbox::Token(token) => token.as_ref(),
        ListMailbox::String(string) => string.as_ref(),
    };
    let wildcard = std::str::from_utf8(wildcard).ok()?;
    let joined = format!("{reference}{wildcard}");
    (joined.len() <= LONGEST_PATTERN).then_some(joined)
}

/// Whether `name` matches: `*` stands for anything, `%` for anything without the delimiter.
/// `INBOX` is matched without regard to case.
pub(crate) fn matches(pattern: &str, name: &str) -> bool {
    let fold = |text: &str| {
        let mut characters: Vec<char> = text.chars().collect();
        let first = text.split(DELIMITER).next().unwrap_or_default();
        if first.eq_ignore_ascii_case("INBOX") {
            characters
                .iter_mut()
                .take(first.chars().count())
                .for_each(|c| *c = c.to_ascii_uppercase());
        }
        characters
    };
    let name = fold(name);
    // reached[i]: the pattern so far can match exactly the first i characters of the name.
    let mut reached = vec![false; name.len() + 1];
    if let Some(start) = reached.first_mut() {
        *start = true;
    }
    for wanted in fold(pattern) {
        let mut next = vec![false; name.len() + 1];
        let mut open = false;
        for (at, slot) in next.iter_mut().enumerate() {
            let here = reached.get(at).copied().unwrap_or(false);
            let previous = at.checked_sub(1).and_then(|at| name.get(at));
            match wanted {
                '*' | '%' => {
                    if wanted == '%' && previous == Some(&DELIMITER) {
                        open = false;
                    }
                    open |= here;
                    *slot = open;
                }
                _ => {
                    *slot = previous == Some(&wanted)
                        && at
                            .checked_sub(1)
                            .and_then(|at| reached.get(at))
                            .copied()
                            .unwrap_or(false);
                }
            }
        }
        reached = next;
    }
    reached.last().copied().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wildcards() {
        for (pattern, name, expected) in [
            ("*", "a/b/c", true),
            ("%", "a", true),
            ("%", "a/b", false),
            ("a/%", "a/b", true),
            ("a/%", "a/b/c", false),
            ("a/*", "a/b/c", true),
            ("a*", "abc/d", true),
            ("a%", "abc/d", false),
            ("%/%", "a/b", true),
            ("%c", "abc", true),
            ("%c", "a/c", false),
            ("*c", "a/c", true),
            ("inbox", "INBOX", true),
            ("InBox/%", "INBOX/x", true),
            ("sent", "Sent", false),
            ("Sent", "Sent", true),
            ("", "a", false),
            ("a", "", false),
        ] {
            assert_eq!(matches(pattern, name), expected, "{pattern} {name}");
        }
    }

    #[test]
    fn many_wildcards_stay_fast() {
        let pattern = "*a".repeat(200);
        let name = "a".repeat(199);
        assert!(!matches(&pattern, &name));
    }
}
