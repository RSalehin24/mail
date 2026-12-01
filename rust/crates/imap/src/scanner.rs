//! Where each IMAP command ends, found before the framing library sees it.
//!
//! Feeding the library one command at a time means its buffers hold nothing else, so they can
//! be thrown away after a large command. The same walk bounds a command. It must cut exactly
//! where the library does; wherever the two could differ, the command is refused. The
//! `imap_framing` fuzz target compares them.

use imap_types::core::Tag;

/// All bytes of one command outside its literals.
const LONGEST_LINES: usize = 64 * 1024;
/// Literals up to this size are allowed in any command (names, passwords, search texts)...
const ANY_LITERAL: u64 = 64 * 1024;
/// ...but only this much of them in one command.
const SMALL_LITERALS: u64 = 256 * 1024;
/// Before sign-in no literal may be larger than this.
const STRANGER_LITERAL: u64 = 8 * 1024;

/// What the connection is expecting, which decides what the library does with a literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expecting {
    /// A command from a client that has not signed in.
    StrangersCommand,
    /// A command from a signed-in client.
    Command,
    /// A line that is not a command: authentication data, or `DONE` during `IDLE`.
    Reply,
}

/// What the walk found.
#[derive(Debug, PartialEq, Eq)]
pub enum Scanned {
    /// The command goes on.
    More,
    /// A command ended; it was this many bytes long.
    Complete(u64),
    /// The command cannot be received: the connection has to end.
    Refused,
}

/// The walk through one command.
#[derive(Debug, Default)]
pub struct Scanner {
    /// The line being read, without the literals before it.
    line: Vec<u8>,
    /// Set once the command's first line, which names it, has been seen.
    first: Option<FirstLine>,
    literal_left: u64,
    lines: usize,
    size: u64,
    small_literals: u64,
    large_literal: bool,
    largest: u64,
}

/// What the first line of a command says about it.
#[derive(Debug, Clone, Copy)]
struct FirstLine {
    tagged: bool,
    append: bool,
}

impl FirstLine {
    fn read(line: &[u8]) -> Self {
        let mut words = line.split(|&byte| byte == b' ');
        let tag = words.next().unwrap_or_default();
        Self {
            tagged: std::str::from_utf8(tag).is_ok_and(|tag| Tag::try_from(tag).is_ok()),
            append: words
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case(b"APPEND")),
        }
    }
}

impl Scanner {
    /// `largest` is the biggest literal the library accepts.
    #[must_use]
    pub fn new(largest: u64) -> Self {
        Self {
            largest,
            ..Self::default()
        }
    }

    /// Bytes of the unfinished command so far.
    #[must_use]
    pub fn pending(&self) -> u64 {
        self.size
    }

    /// Bytes still to come of the literal being received.
    #[must_use]
    pub fn expected(&self) -> u64 {
        self.literal_left
    }

    /// Walks `bytes` up to the end of one command. Returns how many belong to it.
    pub fn take(&mut self, bytes: &[u8], expecting: Expecting) -> (usize, Scanned) {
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
                match self.end_of_line(expecting) {
                    Scanned::More => {}
                    done => return (used, done),
                }
            }
        }
        (used, Scanned::More)
    }

    fn end_of_line(&mut self, expecting: Expecting) -> Scanned {
        let first = *self
            .first
            .get_or_insert_with(|| FirstLine::read(&self.line));
        let literal = announced_literal(&self.line);
        self.line.clear();
        let Some((length, waits)) = literal else {
            return self.finish();
        };
        let length = u64::from(length);
        match expecting {
            // The library would wait for the bytes of a literal nobody should send here.
            Expecting::Reply => return Scanned::Refused,
            Expecting::StrangersCommand if length > STRANGER_LITERAL => return Scanned::Refused,
            Expecting::StrangersCommand | Expecting::Command => {}
        }
        if length > self.largest {
            // The library answers and forgets the command, but only if it can name it and the
            // client is still waiting to send.
            return if waits && first.tagged && first.append {
                self.finish()
            } else {
                Scanned::Refused
            };
        }
        if length > ANY_LITERAL {
            if !first.append || self.large_literal {
                return Scanned::Refused;
            }
            self.large_literal = true;
        } else {
            self.small_literals += length;
            if self.small_literals > SMALL_LITERALS {
                return Scanned::Refused;
            }
        }
        self.literal_left = length;
        Scanned::More
    }

    fn finish(&mut self) -> Scanned {
        let size = self.size;
        *self = Self::new(self.largest);
        Scanned::Complete(size)
    }
}

