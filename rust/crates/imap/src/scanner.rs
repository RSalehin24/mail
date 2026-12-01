//! The framing: where each IMAP command ends, and which literals may be received at all.
//!
//! It holds at most one command and bounds it before the parser sees it. It decides where
//! literals are by the end of each line alone; [`crate::parse`] then has to read exactly those
//! bytes or refuse them, so nothing inside a literal is ever taken for a command.

use crate::command::Tag;

/// All bytes of one command outside its literals.
const LONGEST_LINES: usize = 64 * 1024;
/// Literals up to this size are allowed in any command (names, passwords, search texts)...
const ANY_LITERAL: u64 = 64 * 1024;
/// ...but only this much of them in one command.
const SMALL_LITERALS: u64 = 256 * 1024;
/// Before sign-in no literal may be larger than this.
const STRANGER_LITERAL: u64 = 8 * 1024;

/// What the connection is expecting, which decides what may carry a literal.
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
    /// The command goes on with a literal the client will only send once told to.
    Continue,
    /// A command ended; these are all its bytes.
    Complete(Vec<u8>),
    /// An `APPEND` too large to take, from a client still waiting to send it: the command is
    /// forgotten and the client is to be told under this tag.
    TooLarge(Tag),
    /// The command cannot be received: the connection has to end.
    Refused,
}

/// The walk through one command.
#[derive(Debug, Default)]
pub struct Scanner {
    /// The command so far.
    command: Vec<u8>,
    /// Where in `command` the line being read starts.
    line_start: usize,
    literal_left: u64,
    /// Bytes outside literals.
    lines: usize,
    small_literals: u64,
    large_literal: bool,
    largest: u64,
}

/// The tag of the command, if it is an `APPEND` with a usable one.
fn append_tag(command: &[u8]) -> Option<Tag> {
    let first_line = command.split(|&byte| byte == b'\n').next()?;
    let mut words = first_line.split(|&byte| byte == b' ');
    let tag = Tag::parse(words.next()?)?;
    words.next()?.eq_ignore_ascii_case(b"APPEND").then_some(tag)
}

