//! `SEARCH`: does one message match the keys (03-PROTOCOLS section 5.3)?

use imap_types::core::AString;
use imap_types::datetime::NaiveDate;
use imap_types::search::SearchKey;
use mail_parser::{Message, MessagePart};
use mailadmin_store::{Flags, Message as Stored};
use time::{Date, OffsetDateTime};

use crate::flags::Marks;
use crate::mime;
use crate::sequence::contains;

/// One message being tested. Its bytes are read only if a key needs them.
pub(crate) struct Candidate<'a> {
    pub(crate) sequence: u32,
    pub(crate) largest_sequence: u32,
    pub(crate) largest_uid: u32,
    pub(crate) stored: &'a Stored,
    pub(crate) marks: &'a Marks,
    pub(crate) raw: &'a dyn Fn() -> Option<Vec<u8>>,
}

/// A calendar day as (year, month, day).
type Day = (i32, u8, u8);

fn day_of(date: Date) -> Day {
    (date.year(), u8::from(date.month()), date.day())
}

/// The wanted day, read from its `YYYY-MM-DD` form.
fn wanted_day(date: &NaiveDate) -> Option<Day> {
    let text = date.as_ref().to_string();
    let mut pieces = text.split('-');
    let year = pieces.next()?.parse().ok()?;
    let month = pieces.next()?.parse().ok()?;
    let day = pieces.next()?.parse().ok()?;
    Some((year, month, day))
}

pub(crate) fn matches(key: &SearchKey<'_>, message: &Candidate<'_>) -> bool {
    let has = |flag: Flags| message.marks.flags.contains(flag);
    match key {
        SearchKey::And(keys) => keys.as_ref().iter().all(|key| matches(key, message)),
        SearchKey::Not(key) => !matches(key, message),
        SearchKey::Or(first, second) => matches(first, message) || matches(second, message),
        SearchKey::All => true,
        SearchKey::Answered => has(Flags::ANSWERED),
        SearchKey::Deleted => has(Flags::DELETED),
        SearchKey::Draft => has(Flags::DRAFT),
        SearchKey::Flagged => has(Flags::FLAGGED),
        SearchKey::Seen => has(Flags::SEEN),
        SearchKey::Unanswered => !has(Flags::ANSWERED),
        SearchKey::Undeleted => !has(Flags::DELETED),
        SearchKey::Undraft => !has(Flags::DRAFT),
        SearchKey::Unflagged => !has(Flags::FLAGGED),
        SearchKey::Unseen => !has(Flags::SEEN),
        // Messages are never reported as recent, so none is new and all are old.
        SearchKey::New | SearchKey::Recent => false,
        SearchKey::Old => true,
        SearchKey::Keyword(word) => keyword(message, word.as_ref()),
        SearchKey::Unkeyword(word) => !keyword(message, word.as_ref()),
        SearchKey::Larger(size) => message.stored.size > u64::from(*size),
        SearchKey::Smaller(size) => message.stored.size < u64::from(*size),
        SearchKey::SequenceSet(set) => contains(set, message.sequence, message.largest_sequence),
        SearchKey::Uid(set) => contains(set, message.stored.uid.0, message.largest_uid),
        SearchKey::Before(date) => compare(received(message), date, |had, want| had < want),
        SearchKey::On(date) => compare(received(message), date, |had, want| had == want),
        SearchKey::Since(date) => compare(received(message), date, |had, want| had >= want),
        SearchKey::SentBefore(date) => compare(sent(message), date, |had, want| had < want),
        SearchKey::SentOn(date) => compare(sent(message), date, |had, want| had == want),
        SearchKey::SentSince(date) => compare(sent(message), date, |had, want| had >= want),
        content => content_matches(content, message),
    }
}

fn keyword(message: &Candidate<'_>, word: &str) -> bool {
    message
        .marks
        .keywords
        .iter()
        .any(|known| known.eq_ignore_ascii_case(word))
}

fn compare(had: Option<Day>, wanted: &NaiveDate, holds: fn(Day, Day) -> bool) -> bool {
    match (had, wanted_day(wanted)) {
        (Some(had), Some(wanted)) => holds(had, wanted),
        _ => false,
    }
}

/// The internal date, in UTC.
fn received(message: &Candidate<'_>) -> Option<Day> {
    let moment = OffsetDateTime::from_unix_timestamp(message.stored.internal_date).ok()?;
    Some(day_of(moment.date()))
}

/// The day written in the `Date` header, whatever its time zone.
fn sent(message: &Candidate<'_>) -> Option<Day> {
    let raw = (message.raw)()?;
    let parsed = mime::parse(&raw)?;
    let date = parsed.root_part().headers().date()?;
    Some((i32::from(date.year), date.month, date.day))
}

/// The keys that look at what the message says.
fn content_matches(key: &SearchKey<'_>, message: &Candidate<'_>) -> bool {
    let Some(raw) = (message.raw)() else {
        return false;
    };
    let Some(parsed) = mime::parse(&raw) else {
        return false;
    };
    let in_header = |name: &str, wanted: &AString<'_>| header_contains(&parsed, name, wanted);
    match key {
        SearchKey::From(text) => in_header("From", text),
        SearchKey::To(text) => in_header("To", text),
        SearchKey::Cc(text) => in_header("Cc", text),
        SearchKey::Bcc(text) => in_header("Bcc", text),
        SearchKey::Subject(text) => in_header("Subject", text),
        SearchKey::Header(name, text) => {
            std::str::from_utf8(name.as_ref()).is_ok_and(|name| in_header(name, text))
        }
        SearchKey::Body(text) => body_contains(&parsed, &folded(text.as_ref())),
        SearchKey::Text(text) => {
            let wanted = folded(text.as_ref());
            let headers = decoded_headers(parsed.root_part());
            headers.contains(&wanted) || body_contains(&parsed, &wanted)
        }
        _ => false,
    }
}

fn folded(text: &[u8]) -> String {
    String::from_utf8_lossy(text).to_lowercase()
}

/// An empty text asks only whether the header exists.
fn header_contains(message: &Message<'_>, name: &str, wanted: &AString<'_>) -> bool {
    let wanted = folded(wanted.as_ref());
    message
        .root_part()
        .headers()
        .iter()
        .filter(|header| header.raw_name().eq_ignore_ascii_case(name))
        .any(|header| decoded_value(header.raw_value()).contains(&wanted))
}

/// A header value with its encoded words decoded, lower-cased.
fn decoded_value(raw: &[u8]) -> String {
    let unfolded: Vec<u8> = raw
        .iter()
        .copied()
        .filter(|&byte| byte != b'\r' && byte != b'\n')
        .collect();
    let mut synthetic = b"Subject:".to_vec();
    synthetic.extend_from_slice(&unfolded);
    synthetic.extend_from_slice(b"\r\n\r\n");
    mime::parse(&synthetic)
        .and_then(|parsed| {
            parsed
                .root_part()
                .headers()
                .subject()
                .map(str::to_lowercase)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(&unfolded).to_lowercase())
}

fn decoded_headers(part: MessagePart<'_>) -> String {
    part.headers()
        .iter()
        .map(|header| {
            format!(
                "{}: {}\n",
                header.raw_name().to_lowercase(),
                decoded_value(header.raw_value())
            )
        })
        .collect()
}

/// Looks in every text part, transfer encoding and character set removed.
fn body_contains(message: &Message<'_>, wanted: &str) -> bool {
    message.parts().any(|part| {
        part.text()
            .is_some_and(|text| text.to_lowercase().contains(wanted))
    })
}
