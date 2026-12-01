//! What IMAP says about a message's structure: ENVELOPE, BODYSTRUCTURE and the numbered
//! sections of `BODY[...]` (RFC 3501 sections 6.4.5 and 7.4.2).
//!
//! Header values are passed on as written (still encoded); clients decode them.

use imap_types::body::{
    BasicFields, Body, BodyStructure, Disposition, MultiPartExtensionData, SinglePartExtensionData,
    SpecificFields,
};
use imap_types::core::{NString, Vec1};
use imap_types::envelope::{Address, Envelope};
use imap_types::fetch::{Part, Section};
use mail_parser::{ContentType, Headers, Message, MessageParser, MessagePart};

use crate::strings::{istring, nstring, text};

/// Limits of 03-PROTOCOLS section 8.
const DEEPEST: usize = 20;
const MOST_PARTS: usize = 500;

/// Parses a stored message. `None` for bytes without a header or blank line.
pub(crate) fn parse(raw: &[u8]) -> Option<Message<'_>> {
    MessageParser::new()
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

/// The addresses of a header, with display names left encoded as written.
fn addresses(headers: Headers<'_>, name: &str) -> Vec<Address<'static>> {
    let Some(value) = raw_header(headers, name) else {
        return Vec::new();
    };
    // The parser would decode encoded words; hide them from it and put them back.
    let hidden = String::from_utf8_lossy(&value).replace("=?", "=\u{1}");
    let synthetic = format!("To: {hidden}\r\n\r\n");
    let Some(parsed) = parse(synthetic.as_bytes()) else {
        return Vec::new();
    };
    let Some(list) = parsed.root_part().headers().to() else {
        return Vec::new();
    };
    let restore = |text: &str| text.replace("=\u{1}", "=?").into_bytes();
    list.mailboxes()
        .map(|mailbox| {
            let address = mailbox.address().map(restore);
            let (local, host) = match &address {
                Some(address) => split_address(address),
                None => (None, None),
            };
            // A missing host would read as the start of a group (RFC 3501 7.4.2).
            let host = host.or_else(|| local.is_some().then(|| b".MISSING-HOST-NAME.".to_vec()));
            Address {
                name: nstring(mailbox.name().map(restore)),
                adl: NString::NIL,
                mailbox: nstring(local),
                host: nstring(host),
            }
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

/// The ENVELOPE of the message these headers belong to.
pub(crate) fn envelope(headers: Headers<'_>) -> Envelope<'static> {
    let from = addresses(headers, "From");
    // RFC 3501 7.4.2: a missing Sender or Reply-To is reported as the From addresses.
    let or_from = |name: &str| {
        let found = addresses(headers, name);
        if found.is_empty() {
            from.clone()
        } else {
            found
        }
    };
    Envelope {
        date: nstring(raw_header(headers, "Date")),
        subject: nstring(raw_header(headers, "Subject")),
        sender: or_from("Sender"),
        reply_to: or_from("Reply-To"),
        to: addresses(headers, "To"),
        cc: addresses(headers, "Cc"),
        bcc: addresses(headers, "Bcc"),
        in_reply_to: nstring(raw_header(headers, "In-Reply-To")),
        message_id: nstring(raw_header(headers, "Message-ID")),
        from,
    }
}

/// The BODYSTRUCTURE of a part; `extended` adds the extension data (`BODY` leaves it out).
pub(crate) fn body_structure(part: MessagePart<'_>, extended: bool) -> BodyStructure<'static> {
    if part.is_multipart() {
        let children: Vec<BodyStructure<'static>> = part
            .children()
            .map(|child| body_structure(child, extended))
            .collect();
        if let Ok(bodies) = Vec1::try_from(children) {
            return BodyStructure::Multi {
                bodies,
                subtype: text(subtype(part.content_type(), "mixed")),
                extension_data: extended.then(|| MultiPartExtensionData {
                    parameter_list: parameters(part.content_type()),
                    tail: Some(disposition_of(part)),
                }),
            };
        }
    }
    single(part, extended)
}

fn single(part: MessagePart<'_>, extended: bool) -> BodyStructure<'static> {
    let body = part.raw_body();
    let content_type = part.content_type();
    let nested = part.nested();
    let kind = content_type.map_or("text", |content| content.ctype());
    let specific = if let Some(nested) = nested {
        let root = nested.root_part();
        SpecificFields::Message {
            envelope: Box::new(envelope(root.headers())),
            body_structure: Box::new(body_structure(root, extended)),
            number_of_lines: lines(body),
        }
    } else if kind.eq_ignore_ascii_case("message")
        && subtype(content_type, "").eq_ignore_ascii_case("rfc822")
    {
        // No message could be read inside. The `message/rfc822` form requires one, so it is
        // shown as plain bytes.
        SpecificFields::Basic {
            r#type: text("application"),
            subtype: text("octet-stream"),
        }
    } else if kind.eq_ignore_ascii_case("text") || part.is_multipart() {
        // A multipart without parts is shown as text.
        SpecificFields::Text {
            subtype: text(subtype(content_type, "plain")),
            number_of_lines: lines(body),
        }
    } else {
        SpecificFields::Basic {
            r#type: text(&kind.to_ascii_lowercase()),
            subtype: text(subtype(content_type, "octet-stream")),
        }
    };
    BodyStructure::Single {
        body: Body {
            basic: basic_fields(part, &specific),
            specific,
        },
        extension_data: extended.then(|| SinglePartExtensionData {
            md5: NString::NIL,
            tail: Some(disposition_of(part)),
        }),
    }
}

fn basic_fields(part: MessagePart<'_>, specific: &SpecificFields<'_>) -> BasicFields<'static> {
    let headers = part.headers();
    let mut parameter_list = parameters(part.content_type());
    // RFC 2045 5.2: text without a stated character set is US-ASCII.
    if part.content_type().is_none() && matches!(specific, SpecificFields::Text { .. }) {
        parameter_list.push((text("charset"), text("us-ascii")));
    }
    let encoding = raw_header(headers, "Content-Transfer-Encoding")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| b"7bit".to_vec());
    BasicFields {
        parameter_list,
        id: nstring(raw_header(headers, "Content-ID")),
        description: nstring(raw_header(headers, "Content-Description")),
        content_transfer_encoding: istring(encoding),
        size: u32::try_from(part.raw_body().len()).unwrap_or(u32::MAX),
    }
}

fn subtype<'a>(content_type: Option<ContentType<'a>>, fallback: &'a str) -> &'a str {
    content_type
        .and_then(|content| content.subtype())
        .unwrap_or(fallback)
}

fn parameters(
    content_type: Option<ContentType<'_>>,
) -> Vec<(
    imap_types::core::IString<'static>,
    imap_types::core::IString<'static>,
)> {
    content_type.map_or_else(Vec::new, |content| {
        content
            .attributes()
            .map(|(name, value)| (text(name), text(value)))
            .collect()
    })
}

fn disposition_of(part: MessagePart<'_>) -> imap_types::body::Disposition<'static> {
    let found = part.content_disposition();
    Disposition {
        disposition: found.map(|content| (text(content.ctype()), parameters(Some(content)))),
        tail: None,
    }
}

fn lines(body: &[u8]) -> u32 {
    let count = body.iter().filter(|&&byte| byte == b'\n').count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The bytes of `BODY[section]`; `None` if the message has no such section.
pub(crate) fn section(
    message: &Message<'_>,
    raw: &[u8],
    section: Option<&Section<'_>>,
) -> Option<Vec<u8>> {
    let root = message.root_part();
    let Some(section) = section else {
        return Some(raw.to_vec());
    };
    match section {
        Section::Part(path) => Some(numbered(root, path)?.raw_body().to_vec()),
        Section::Mime(path) => Some(numbered(root, path)?.raw_headers().to_vec()),
        Section::Header(path) => Some(message_at(root, path.as_ref())?.raw_headers().to_vec()),
        Section::Text(path) => Some(message_at(root, path.as_ref())?.raw_body().to_vec()),
        Section::HeaderFields(path, names) => {
            let part = message_at(root, path.as_ref())?;
            Some(header_fields(part, |name| listed(names.as_ref(), name)))
        }
        Section::HeaderFieldsNot(path, names) => {
            let part = message_at(root, path.as_ref())?;
            Some(header_fields(part, |name| !listed(names.as_ref(), name)))
        }
    }
}

/// The part with the given number path.
fn numbered<'a>(root: MessagePart<'a>, path: &Part) -> Option<MessagePart<'a>> {
    let mut current = root;
    for (depth, number) in path.0.as_ref().iter().enumerate() {
        // Below a message/rfc822 part the numbers refer to the message inside it; below any
        // other single part there is nothing.
        let container = match current.nested() {
            Some(nested) if depth > 0 => nested.root_part(),
            None if depth > 0 && !current.is_multipart() => return None,
            _ => current,
        };
        let index = usize::try_from(number.get()).ok()? - 1;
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
fn message_at<'a>(root: MessagePart<'a>, path: Option<&Part>) -> Option<MessagePart<'a>> {
    match path {
        None => Some(root),
        Some(path) => Some(numbered(root, path)?.nested()?.root_part()),
    }
}

fn listed(names: &[imap_types::core::AString<'_>], name: &str) -> bool {
    names.iter().any(|wanted| {
        let wanted: &[u8] = wanted.as_ref();
        wanted.eq_ignore_ascii_case(name.as_bytes())
    })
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