impl Scanner {
    /// `largest` is the biggest literal an `APPEND` may carry.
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
        self.command.len() as u64
    }

    /// Bytes still to come of the literal being received.
    #[must_use]
    pub fn expected(&self) -> u64 {
        self.literal_left
    }

    /// Walks `bytes` up to the next thing to act on. Returns how many were used.
    pub fn take(&mut self, bytes: &[u8], expecting: Expecting) -> (usize, Scanned) {
        let mut used = 0;
        while let Some(rest) = bytes.get(used..).filter(|rest| !rest.is_empty()) {
            if self.literal_left > 0 {
                used += self.take_literal(rest);
                continue;
            }
            let end = rest.iter().position(|&byte| byte == b'\n');
            let line = end.map_or(rest.len(), |end| end + 1);
            self.lines = self.lines.saturating_add(line);
            if self.lines > LONGEST_LINES {
                return (used + line, Scanned::Refused);
            }
            self.command
                .extend_from_slice(rest.get(..line).unwrap_or_default());
            used += line;
            if end.is_some() {
                match self.end_of_line(expecting) {
                    Scanned::More => {}
                    found => return (used, found),
                }
            }
        }
        (used, Scanned::More)
    }

    fn take_literal(&mut self, bytes: &[u8]) -> usize {
        let length = usize::try_from(self.literal_left)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        self.command
            .extend_from_slice(bytes.get(..length).unwrap_or_default());
        self.literal_left -= length as u64;
        self.line_start = self.command.len();
        length
    }

    fn end_of_line(&mut self, expecting: Expecting) -> Scanned {
        let line = self.command.get(self.line_start..).unwrap_or_default();
        let Some((length, waits)) = announced_literal(line) else {
            return Scanned::Complete(self.finish());
        };
        match expecting {
            // Nothing but a command carries a literal.
            Expecting::Reply => return Scanned::Refused,
            Expecting::StrangersCommand if length > STRANGER_LITERAL => return Scanned::Refused,
            Expecting::StrangersCommand | Expecting::Command => {}
        }
        if length > self.largest {
            // Only a client still waiting can be turned away without reading the data.
            return match append_tag(&self.command) {
                Some(tag) if waits => {
                    self.finish();
                    Scanned::TooLarge(tag)
                }
                _ => Scanned::Refused,
            };
        }
        if length > ANY_LITERAL {
            if append_tag(&self.command).is_none() || self.large_literal {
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
        self.line_start = self.command.len();
        if waits {
            Scanned::Continue
        } else {
            Scanned::More
        }
    }

    /// Hands over the command and starts the next one with empty buffers.
    fn finish(&mut self) -> Vec<u8> {
        std::mem::replace(self, Self::new(self.largest)).command
    }
}

/// The `{n}` or `{n+}` a line ends with, and whether the client waits before sending (`{n}`).
/// A number too large for 32 bits announces nothing; the parser refuses such a line.
fn announced_literal(line: &[u8]) -> Option<(u64, bool)> {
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
    let length: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((u64::from(length), waits))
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

    fn complete(command: &[u8]) -> Scanned {
        Scanned::Complete(command.to_vec())
    }

    #[test]
    fn commands_are_cut_where_they_end_however_they_arrive() {
        let input = b"a NOOP\r\nb LOGIN {3}\r\nu\r\n {2+}\r\npw\r\nc IDLE\r\nDONE\r\n";
        let expected = vec![
            complete(b"a NOOP\r\n"),
            Scanned::Continue,
            complete(b"b LOGIN {3}\r\nu\r\n {2+}\r\npw\r\n"),
            complete(b"c IDLE\r\n"),
            complete(b"DONE\r\n"),
        ];
        for step in [1, 2, 7, input.len()] {
            assert_eq!(scan(input, step), expected, "{step}");
        }
    }

    #[test]
    fn an_empty_literal_is_asked_for_and_the_command_goes_on() {
        assert_eq!(
            scan(b"a LOGIN {0}\r\n x\r\n", 1),
            [Scanned::Continue, complete(b"a LOGIN {0}\r\n x\r\n")]
        );
    }

    #[test]
    fn what_looks_like_a_literal_inside_a_literal_announces_nothing() {
        let input = b"a LOGIN {5+}\r\n{99}\n x\r\n";
        assert_eq!(scan(input, 3), [complete(input)]);
    }

    #[test]
    fn only_append_may_carry_a_large_literal_and_only_one() {
        assert_eq!(scan(b"a APPEND INBOX {100000+}\r\n", 5), vec![]);
        assert_eq!(
            scan(b"a append INBOX {100000}\r\n", 5),
            vec![Scanned::Continue]
        );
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
    fn an_oversized_append_still_waiting_is_turned_away() {
        let tag = Tag::parse(b"a").expect("tag");
        assert_eq!(
            scan(b"a APPEND INBOX {2000000}\r\nb NOOP\r\n", 100),
            [Scanned::TooLarge(tag), complete(b"b NOOP\r\n")]
        );
    }

    /// In each of these bytes would be awaited that nobody should send.
    #[test]
    fn what_must_not_be_waited_for_is_refused() {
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
            vec![Scanned::Continue]
        );
    }

    #[test]
    fn a_length_too_large_for_the_parser_announces_nothing() {
        for line in [
            &b"a APPEND INBOX {4294967296+}\r\n"[..],
            b"a APPEND INBOX {99999999999999999999}\r\n",
            b"a X {}\r\n",
            b"a X {x}\r\n",
            b"a X {5\r\n",
            b"a X {5++}\r\n",
            b"a X {5}\r\r\n",
        ] {
            assert_eq!(scan(line, 3), [complete(line)], "{line:?}");
        }
    }

    #[test]
    fn endless_lines_are_refused() {
        let mut line = b"a FETCH 1 (".to_vec();
        line.extend(b"UID ".repeat(20_000));
        assert_eq!(scan(&line, 4096), vec![Scanned::Refused]);
    }
}
