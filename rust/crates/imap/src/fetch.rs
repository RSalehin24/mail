//! `FETCH`: the data items of one message.

use mailadmin_store::Message as Stored;
use time::OffsetDateTime;

use crate::command::{Bytes, FetchItem, Piece, Section};
use crate::flags::Marks;
use crate::mime;
use crate::response::{astring, nstring, parenthesised};

/// The items asked for, with `UID` added for `UID FETCH`.
pub(crate) fn item_names(asked: Vec<FetchItem>, by_uid: bool) -> Vec<FetchItem> {
    let mut names = asked;
    if by_uid && !names.contains(&FetchItem::Uid) {
        names.insert(0, FetchItem::Uid);
    }
    // A repeated item says nothing new and would multiply the reply.
    let mut unique: Vec<FetchItem> = Vec::with_capacity(names.len().min(MOST_ITEMS + 1));
    for name in names {
        if unique.len() > MOST_ITEMS {
            break;
        }
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

/// More different items than this in one `FETCH` are refused.
pub(crate) const MOST_ITEMS: usize = 32;
/// Message data in the reply for one message: twice the message, plus some small sections.
const SPARE_DATA: usize = 64 * 1024;

/// Whether asking for these marks a message as read (`BODY[...]` without `.PEEK`).
pub(crate) fn marks_seen(names: &[FetchItem]) -> bool {
    names.iter().any(|name| {
        matches!(
            name,
            FetchItem::BodySection { peek: false, .. } | FetchItem::Rfc822 | FetchItem::Rfc822Text
        )
    })
}

fn needs_content(name: &FetchItem) -> bool {
    !matches!(
        name,
        FetchItem::Flags | FetchItem::InternalDate | FetchItem::Rfc822Size | FetchItem::Uid
    )
}

/// One message to describe.
pub(crate) struct Subject<'a> {
    pub(crate) stored: &'a Stored,
    pub(crate) marks: &'a Marks,
    /// The message, if any item needs it.
    pub(crate) raw: Option<&'a [u8]>,
}

/// Whether the message has to be read for these items.
pub(crate) fn reads_message(names: &[FetchItem]) -> bool {
    names.iter().any(needs_content)
}

/// The items of one message as they are written in the reply. `None` if together they ask for
/// far more data than the message holds (many overlapping sections).
pub(crate) fn items(names: &[FetchItem], subject: &Subject<'_>) -> Option<Vec<Bytes>> {
    let raw = subject.raw.unwrap_or_default();
    let parsed = subject.raw.and_then(mime::parse);
    // Bytes the parser cannot make sense of are described as an empty message.
    let empty = mime::parse(b"\r\n");
    let message = parsed.as_ref().or(empty.as_ref());
    let mut left = raw.len().saturating_mul(2).saturating_add(SPARE_DATA);
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        let item = match name {
            FetchItem::Flags => flags_item(subject.marks),
            FetchItem::Uid => format!("UID {}", subject.stored.uid.0).into_bytes(),
            FetchItem::Rfc822Size => {
                let size = u32::try_from(subject.stored.size).unwrap_or(u32::MAX);
                format!("RFC822.SIZE {size}").into_bytes()
            }
            FetchItem::InternalDate => internal_date(subject.stored.internal_date),
            FetchItem::Envelope => {
                let envelope = mime::envelope(message?.root_part().headers());
                counted(named("ENVELOPE", &envelope), &mut left)?
            }
            FetchItem::Body => {
                let structure = mime::body_structure(message?.root_part(), false);
                counted(named("BODY", &structure), &mut left)?
            }
            FetchItem::BodyStructure => {
                let structure = mime::body_structure(message?.root_part(), true);
                counted(named("BODYSTRUCTURE", &structure), &mut left)?
            }
            FetchItem::Rfc822 => data_item("RFC822", Some(raw), &mut left)?,
            FetchItem::Rfc822Header => {
                let header = message?.root_part().raw_headers();
                data_item("RFC822.HEADER", Some(header), &mut left)?
            }
            FetchItem::Rfc822Text => {
                let body = message?.root_part().raw_body();
                data_item("RFC822.TEXT", Some(body), &mut left)?
            }
            FetchItem::BodySection {
                section, partial, ..
            } => {
                let found = mime::section(message?, raw, section.as_ref());
                let mut name = body_name(section.as_ref());
                let data = match partial {
                    Some((offset, count)) => {
                        name.extend(format!("<{offset}>").into_bytes());
                        found.map(|data| window(&data, *offset, *count))
                    }
                    None => found,
                };
                data_item(&name, data.as_deref(), &mut left)?
            }
        };
        items.push(item);
    }
    Some(items)
}

