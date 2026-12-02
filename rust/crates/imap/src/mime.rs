//! What IMAP says about a message's structure: ENVELOPE, BODYSTRUCTURE and the numbered
//! sections of `BODY[...]` (RFC 3501 sections 6.4.5 and 7.4.2).
//!
//! Header values are passed on as written (still encoded); clients decode them.

use mail_parser::{
    ContentType, HeaderForm, HeaderName, Headers, Message, MessageParser, MessagePart,
};

use crate::command::{Bytes, Piece, Section};
use crate::response::{nstring, parenthesised, string};

/// Limits of 03-PROTOCOLS section 8.
const DEEPEST: usize = 20;
const MOST_PARTS: usize = 500;
/// Addresses of one header that `ENVELOPE` lists; more are left out.
const MOST_ADDRESSES: usize = 1000;
/// Bytes of one address header that are parsed for `ENVELOPE`, enough for `MOST_ADDRESSES`.
const LONGEST_ADDRESS_HEADER: usize = 256 * 1024;

/// Headers this crate reads only as written. Parsed into lists they would cost many times
/// their size: one header of millions of addresses took 1.5 GB (break-test, D-169).
const KEPT_RAW: [HeaderName<'static>; 27] = [
    HeaderName::From,
    HeaderName::To,
    HeaderName::Cc,
    HeaderName::Bcc,
    HeaderName::ReplyTo,
    HeaderName::Sender,
    HeaderName::ResentTo,
    HeaderName::ResentFrom,
    HeaderName::ResentBcc,
    HeaderName::ResentCc,
    HeaderName::ResentSender,
    HeaderName::ListArchive,
    HeaderName::ListHelp,
    HeaderName::ListId,
    HeaderName::ListOwner,
    HeaderName::ListPost,
    HeaderName::ListSubscribe,
    HeaderName::ListUnsubscribe,
    HeaderName::MessageId,
    HeaderName::References,
    HeaderName::InReplyTo,
    HeaderName::ReturnPath,
    HeaderName::ContentId,
    HeaderName::ResentMessageId,
    HeaderName::Keywords,
    HeaderName::ContentLanguage,
    HeaderName::Received,
];

/// Parses a stored message. `None` for bytes without a header or blank line.
pub(crate) fn parse(raw: &[u8]) -> Option<Message<'_>> {
    KEPT_RAW
        .iter()
        .fold(MessageParser::new(), |parser, name| {
            parser.header(name.clone(), HeaderForm::Raw)
        })
        .max_depth(DEEPEST)
        .max_parts(MOST_PARTS)
        .parse(raw)
}

/// The value of the first header called `name`, unfolded and trimmed, as written.
pub(crate) fn raw_header(headers: Headers<'_>, name: &str) -> Option<Vec<u8>> {
    let header = headers
        .iter()
        .find(|header| header.raw_name().eq_ignore_ascii_case(name))?;
    let unfolded: Vec<u8> = header
        .raw_value()
        .iter()
        .copied()
        .filter(|&byte| byte != b'\r' && byte != b'\n')
        .collect();
    Some(unfolded.trim_ascii().to_vec())
}

/// The addresses of a header as `ENVELOPE` writes them, with display names left encoded as
/// written.
fn addresses(headers: Headers<'_>, name: &str) -> Vec<Bytes> {
    let Some(mut value) = raw_header(headers, name) else {
        return Vec::new();
    };
    value.truncate(LONGEST_ADDRESS_HEADER);
    // The parser would decode encoded words; hide them from it and put them back.
    let hidden = String::from_utf8_lossy(&value).replace("=?", "=\u{1}");
    let synthetic = format!("To: {hidden}\r\n\r\n");
    let Some(parsed) = MessageParser::new().parse(synthetic.as_bytes()) else {
        return Vec::new();
    };
    let Some(list) = parsed.root_part().headers().to() else {
        return Vec::new();
    };
    let restore = |text: &str| text.replace("=\u{1}", "=?").into_bytes();
    list.mailboxes()
        .take(MOST_ADDRESSES)
        .map(|mailbox| {
            // A lone word is an address without a host, not a name: a name with nothing else
            // would read as the end of a group.
            let address = mailbox.address().or(mailbox.name()).map(restore);
            let (local, host) = match &address {
                Some(address) => split_address(address),
                None => (None, None),
            };
            // A missing host would read as the start of a group (RFC 3501 7.4.2).
            let host = host.or_else(|| local.is_some().then(|| b".MISSING-HOST-NAME.".to_vec()));
            let name = mailbox.address().and(mailbox.name()).map(restore);
            // Name, source route (never given), mailbox and host.
            parenthesised(&[
                nstring(name.as_deref()),
                nstring(None),
                nstring(local.as_deref()),
                nstring(host.as_deref()),
            ])
        })
        .collect()
}

