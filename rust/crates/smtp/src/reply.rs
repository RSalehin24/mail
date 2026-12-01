/// One server reply, possibly of several lines. The text can never contain a line break, so
/// nothing a caller puts in it can forge a second reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    /// A single-line reply; `text` starts with the enhanced status code where one applies.
    #[must_use]
    pub fn new(code: u16, text: &str) -> Self {
        Self {
            code,
            lines: vec![printable(text)],
        }
    }

    pub(crate) fn multiline(code: u16, lines: &[String]) -> Self {
        Self {
            code,
            lines: lines.iter().map(|line| printable(line)).collect(),
        }
    }

    /// The three-digit reply code.
    #[must_use]
    pub fn code(&self) -> u16 {
        self.code
    }

    /// The bytes to send.
    #[must_use]
    pub fn to_wire(&self) -> Vec<u8> {
        let last = self.lines.len().saturating_sub(1);
        let mut wire = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let separator = if index == last { ' ' } else { '-' };
            wire.extend_from_slice(format!("{}{separator}{line}\r\n", self.code).as_bytes());
        }
        wire
    }
}

fn printable(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_joined_with_the_continuation_mark() {
        let reply = Reply::multiline(250, &["host".to_owned(), "SIZE 1".to_owned()]);
        assert_eq!(reply.to_wire(), b"250-host\r\n250 SIZE 1\r\n");
        assert_eq!(Reply::new(221, "bye").to_wire(), b"221 bye\r\n");
    }

    #[test]
    fn caller_text_cannot_start_a_second_reply() {
        let reply = Reply::new(550, "no\r\n250 yes\0");
        assert_eq!(reply.to_wire(), b"550 no250 yes\r\n");
    }
}