fn named(name: impl AsRef<[u8]>, value: &[u8]) -> Bytes {
    let mut item = name.as_ref().to_vec();
    item.push(b' ');
    item.extend_from_slice(value);
    item
}

/// An item carrying message bytes, which are counted against what is `left`.
fn data_item(name: impl AsRef<[u8]>, data: Option<&[u8]>, left: &mut usize) -> Option<Bytes> {
    *left = left.checked_sub(data.map_or(0, <[u8]>::len))?;
    Some(named(name, &nstring(data)))
}

/// An item built from what the message says, counted like message bytes: a header can make
/// it many times larger than itself.
fn counted(item: Bytes, left: &mut usize) -> Option<Bytes> {
    *left = left.checked_sub(item.len())?;
    Some(item)
}

pub(crate) fn flags_item(marks: &Marks) -> Bytes {
    named("FLAGS", &parenthesised(&marks.to_wire()))
}

/// `BODY[section]`, the name the reply gives the item, byte for byte as the client wrote
/// its field names: they may be literals, whose announced length has to stay true.
fn body_name(section: Option<&Section>) -> Bytes {
    let mut name = b"BODY[".to_vec();
    name.extend(section.map(section_name).unwrap_or_default());
    name.push(b']');
    name
}

/// What stands between the brackets, as the reply repeats it.
fn section_name(section: &Section) -> Bytes {
    let numbers: Vec<String> = section.part.iter().map(u32::to_string).collect();
    let mut name = numbers.join(".").into_bytes();
    let Some(piece) = &section.piece else {
        return name;
    };
    if !name.is_empty() {
        name.push(b'.');
    }
    let (word, fields): (&str, Option<&[Bytes]>) = match piece {
        Piece::Header => ("HEADER", None),
        Piece::HeaderFields(fields) => ("HEADER.FIELDS ", Some(fields)),
        Piece::HeaderFieldsNot(fields) => ("HEADER.FIELDS.NOT ", Some(fields)),
        Piece::Text => ("TEXT", None),
        Piece::Mime => ("MIME", None),
    };
    name.extend_from_slice(word.as_bytes());
    if let Some(fields) = fields {
        let fields: Vec<Bytes> = fields.iter().map(|field| astring(field)).collect();
        name.extend(parenthesised(&fields));
    }
    name
}

/// At most `count` bytes from `offset`; empty past the end.
fn window(data: &[u8], offset: u32, count: u32) -> Vec<u8> {
    let from = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(data.len());
    let length = usize::try_from(count).unwrap_or(usize::MAX);
    let to = from.saturating_add(length).min(data.len());
    data.get(from..to).unwrap_or_default().to_vec()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `INTERNALDATE` of a Unix time, in UTC.
fn internal_date(unix: i64) -> Bytes {
    let moment = OffsetDateTime::from_unix_timestamp(unix)
        .ok()
        .filter(|moment| (1..=9999).contains(&moment.year()))
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let month = MONTHS
        .get(usize::from(u8::from(moment.month())) - 1)
        .unwrap_or(&"Jan");
    format!(
        "INTERNALDATE \"{:02}-{month}-{:04} {:02}:{:02}:{:02} +0000\"",
        moment.day(),
        moment.year(),
        moment.hour(),
        moment.minute(),
        moment.second()
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_name_that_is_not_utf8_is_repeated_with_its_announced_length() {
        let section = Section {
            part: Vec::new(),
            piece: Some(Piece::HeaderFields(vec![vec![0xff, 0xfe]])),
        };
        let mut left = 100;
        let item = data_item(body_name(Some(&section)), Some(b"x"), &mut left).expect("item");
        assert!(
            item.starts_with(b"BODY[HEADER.FIELDS ({2}\r\n\xff\xfe)] "),
            "{item:?}"
        );
    }
}
