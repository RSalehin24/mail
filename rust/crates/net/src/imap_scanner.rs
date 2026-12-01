//! Where each IMAP command ends, found before the framing library sees it.
//!
//! Feeding the library one command at a time means its buffers hold nothing else, so they can
//! be thrown away after a large command. The same walk bounds a command: only `APPEND` may
//! carry a large literal, and the rest of any command is short.

/// All bytes of one command outside its literals.
const LONGEST_LINES: usize = 64 * 1024;
/// Literals up to this size are allowed in any command (names, passwords, search texts).
const ANY_LITERAL: u64 = 64 * 1024;

/// What the walk found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Scanned {
    /// The command goes on.
    More,
    /// A command ended; it was this many bytes long.
    Complete(u64),
    /// The command is too long to be received at all.
    Refused,
}

#[derive(Debug, Default)]
pub(crate) struct Scanner {
    /// The line being read, without the literals before it.
    line: Vec<u8>,
    /// Whether the command's first line, which names it, has been seen.
    named: bool,
    append: bool,
    literal_left: u64,
    lines: usize,
    size: u64,
    largest: u64,
}

impl Scanner {
    /// `largest` is the biggest literal the server accepts at all.
    pub(crate) fn new(largest: u64) -> Self {
        Self {
            largest,
            ..Self::default()
        }
    }

    /// Bytes of the unfinished command so far.
    pub(crate) fn pending(&self) -> u64 {
        self.size
    }

    /// Bytes still to come of the literal being received.
    pub(crate) fn expected(&self) -> u64 {
        self.literal_left
    }

    /// Walks `bytes` up to the end of one command. Returns how many belong to it.
    pub(crate) fn take(&mut self, bytes: &[u8]) -> (usize, Scanned) {
        let mut used = 0;
        while used < bytes.len() {
            if self.literal_left > 0 {
                let rest = (bytes.len() - used) as u64;
                let taken = rest.min(self.literal_left);
                self.literal_left -= taken;
                self.size = self.size.saturating_add(taken);
                used += usize::try_from(taken).unwrap_or(0);
                continue;
            }
            let Some(&byte) = bytes.get(used) else {
                break;
            };
            used += 1;
            self.size += 1;
            self.lines += 1;
            if self.lines > LONGEST_LINES {
                return (used, Scanned::Refused);
            }
            self.line.push(byte);
            if byte == b'\n' {
                match self.end_of_line() {
                    Scanned::More => {}
                    done => return (used, done),
                }
            }
        }
        (used, Scanned::More)
    }

    fn end_of_line(&mut self) -> Scanned {
        if !self.named {
            self.named = true;
            self.append = self
                .line
                .split(|&byte| byte == b' ')
                .nth(1)
                .is_some_and(|word| word.eq_ignore_ascii_case(b"APPEND"));
        }
        let literal = announced_literal(&self.line);
        self.line.clear();
        match literal {
            Some((length, _)) if length > ANY_LITERAL && !self.append => Scanned::Refused,
            // Too large to take: the library refuses it and the client sends nothing more.
            Some((length, false)) if length > self.largest => self.finish(),
            Some((length, _)) => {
                self.literal_left = length;
                Scanned::More
            }
            None => self.finish(),
        }
    }

    fn finish(&mut self) -> Scanned {
        let size = self.size;
        *self = Self::new(self.largest);
        Scanned::Complete(size)
    }
}

/// The `{n}` or `{n+}` a line ends with, and whether it is the non-waiting form.
fn announced_literal(line: &[u8]) -> Option<(u64, bool)> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let inside = line.strip_suffix(b"}")?;
    let open = inside.iter().rposition(|&byte| byte == b'{')?;
    let number = inside.get(open + 1..)?;
    let (digits, eager) = match number.strip_suffix(b"+") {
        Some(digits) => (digits, true),
        None => (number, false),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // A number too large to hold is certainly too large to accept.
    let length = std::str::from_utf8(digits)
        .ok()?
        .parse()
        .unwrap_or(u64::MAX);
    Some((length, eager))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARGEST: u64 = 1_000_000;

    /// Feeds `input` in pieces of `step` bytes and returns what was found.
    fn scan(input: &[u8], step: usize) -> Vec<Scanned> {
        let mut scanner = Scanner::new(LARGEST);
        let mut found = Vec::new();
        for piece in input.chunks(step) {
            let mut rest = piece;
            while !rest.is_empty() {
                let (used, scanned) = scanner.take(rest);
                rest = rest.get(used..).unwrap_or_default();
                if scanned != Scanned::More {
                    let refused = scanned == Scanned::Refused;
                    found.push(scanned);
                    if refused {
                        return found;
                    }
                }
            }
        }
        found
    }

    #[test]
    fn commands_are_cut_where_they_end_however_they_arrive() {
        let input = b"a NOOP\r\nb LOGIN {3}\r\nu\r\n {2+}\r\npw\r\nc IDLE\r\nDONE\r\n";
        let expected = vec![
            Scanned::Complete(8),
            Scanned::Complete(27),
            Scanned::Complete(8),
            Scanned::Complete(6),
        ];
        for step in [1, 2, 7, input.len()] {
            assert_eq!(scan(input, step), expected, "{step}");
        }
    }

    #[test]
    fn only_append_may_carry_a_large_literal() {
        assert_eq!(scan(b"a APPEND INBOX {100000+}\r\n", 5), vec![]);
        assert_eq!(scan(b"a append INBOX {100000}\r\n", 5), vec![]);
        for line in [
            &b"a SEARCH TEXT {100000+}\r\n"[..],
            b"a LOGIN {100000}\r\n",
            b"a APPENDX {100000}\r\n",
        ] {
            assert_eq!(scan(line, 64), vec![Scanned::Refused]);
        }
    }

    #[test]
    fn a_literal_nobody_will_send_ends_the_command() {
        let input = b"a APPEND INBOX {2000000}\r\nb NOOP\r\n";
        assert_eq!(
            scan(input, 100),
            vec![Scanned::Complete(26), Scanned::Complete(8)]
        );
        // The non-waiting form is sent whether wanted or not, so it is walked over.
        assert_eq!(scan(b"a APPEND INBOX {2000000+}\r\nxx", 100), vec![]);
        assert_eq!(
            scan(b"a APPEND INBOX {99999999999999999999}\r\n", 100),
            vec![Scanned::Complete(39)]
        );
    }

    #[test]
    fn endless_lines_are_refused() {
        let mut line = b"a FETCH 1 (".to_vec();
        line.extend(b"UID ".repeat(20_000));
        assert_eq!(scan(&line, 4096), vec![Scanned::Refused]);
        // Braces that are not a literal announcement change nothing.
        for text in [&b"a X {}\r\n"[..], b"a X {x}\r\n", b"a X {5\r\n"] {
            assert!(matches!(scan(text, 3).as_slice(), [Scanned::Complete(_)]));
        }
    }
}
