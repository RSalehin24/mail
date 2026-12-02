//! What the server sends (RFC 3501 section 7), written straight into its wire form.
//!
//! Anything that came from a client or a stored message goes through [`string`] or
//! [`astring`], which choose a form that cannot be read as another line of the protocol.
//! Everything else here is fixed text, numbers and atoms.

use crate::chars;
use crate::command::Tag;

/// One complete response, ending in CR LF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response(Vec<u8>);

impl Response {
    /// The bytes to send.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn line(mut bytes: Vec<u8>) -> Self {
        bytes.extend_from_slice(b"\r\n");
        Self(bytes)
    }

    /// `* ` followed by `rest`.
    fn untagged(rest: impl AsRef<[u8]>) -> Self {
        let mut bytes = b"* ".to_vec();
        bytes.extend_from_slice(rest.as_ref());
        Self::line(bytes)
    }
}

/// The outcome a status response reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    /// `OK`
    Ok,
    /// `NO`
    No,
    /// `BAD`
    Bad,
}

impl Condition {
    fn word(self) -> &'static str {
        match self {
            Condition::Ok => "OK",
            Condition::No => "NO",
            Condition::Bad => "BAD",
        }
    }
}

/// `condition [code] text`. `code` and `text` are ours, never a client's bytes.
fn status_text(condition: Condition, code: Option<&str>, text: &'static str) -> String {
    let word = condition.word();
    match code {
        Some(code) => format!("{word} [{code}] {text}"),
        None => format!("{word} {text}"),
    }
}

/// The reply that ends a command.
#[must_use]
pub fn tagged(tag: &Tag, condition: Condition, code: Option<&str>, text: &'static str) -> Response {
    let line = format!("{} {}", tag.as_str(), status_text(condition, code, text));
    Response::line(line.into_bytes())
}

/// A status that answers no particular command.
#[must_use]
pub fn note(condition: Condition, code: Option<&str>, text: &'static str) -> Response {
    Response::untagged(status_text(condition, code, text))
}

/// The server is closing the connection.
#[must_use]
pub fn bye(text: &'static str) -> Response {
    Response::untagged(format!("BYE {text}"))
}

/// `+ text`: go on sending.
#[must_use]
pub fn continuation(text: &'static str) -> Response {
    Response::line(format!("+ {text}").into_bytes())
}

/// A quoted string, or a literal if quoting cannot hold the bytes. IMAP strings cannot hold
/// NUL, so each is replaced by `?`, which keeps every size and offset true.
pub(crate) fn string(bytes: &[u8]) -> Vec<u8> {
    let clean = bytes
        .iter()
        .map(|&byte| if byte == 0 { b'?' } else { byte });
    if bytes.iter().all(|&byte| byte == 0 || chars::is_text(byte)) {
        let mut quoted = vec![b'"'];
        for byte in clean {
            if matches!(byte, b'"' | b'\\') {
                quoted.push(b'\\');
            }
            quoted.push(byte);
        }
        quoted.push(b'"');
        quoted
    } else {
        let mut literal = format!("{{{}}}\r\n", bytes.len()).into_bytes();
        literal.extend(clean);
        literal
    }
}

pub(crate) fn nstring(bytes: Option<&[u8]>) -> Vec<u8> {
    bytes.map_or_else(|| b"NIL".to_vec(), string)
}

/// An atom where possible, otherwise a string.
pub(crate) fn astring(bytes: &[u8]) -> Vec<u8> {
    if !bytes.is_empty() && bytes.iter().all(|&byte| chars::is_astring(byte)) {
        bytes.to_vec()
    } else {
        string(bytes)
    }
}

/// A mailbox name; `INBOX` in any case is written in capitals.
/// A mailbox name, with `INBOX` as the first level always in capitals.
pub(crate) fn mailbox(name: &[u8]) -> Vec<u8> {
    match crate::names::name_of(name) {
        Some(canonical) => astring(canonical.as_bytes()),
        None => astring(name),
    }
}

/// `(a b c)`
pub(crate) fn parenthesised<T: AsRef<[u8]>>(items: &[T]) -> Vec<u8> {
    let mut list = vec![b'('];
    for (at, item) in items.iter().enumerate() {
        if at > 0 {
            list.push(b' ');
        }
        list.extend_from_slice(item.as_ref());
    }
    list.push(b')');
    list
}

/// `words` separated by spaces, all after `name`.
fn words<T: ToString>(name: &str, words: impl IntoIterator<Item = T>) -> Response {
    let mut line = name.to_owned();
    for word in words {
        line.push(' ');
        line.push_str(&word.to_string());
    }
    Response::untagged(line)
}

pub(crate) fn capability(names: &str) -> Response {
    Response::untagged(format!("CAPABILITY {names}"))
}

pub(crate) fn greeting(capabilities: &str) -> Response {
    let code = format!("CAPABILITY {capabilities}");
    note(Condition::Ok, Some(&code), "ready")
}

/// One line of a `LIST` or `LSUB` answer.
pub(crate) fn listing(command: &str, attributes: &[String], name: &[u8]) -> Response {
    let mut line = format!("{command} ").into_bytes();
    line.extend(parenthesised(attributes));
    line.extend(format!(" \"{}\" ", crate::names::DELIMITER).into_bytes());
    line.extend(mailbox(name));
    Response::untagged(line)
}

/// `STATUS name (ITEM n ...)`
pub(crate) fn mailbox_status(name: &[u8], items: &[(&str, u32)]) -> Response {
    let mut line = b"STATUS ".to_vec();
    line.extend(mailbox(name));
    line.push(b' ');
    let pairs: Vec<String> = items
        .iter()
        .map(|(item, value)| format!("{item} {value}"))
        .collect();
    line.extend(parenthesised(&pairs));
    Response::untagged(line)
}

pub(crate) fn search(numbers: &[u32]) -> Response {
    words("SEARCH", numbers)
}

pub(crate) fn flags(names: &[String]) -> Response {
    let mut line = b"FLAGS ".to_vec();
    line.extend(parenthesised(names));
    Response::untagged(line)
}

pub(crate) fn exists(count: u32) -> Response {
    Response::untagged(format!("{count} EXISTS"))
}

pub(crate) fn recent(count: u32) -> Response {
    Response::untagged(format!("{count} RECENT"))
}

pub(crate) fn expunge(sequence: u32) -> Response {
    Response::untagged(format!("{sequence} EXPUNGE"))
}

/// `n FETCH (item item ...)`; the items are already written.
pub(crate) fn fetch(sequence: u32, items: &[Vec<u8>]) -> Response {
    let mut line = format!("{sequence} FETCH ").into_bytes();
    line.extend(parenthesised(items));
    Response::untagged(line)
}

/// `ENABLED` with nothing in it.
pub(crate) fn enabled() -> Response {
    Response::untagged("ENABLED")
}

pub(crate) fn identification(name: &str) -> Response {
    let mut line = b"ID ".to_vec();
    line.extend(parenthesised(&[string(b"name"), string(name.as_bytes())]));
    Response::untagged(line)
}

/// One personal namespace with no prefix, and no others.
pub(crate) fn namespace() -> Response {
    let delimiter = crate::names::DELIMITER;
    Response::untagged(format!("NAMESPACE ((\"\" \"{delimiter}\")) NIL NIL"))
}
