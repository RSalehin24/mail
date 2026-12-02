//! Mailbox names on the wire, and the `LIST` wildcards (RFC 3501 section 6.3.8).

pub(crate) const DELIMITER: char = '/';
const LONGEST_PATTERN: usize = 512;

/// The name a client gave. Names are ASCII (clients encode other characters in modified
/// UTF-7, which is kept as it is); `INBOX` as the first level is spelt in capitals.
pub(crate) fn name_of(bytes: &[u8]) -> Option<String> {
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

/// The text of a `LIST` or `LSUB` pattern, with the reference name in front.
pub(crate) fn pattern(reference: &[u8], wildcard: &[u8]) -> Option<String> {
    let reference = if reference.eq_ignore_ascii_case(b"INBOX") {
        "INBOX".to_owned()
    } else {
        name_of(reference)?
    };
    let wildcard = std::str::from_utf8(wildcard).ok()?;
    let joined = format!("{reference}{wildcard}");
    (joined.len() <= LONGEST_PATTERN).then_some(joined)
}

/// Whether `name` matches: `*` stands for anything, `%` for anything without the delimiter.
/// `INBOX` as the first level is matched without regard to case, in the name and in the
/// pattern (`inbox*` lists `INBOX/x`).
pub(crate) fn matches(pattern: &str, name: &str) -> bool {
    let name = name_of(name.as_bytes()).unwrap_or_else(|| name.to_owned());
    let in_inbox = name.split(DELIMITER).next() == Some("INBOX");
    let name: Vec<char> = name.chars().collect();
    wildcards_match(pattern.chars(), &name)
        || (in_inbox && wildcards_match(inbox_spelt(pattern).chars(), &name))
}

/// The pattern with its first literal characters in capitals, as `INBOX` is stored.
fn inbox_spelt(pattern: &str) -> String {
    let literal = pattern.find(['*', '%', DELIMITER]).unwrap_or(pattern.len());
    let (head, rest) = pattern.split_at(literal);
    format!("{}{rest}", head.to_ascii_uppercase())
}

fn wildcards_match(pattern: impl Iterator<Item = char>, name: &[char]) -> bool {
    // reached[i]: the pattern so far can match exactly the first i characters of the name.
    let mut reached = vec![false; name.len() + 1];
    if let Some(start) = reached.first_mut() {
        *start = true;
    }
    for wanted in pattern {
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
            ("inbox*", "INBOX", true),
            ("inbox*", "INBOX/x", true),
            ("inb%", "INBOX", true),
            ("inb%", "inbound", true),
            ("inb%", "INBOUND", false),
            ("inbox/X", "INBOX/x", false),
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
