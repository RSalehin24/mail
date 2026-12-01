//! Cutting the byte stream into command lines and message data.
//!
//! Only CR LF ends a line and only CR LF `.` CR LF ends a message. A bare CR or LF is never
//! treated as either: servers that disagree about line ends can be made to see two messages
//! where the other saw one (SMTP smuggling).

const CRLF: &[u8] = b"\r\n";

/// The next command line in the buffer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// A whole line without its CR LF; it has been removed from the buffer.
    Complete(Vec<u8>),
    /// The line has not ended yet.
    Incomplete,
    /// More than the allowed bytes before the end of the line.
    TooLong,
    /// A CR or LF that is not part of CR LF.
    BareNewline,
}

pub(crate) fn take_line(buffer: &mut Vec<u8>, longest: usize) -> Line {
    let end = buffer
        .iter()
        .position(|&byte| byte == b'\r' || byte == b'\n');
    let length = end.unwrap_or(buffer.len());
    if length > longest {
        return Line::TooLong;
    }
    match end.map(|at| (buffer.get(at), buffer.get(at + 1))) {
        None | Some((Some(b'\r'), None)) => Line::Incomplete,
        Some((Some(b'\r'), Some(b'\n'))) => {
            let mut line: Vec<u8> = buffer.drain(..length + CRLF.len()).collect();
            line.truncate(length);
            Line::Complete(line)
        }
        Some(_) => Line::BareNewline,
    }
}

/// Why a message cannot be accepted. The first problem found is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataProblem {
    BareNewline,
    LineTooLong,
    TooLarge,
}

/// Limits for one message.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DataLimits {
    pub(crate) line: usize,
    pub(crate) message: usize,
}

/// Reads the data that follows `354`, removing the transparency dots.
#[derive(Debug)]
pub(crate) struct DataDecoder {
    limits: DataLimits,
    at_line_start: bool,
    size: usize,
    problem: Option<DataProblem>,
}

impl DataDecoder {
    pub(crate) fn new(limits: DataLimits) -> Self {
        Self {
            limits,
            at_line_start: true,
            size: 0,
            problem: None,
        }
    }

    pub(crate) fn problem(&self) -> Option<DataProblem> {
        self.problem
    }

    /// Moves message bytes from `input` to `output` (nothing once there is a problem). Returns
    /// true when the end of the message has been consumed.
    pub(crate) fn decode(&mut self, input: &mut Vec<u8>, output: &mut Vec<u8>) -> bool {
        let mut start = 0;
        let mut ended = false;
        while let Some(rest) = input.get(start..) {
            let Some(length) = rest.windows(CRLF.len()).position(|pair| pair == CRLF) else {
                break;
            };
            let line = rest.get(..length).unwrap_or_default();
            start += length + CRLF.len();
            if self.at_line_start && line == b"." {
                ended = true;
                break;
            }
            self.take(line, output);
            self.count(CRLF.len());
            output_line_end(self.problem, output);
            self.at_line_start = true;
        }
        input.drain(..start);
        if !ended {
            self.take_overlong(input, output);
        }
        ended
    }

    /// A line that is already too long is passed on in pieces so the buffer stays small. The
    /// last byte stays: it may be the CR of the line end.
    fn take_overlong(&mut self, input: &mut Vec<u8>, output: &mut Vec<u8>) {
        // One more byte on the wire for the CR, and one for a transparency dot.
        let stuffed = self.at_line_start && input.first() == Some(&b'.');
        if input.len() <= self.limits.line + 1 + usize::from(stuffed) {
            return;
        }
        let piece: Vec<u8> = input.drain(..input.len() - 1).collect();
        self.note(DataProblem::LineTooLong);
        self.take(&piece, output);
        self.at_line_start = false;
    }

    fn take(&mut self, line: &[u8], output: &mut Vec<u8>) {
        let content = match line {
            [b'.', rest @ ..] if self.at_line_start => rest,
            _ => line,
        };
        if content.contains(&b'\r') || content.contains(&b'\n') {
            self.note(DataProblem::BareNewline);
        }
        if content.len() > self.limits.line {
            self.note(DataProblem::LineTooLong);
        }
        self.count(content.len());
        if self.problem.is_none() {
            output.extend_from_slice(content);
        }
    }

    fn count(&mut self, bytes: usize) {
        self.size = self.size.saturating_add(bytes);
        if self.size > self.limits.message {
            self.note(DataProblem::TooLarge);
        }
    }

    fn note(&mut self, problem: DataProblem) {
        self.problem.get_or_insert(problem);
    }
}