fn split_address(address: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    match address.iter().rposition(|&byte| byte == b'@') {
        Some(at) => (
            address.get(..at).map(<[u8]>::to_vec),
            address.get(at + 1..).map(<[u8]>::to_vec),
        ),
        None => (Some(address.to_vec()), None),
    }
}

/// `(address...)` with nothing between them, or `NIL`.
fn address_list(addresses: &[Bytes]) -> Bytes {
    if addresses.is_empty() {
        return nstring(None);
    }
    let mut list = vec![b'('];
    list.extend(addresses.concat());
    list.push(b')');
    list
}

/// The value of a header as a string, or `NIL`.
fn header_value(headers: Headers<'_>, name: &str) -> Bytes {
    nstring(raw_header(headers, name).as_deref())
}

/// The ENVELOPE of the message these headers belong to.
pub(crate) fn envelope(headers: Headers<'_>) -> Bytes {
    let from = addresses(headers, "From");
    // RFC 3501 7.4.2: a missing Sender or Reply-To is reported as the From addresses.
    let or_from = |name: &str| {
        let found = addresses(headers, name);
        address_list(if found.is_empty() { &from } else { &found })
    };
    let list = |name: &str| address_list(&addresses(headers, name));
    parenthesised(&[
        header_value(headers, "Date"),
        header_value(headers, "Subject"),
        address_list(&from),
        or_from("Sender"),
        or_from("Reply-To"),
        list("To"),
        list("Cc"),
        list("Bcc"),
        header_value(headers, "In-Reply-To"),
        header_value(headers, "Message-ID"),
    ])
}

/// The BODYSTRUCTURE of a part; `extended` adds the extension data (`BODY` leaves it out).
pub(crate) fn body_structure(part: MessagePart<'_>, extended: bool) -> Bytes {
    if part.is_multipart() {
        let children: Vec<Bytes> = part
            .children()
            .map(|child| body_structure(child, extended))
            .collect();
        if !children.is_empty() {
            let mut fields = vec![
                children.concat(),
                string(subtype(part.content_type(), "mixed").as_bytes()),
            ];
            if extended {
                fields.push(parameters(part.content_type()));
                fields.push(disposition_of(part));
            }
            return parenthesised(&fields);
        }
    }
    single(part, extended)
}

fn single(part: MessagePart<'_>, extended: bool) -> Bytes {
    let body = part.raw_body();
    let content_type = part.content_type();
    let kind = content_type.map_or("text", |content| content.ctype());
    let quoted = |value: &str| string(value.as_bytes());
    let size = |count: u32| count.to_string().into_bytes();
    let mut fields = if let Some(nested) = part.nested() {
        let root = nested.root_part();
        vec![
            quoted("MESSAGE"),
            quoted("RFC822"),
            basic_fields(part, false),
            envelope(root.headers()),
            body_structure(root, extended),
            size(lines(body)),
        ]
    } else if kind.eq_ignore_ascii_case("message")
        && subtype(content_type, "").eq_ignore_ascii_case("rfc822")
    {
        // No message could be read inside. The `message/rfc822` form requires one, so it is
        // shown as plain bytes.
        vec![
            quoted("application"),
            quoted("octet-stream"),
            basic_fields(part, false),
        ]
    } else if kind.eq_ignore_ascii_case("text") || part.is_multipart() {
        // A multipart without parts is shown as text.
        vec![
            quoted("TEXT"),
            quoted(subtype(content_type, "plain")),
            basic_fields(part, true),
            size(lines(body)),
        ]
    } else {
        vec![
            quoted(&kind.to_ascii_lowercase()),
            quoted(subtype(content_type, "octet-stream")),
            basic_fields(part, false),
        ]
    };
    if extended {
        // The MD5 of the body is never given.
        fields.push(nstring(None));
        fields.push(disposition_of(part));
    }
    parenthesised(&fields)
}

/// Parameters, id, description, encoding and size, separated by spaces.
fn basic_fields(part: MessagePart<'_>, text: bool) -> Bytes {
    let headers = part.headers();
    // RFC 2045 5.2: text without a stated character set is US-ASCII.
    let parameters = if part.content_type().is_none() && text {
        parameter_list(&[("charset", "us-ascii")])
    } else {
        parameters(part.content_type())
    };
    let encoding = raw_header(headers, "Content-Transfer-Encoding")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| b"7bit".to_vec());
    let size = u32::try_from(part.raw_body().len()).unwrap_or(u32::MAX);
    [
        parameters,
        header_value(headers, "Content-ID"),
        header_value(headers, "Content-Description"),
        string(&encoding),
        size.to_string().into_bytes(),
    ]
    .join(&b' ')
}