/// The `{n}` or `{n+}` a line ends with, and whether the client waits before sending (`{n}`).
/// Read as the library reads it: a number too large for 32 bits announces nothing.
fn announced_literal(line: &[u8]) -> Option<(u32, bool)> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let inside = line.strip_suffix(b"}")?;
    let open = inside.iter().rposition(|&byte| byte == b'{')?;
    let number = inside.get(open + 1..)?;
    let (digits, waits) = match number.strip_suffix(b"+") {
        Some(digits) => (digits, false),
        None => (number, true),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let length = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((length, waits))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARGEST: u64 = 1_000_000;

    /// Feeds `input` in pieces of `step` bytes and returns what was found.
    fn scan_as(input: &[u8], step: usize, expecting: Expecting) -> Vec<Scanned> {
        let mut scanner = Scanner::new(LARGEST);
        let mut found = Vec::new();
        for piece in input.chunks(step) {
            let mut rest = piece;
            while !rest.is_empty() {
                let (used, scanned) = scanner.take(rest, expecting);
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

    fn scan(input: &[u8], step: usize) -> Vec<Scanned> {
        scan_as(input, step, Expecting::Command)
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
    fn only_append_may_carry_a_large_literal_and_only_one() {
        assert_eq!(scan(b"a APPEND INBOX {100000+}\r\n", 5), vec![]);
        assert_eq!(scan(b"a append INBOX {100000}\r\n", 5), vec![]);
        for line in [
            &b"a SEARCH TEXT {100000+}\r\n"[..],
            b"a LOGIN {100000}\r\n",
            b"a APPENDX {100000}\r\n",
        ] {
            assert_eq!(scan(line, 64), vec![Scanned::Refused]);
        }
        let mut twice = b"a APPEND {70000+}\r\n".to_vec();
        twice.extend(vec![b'x'; 70_000]);
        twice.extend(b" {70000+}\r\n");
        assert_eq!(scan(&twice, 4096), vec![Scanned::Refused]);
        let mut many = b"a SEARCH".to_vec();
        for _ in 0..5 {
            many.extend(b" TEXT {60000+}\r\n");
            many.extend(vec![b'x'; 60_000]);
        }
        assert_eq!(scan(&many, 4096), vec![Scanned::Refused]);
    }

    #[test]
    fn an_oversized_append_the_library_turns_away_ends_the_command() {
        let input = b"a APPEND INBOX {2000000}\r\nb NOOP\r\n";
        assert_eq!(
            scan(input, 100),
            vec![Scanned::Complete(26), Scanned::Complete(8)]
        );
    }

    /// In each of these the library would go on waiting for the announced bytes.
    #[test]
    fn what_the_library_would_wait_for_is_refused() {
        for line in [
            &b"+ APPEND x {30000000}\r\n"[..],
            b"a NOOP {30000000}\r\n",
            b"a APPEND INBOX {2000000+}\r\n",
        ] {
            assert_eq!(scan(line, 100), vec![Scanned::Refused], "{line:?}");
        }
        for expecting in [Expecting::Reply, Expecting::StrangersCommand] {
            assert_eq!(
                scan_as(b"x APPEND {30000000}\r\n", 100, expecting),
                vec![Scanned::Refused]
            );
        }
        assert_eq!(
            scan_as(b"AAA= {3}\r\n", 100, Expecting::Reply),
            vec![Scanned::Refused]
        );
        assert_eq!(
            scan_as(b"a LOGIN {9000}\r\n", 100, Expecting::StrangersCommand),
            vec![Scanned::Refused]
        );
        assert_eq!(
            scan_as(b"a LOGIN {900}\r\n", 100, Expecting::StrangersCommand),
            vec![]
        );
    }

    #[test]
    fn a_length_too_large_for_the_library_announces_nothing() {
        for line in [
            &b"a APPEND INBOX {4294967296+}\r\n"[..],
            b"a APPEND INBOX {99999999999999999999}\r\n",
            b"a X {}\r\n",
            b"a X {x}\r\n",
            b"a X {5\r\n",
            b"a X {5++}\r\n",
            b"a X {5}\r\r\n",
        ] {
            assert!(
                matches!(scan(line, 3).as_slice(), [Scanned::Complete(_)]),
                "{line:?}"
            );
        }
    }

    #[test]
    fn endless_lines_are_refused() {
        let mut line = b"a FETCH 1 (".to_vec();
        line.extend(b"UID ".repeat(20_000));
        assert_eq!(scan(&line, 4096), vec![Scanned::Refused]);
    }
}