fn output_line_end(problem: Option<DataProblem>, output: &mut Vec<u8>) {
    if problem.is_none() {
        output.extend_from_slice(CRLF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: DataLimits = DataLimits {
        line: 10,
        message: 40,
    };

    /// Feeds `chunks` one by one; returns the decoded bytes, whether it ended, and what is left.
    fn decode(chunks: &[&[u8]]) -> (Vec<u8>, bool, Option<DataProblem>, Vec<u8>) {
        let mut decoder = DataDecoder::new(LIMITS);
        let (mut input, mut output, mut ended) = (Vec::new(), Vec::new(), false);
        for chunk in chunks {
            input.extend_from_slice(chunk);
            if !ended {
                ended = decoder.decode(&mut input, &mut output);
            }
        }
        (output, ended, decoder.problem(), input)
    }

    #[test]
    fn a_command_line_needs_cr_lf() {
        let mut buffer = b"NOOP\r\nRSET\r".to_vec();
        assert_eq!(take_line(&mut buffer, 10), Line::Complete(b"NOOP".to_vec()));
        assert_eq!(take_line(&mut buffer, 10), Line::Incomplete);
        buffer.push(b'\n');
        assert_eq!(take_line(&mut buffer, 10), Line::Complete(b"RSET".to_vec()));
        for bare in [&b"NOOP\nX"[..], b"NOOP\rX", b"\n"] {
            assert_eq!(take_line(&mut bare.to_vec(), 10), Line::BareNewline);
        }
        assert_eq!(take_line(&mut b"12345678901".to_vec(), 10), Line::TooLong);
        assert_eq!(
            take_line(&mut b"1234567890\r".to_vec(), 10),
            Line::Incomplete
        );
    }

    #[test]
    fn dots_are_unstuffed_and_the_rest_is_left_for_the_next_command() {
        let (output, ended, problem, left) = decode(&[b"a\r\n..b\r\n.c\r\n.\r\nQUIT\r\n"]);
        assert_eq!(output, b"a\r\n.b\r\nc\r\n");
        assert!(ended && problem.is_none());
        assert_eq!(left, b"QUIT\r\n");
    }

    #[test]
    fn an_empty_message_ends_at_once() {
        let (output, ended, problem, _) = decode(&[b".\r\n"]);
        assert!(output.is_empty() && ended && problem.is_none());
    }

    #[test]
    fn splitting_the_stream_anywhere_changes_nothing() {
        let stream = b"a\r\n..b\r\n\r\n.\r\n";
        let whole = decode(&[stream]);
        for at in 0..=stream.len() {
            let (first, second) = stream.split_at_checked(at).expect("split");
            assert_eq!(decode(&[first, second]), whole, "split at {at}");
        }
        let bytes: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(decode(&bytes), whole);
    }

    #[test]
    fn only_the_exact_terminator_ends_a_message() {
        for smuggled in [
            &b"a\n.\r\nX"[..],
            b"a\r\n.\nX",
            b"a\r.\r\nX",
            b"a\r\n.\r\r\nX",
            b"a\n.\nX",
        ] {
            let (_, ended, _, _) = decode(&[smuggled]);
            assert!(!ended, "{smuggled:?}");
            let (output, ended, problem, _) = decode(&[smuggled, b"\r\n.\r\n"]);
            assert!(ended, "{smuggled:?}");
            assert_eq!(problem, Some(DataProblem::BareNewline), "{smuggled:?}");
            assert!(!output.windows(2).any(|pair| pair == b"\nX"), "{output:?}");
        }
    }

    #[test]
    fn long_lines_and_large_messages_are_refused_but_still_read_to_the_end() {
        let (_, ended, problem, left) = decode(&[b"12345678901\r\n.\r\n"]);
        assert!(ended && left.is_empty());
        assert_eq!(problem, Some(DataProblem::LineTooLong));

        let (_, ended, problem, _) = decode(&[b"12345678\r\n".repeat(5).as_slice(), b".\r\n"]);
        assert!(ended);
        assert_eq!(problem, Some(DataProblem::TooLarge));

        let endless = vec![b'x'; 5_000];
        let (output, ended, problem, left) = decode(&[&endless]);
        assert!(!ended && output.is_empty() && left.len() <= LIMITS.line + 1);
        assert_eq!(problem, Some(DataProblem::LineTooLong));
    }

    #[test]
    fn a_dot_after_the_cut_of_an_overlong_line_does_not_end_the_message() {
        let long = vec![b'x'; 50];
        let (_, ended, _, _) = decode(&[&long, b".\r\n"]);
        assert!(!ended);
    }

    #[test]
    fn the_longest_stuffed_line_survives_a_split_before_its_line_feed() {
        let (output, ended, problem, _) = decode(&[b"..123456789\r", b"\n.\r\n"]);
        assert!(ended && problem.is_none(), "{problem:?}");
        assert_eq!(output, b".123456789\r\n");
    }

    #[test]
    fn a_stuffed_line_may_be_one_longer_on_the_wire() {
        let (output, ended, problem, _) = decode(&[b".123456789\r\n..123456789\r\n.\r\n"]);
        assert!(ended && problem.is_none(), "{problem:?}");
        assert_eq!(output, b"123456789\r\n.123456789\r\n");
    }
}
