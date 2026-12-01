//! `FETCH`: the data items of one message.

use std::num::NonZeroU32;

use imap_codec::ResponseCodec;
use imap_codec::decode::Decoder;
use imap_types::ToStatic;
use imap_types::core::NString;
use imap_types::datetime::DateTime;
use imap_types::fetch::{Macro, MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName};
use imap_types::response::{Data, Response};
use mailadmin_store::Message as Stored;
use time::OffsetDateTime;

use crate::flags::Marks;
use crate::mime;
use crate::strings::nstring;

type Name = MessageDataItemName<'static>;

/// The items asked for, macros expanded and `UID` added for `UID FETCH`.
pub(crate) fn item_names(asked: MacroOrMessageDataItemNames<'static>, by_uid: bool) -> Vec<Name> {
    let mut names = match asked {
        MacroOrMessageDataItemNames::MessageDataItemNames(names) => names,
        MacroOrMessageDataItemNames::Macro(named) => {
            let mut names = vec![Name::Flags, Name::InternalDate, Name::Rfc822Size];
            if matches!(named, Macro::All | Macro::Full) {
                names.push(Name::Envelope);
            }
            if matches!(named, Macro::Full) {
                names.push(Name::Body);
            }
            names
        }
    };
    if by_uid && !names.contains(&Name::Uid) {
        names.insert(0, Name::Uid);
    }
    // A repeated item says nothing new and would multiply the reply.
    let mut unique: Vec<Name> = Vec::with_capacity(names.len().min(MOST_ITEMS + 1));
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

/// Whether the items include one this server does not offer.
pub(crate) fn unsupported(names: &[Name]) -> bool {
    names
        .iter()
        .any(|name| matches!(name, Name::Binary { .. } | Name::BinarySize { .. }))
}

/// Whether asking for these marks a message as read (`BODY[...]` without `.PEEK`).
pub(crate) fn marks_seen(names: &[Name]) -> bool {
    names.iter().any(|name| {
        matches!(
            name,
            Name::BodyExt { peek: false, .. } | Name::Rfc822 | Name::Rfc822Text
        )
    })
}

fn needs_content(name: &Name) -> bool {
    !matches!(
        name,
        Name::Flags | Name::InternalDate | Name::Rfc822Size | Name::Uid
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
pub(crate) fn reads_message(names: &[Name]) -> bool {
    names.iter().any(needs_content)
}

/// `None` if the items together ask for far more data than the message holds (many
/// overlapping sections).
pub(crate) fn items(
    names: &[Name],
    subject: &Subject<'_>,
) -> Option<Vec<MessageDataItem<'static>>> {
    let raw = subject.raw.unwrap_or_default();
    let parsed = subject.raw.and_then(mime::parse);
    // Bytes the parser cannot make sense of are described as an empty message.
    let empty = mime::parse(b"\r\n");
    let message = parsed.as_ref().or(empty.as_ref());
    let mut left = raw.len().saturating_mul(2).saturating_add(SPARE_DATA);
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        let item = || {
            Some(match name {
                Name::Flags => MessageDataItem::Flags(subject.marks.to_wire()),
                Name::Uid => MessageDataItem::Uid(NonZeroU32::new(subject.stored.uid.0)?),
                Name::Rfc822Size => MessageDataItem::Rfc822Size(
                    u32::try_from(subject.stored.size).unwrap_or(u32::MAX),
                ),
                Name::InternalDate => {
                    MessageDataItem::InternalDate(internal_date(subject.stored.internal_date)?)
                }
                Name::Envelope => {
                    MessageDataItem::Envelope(mime::envelope(message?.root_part().headers()))
                }
                Name::Body => {
                    MessageDataItem::Body(mime::body_structure(message?.root_part(), false))
                }
                Name::BodyStructure => {
                    MessageDataItem::BodyStructure(mime::body_structure(message?.root_part(), true))
                }
                Name::Rfc822 => MessageDataItem::Rfc822(nstring(Some(raw.to_vec()))),
                Name::Rfc822Header => MessageDataItem::Rfc822Header(nstring(Some(
                    message?.root_part().raw_headers().to_vec(),
                ))),
                Name::Rfc822Text => MessageDataItem::Rfc822Text(nstring(Some(
                    message?.root_part().raw_body().to_vec(),
                ))),
                Name::BodyExt {
                    section, partial, ..
                } => {
                    let found = mime::section(message?, raw, section.as_ref());
                    let (data, origin) = match partial {
                        Some((offset, count)) => (
                            found.map(|d| window(&d, *offset, count.get())),
                            Some(*offset),
                        ),
                        None => (found, None),
                    };
                    MessageDataItem::BodyExt {
                        section: section.clone(),
                        origin,
                        data: data.map_or(NString::NIL, |data| nstring(Some(data))),
                    }
                }
                Name::Binary { .. } | Name::BinarySize { .. } => return None,
            })
        };
        let Some(item) = item() else {
            continue;
        };
        left = left.checked_sub(data_length(&item))?;
        items.push(item);
    }
    Some(items)
}

/// The message bytes an item carries.
fn data_length(item: &MessageDataItem<'_>) -> usize {
    let length = |data: &NString<'_>| {
        data.0.as_ref().map_or(0, |value| {
            let bytes: &[u8] = value.as_ref();
            bytes.len()
        })
    };
    match item {
        MessageDataItem::BodyExt { data, .. }
        | MessageDataItem::Rfc822(data)
        | MessageDataItem::Rfc822Header(data)
        | MessageDataItem::Rfc822Text(data) => length(data),
        _ => 0,
    }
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

/// The IMAP date-time of a Unix time, in UTC. The value is built by the codec from its wire
/// form, which is the only way to make one without depending on the codec's date library.
pub(crate) fn internal_date(unix: i64) -> Option<DateTime> {
    let moment = OffsetDateTime::from_unix_timestamp(unix)
        .ok()
        .filter(|moment| (1..=9999).contains(&moment.year()))
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let month = MONTHS.get(usize::from(u8::from(moment.month())) - 1)?;
    let line = format!(
        "* 1 FETCH (INTERNALDATE \"{:02}-{month}-{:04} {:02}:{:02}:{:02} +0000\")\r\n",
        moment.day(),
        moment.year(),
        moment.hour(),
        moment.minute(),
        moment.second()
    );
    let (_, response) = ResponseCodec::default().decode(line.as_bytes()).ok()?;
    let Response::Data(Data::Fetch { items, .. }) = response.to_static() else {
        return None;
    };
    items.into_iter().find_map(|item| match item {
        MessageDataItem::InternalDate(date) => Some(date),
        _ => None,
    })
}