fn subtype<'a>(content_type: Option<ContentType<'a>>, fallback: &'a str) -> &'a str {
    content_type
        .and_then(|content| content.subtype())
        .unwrap_or(fallback)
}

/// `(name value ...)`, or `NIL` when there are none.
fn parameter_list(pairs: &[(&str, &str)]) -> Bytes {
    if pairs.is_empty() {
        return nstring(None);
    }
    let words: Vec<Bytes> = pairs
        .iter()
        .flat_map(|(name, value)| [string(name.as_bytes()), string(value.as_bytes())])
        .collect();
    parenthesised(&words)
}

fn parameters(content_type: Option<ContentType<'_>>) -> Bytes {
    let pairs: Vec<(&str, &str)> =
        content_type.map_or_else(Vec::new, |content| content.attributes().collect());
    parameter_list(&pairs)
}

fn disposition_of(part: MessagePart<'_>) -> Bytes {
    part.content_disposition().map_or_else(
        || nstring(None),
        |content| {
            parenthesised(&[
                string(content.ctype().as_bytes()),
                parameters(Some(content)),
            ])
        },
    )
}

fn lines(body: &[u8]) -> u32 {
    let count = body.iter().filter(|&&byte| byte == b'\n').count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The bytes of `BODY[section]`; `None` if the message has no such section.
pub(crate) fn section(
    message: &Message<'_>,
    raw: &[u8],
    section: Option<&Section>,
) -> Option<Vec<u8>> {
    let root = message.root_part();
    let Some(Section { part, piece }) = section else {
        return Some(raw.to_vec());
    };
    let Some(piece) = piece else {
        return Some(numbered(root, part)?.raw_body().to_vec());
    };
    if matches!(piece, Piece::Mime) {
        return Some(numbered(root, part)?.raw_headers().to_vec());
    }
    let found = message_at(root, part)?;
    Some(match piece {
        Piece::Header => found.raw_headers().to_vec(),
        Piece::Text => found.raw_body().to_vec(),
        Piece::HeaderFields(names) => header_fields(found, |name| listed(names, name)),
        Piece::HeaderFieldsNot(names) => header_fields(found, |name| !listed(names, name)),
        Piece::Mime => return None,
    })
}

/// The part with the given number path.
fn numbered<'a>(root: MessagePart<'a>, path: &[u32]) -> Option<MessagePart<'a>> {
    let mut current = root;
    for (depth, &number) in path.iter().enumerate() {
        // Below a message/rfc822 part the numbers refer to the message inside it; below any
        // other single part there is nothing.
        let container = match current.nested() {
            Some(nested) if depth > 0 => nested.root_part(),
            None if depth > 0 && !current.is_multipart() => return None,
            _ => current,
        };
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        current = if container.is_multipart() {
            container.children().nth(index)?
        } else if index == 0 {
            container
        } else {
            return None;
        };
    }
    Some(current)
}

/// The root of the whole message, or of the message inside the part at `path`.
fn message_at<'a>(root: MessagePart<'a>, path: &[u32]) -> Option<MessagePart<'a>> {
    if path.is_empty() {
        Some(root)
    } else {
        Some(numbered(root, path)?.nested()?.root_part())
    }
}

fn listed(names: &[Bytes], name: &str) -> bool {
    names
        .iter()
        .any(|wanted| wanted.eq_ignore_ascii_case(name.as_bytes()))
}

/// The chosen header fields, with their folding, followed by the blank line.
fn header_fields(part: MessagePart<'_>, keep: impl Fn(&str) -> bool) -> Vec<u8> {
    let block = part.raw_headers();
    let mut chosen = Vec::new();
    let mut keeping = false;
    for line in block.split_inclusive(|&byte| byte == b'\n') {
        if !matches!(line.first(), Some(b' ' | b'\t')) {
            let name = line.split(|&byte| byte == b':').next().unwrap_or_default();
            keeping = name.len() < line.len()
                && std::str::from_utf8(name).is_ok_and(|name| keep(name.trim_end()));
        }
        if keeping {
            chosen.extend_from_slice(line);
        }
    }
    chosen.extend_from_slice(b"\r\n");
    chosen
}
