//! Temporary: our command parser against the library it replaces.
#![no_main]

use imap_codec::CommandCodec;
use imap_codec::decode::Decoder;
use imap_codec::imap_types::command::CommandBody as Old;
use imap_codec::imap_types::fetch::{Macro, MacroOrMessageDataItemNames as Names, MessageDataItemName as Name, Section as OldSection};
use imap_codec::imap_types::flag::{Flag as OldFlag, StoreResponse, StoreType};
use imap_codec::imap_types::mailbox::{ListMailbox, Mailbox};
use imap_codec::imap_types::search::SearchKey as Key;
use imap_codec::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet as OldSet};
use imap_codec::imap_types::status::StatusDataItemName as Stat;
use libfuzzer_sys::fuzz_target;
use mailadmin_core::Secret;
use mailadmin_imap::{CommandBody as New, End, FetchItem, Flag, Piece, SearchKey, Section, SequenceSet, StatusItem, StoreKind};

fn set(old: &OldSet) -> SequenceSet {
    let end = |value: &SeqOrUid| match value {
        SeqOrUid::Value(n) => End::Number(n.get()),
        SeqOrUid::Asterisk => End::Largest,
    };
    SequenceSet {
        ranges: old.0.as_ref().iter().map(|s| match s {
            Sequence::Single(a) => (end(a), end(a)),
            Sequence::Range(a, b) => (end(a), end(b)),
        }).collect(),
    }
}

fn box_name(mailbox: &Mailbox<'_>) -> Vec<u8> {
    match mailbox {
        Mailbox::Inbox => b"INBOX".to_vec(),
        Mailbox::Other(other) => {
            let bytes: &[u8] = other.as_ref();
            bytes.to_vec()
        }
    }
}

fn pattern(list: &ListMailbox<'_>) -> Vec<u8> {
    match list {
        ListMailbox::Token(token) => token.as_ref().to_vec(),
        ListMailbox::String(string) => string.as_ref().to_vec(),
    }
}

fn flag(old: &OldFlag<'_>) -> Flag {
    match old {
        OldFlag::Answered => Flag::Answered,
        OldFlag::Deleted => Flag::Deleted,
        OldFlag::Draft => Flag::Draft,
        OldFlag::Flagged => Flag::Flagged,
        OldFlag::Seen => Flag::Seen,
        OldFlag::Extension(_) => Flag::Extension,
        OldFlag::Keyword(atom) => Flag::Keyword(atom.as_ref().to_owned()),
    }
}

fn astring(value: &imap_codec::imap_types::core::AString<'_>) -> Vec<u8> {
    let bytes: &[u8] = value.as_ref();
    bytes.to_vec()
}

fn section(old: &OldSection<'_>) -> Option<Section> {
    let numbers = |part: &imap_codec::imap_types::fetch::Part| part.0.as_ref().iter().map(|n| n.get()).collect::<Vec<_>>();
    let names = |list: &[imap_codec::imap_types::core::AString<'_>]| list.iter().map(astring).collect();
    let at = |part: &Option<imap_codec::imap_types::fetch::Part>| part.as_ref().map(numbers).unwrap_or_default();
    let (part, piece) = match old {
        OldSection::Part(part) => (numbers(part), None),
        OldSection::Header(part) => (at(part), Some(Piece::Header)),
        OldSection::HeaderFields(part, list) => (at(part), Some(Piece::HeaderFields(names(list.as_ref())))),
        OldSection::HeaderFieldsNot(part, list) => (at(part), Some(Piece::HeaderFieldsNot(names(list.as_ref())))),
        OldSection::Text(part) => (at(part), Some(Piece::Text)),
        OldSection::Mime(part) => (numbers(part), Some(Piece::Mime)),
    };
    Some(Section { part, piece })
}

fn item(old: &Name<'_>) -> Option<FetchItem> {
    Some(match old {
        Name::Body => FetchItem::Body,
        Name::BodyExt { section: s, partial, peek } => FetchItem::BodySection {
            section: s.as_ref().and_then(section),
            partial: partial.map(|(a, b)| (a, b.get())),
            peek: *peek,
        },
        Name::BodyStructure => FetchItem::BodyStructure,
        Name::Envelope => FetchItem::Envelope,
        Name::Flags => FetchItem::Flags,
        Name::InternalDate => FetchItem::InternalDate,
        Name::Rfc822 => FetchItem::Rfc822,
        Name::Rfc822Header => FetchItem::Rfc822Header,
        Name::Rfc822Size => FetchItem::Rfc822Size,
        Name::Rfc822Text => FetchItem::Rfc822Text,
        Name::Uid => FetchItem::Uid,
        _ => return None,
    })
}

fn day(date: &imap_codec::imap_types::datetime::NaiveDate) -> (i32, u8, u8) {
    let text = date.as_ref().to_string();
    let mut p = text.rsplitn(3, '-');
    let d = p.next().unwrap().parse().unwrap();
    let m = p.next().unwrap().parse().unwrap();
    let y = p.next().unwrap().parse().unwrap();
    (y, m, d)
}

fn key(old: &Key<'_>) -> SearchKey {
    match old {
        Key::And(keys) => SearchKey::And(keys.as_ref().iter().map(key).collect()),
        Key::Not(k) => SearchKey::Not(Box::new(key(k))),
        Key::Or(a, b) => SearchKey::Or(Box::new(key(a)), Box::new(key(b))),
        Key::All => SearchKey::All,
        Key::Answered => SearchKey::Answered,
        Key::Deleted => SearchKey::Deleted,
        Key::Draft => SearchKey::Draft,
        Key::Flagged => SearchKey::Flagged,
        Key::New => SearchKey::New,
        Key::Old => SearchKey::Old,
        Key::Recent => SearchKey::Recent,
        Key::Seen => SearchKey::Seen,
        Key::Unanswered => SearchKey::Unanswered,
        Key::Undeleted => SearchKey::Undeleted,
        Key::Undraft => SearchKey::Undraft,
        Key::Unflagged => SearchKey::Unflagged,
        Key::Unseen => SearchKey::Unseen,
        Key::Keyword(w) => SearchKey::Keyword(w.as_ref().to_owned()),
        Key::Unkeyword(w) => SearchKey::Unkeyword(w.as_ref().to_owned()),
        Key::Larger(n) => SearchKey::Larger(*n),
        Key::Smaller(n) => SearchKey::Smaller(*n),
        Key::SequenceSet(s) => SearchKey::Sequences(set(s)),
        Key::Uid(s) => SearchKey::Uids(set(s)),
        Key::Before(d) => SearchKey::Before(day(d)),
        Key::On(d) => SearchKey::On(day(d)),
        Key::Since(d) => SearchKey::Since(day(d)),
        Key::SentBefore(d) => SearchKey::SentBefore(day(d)),
        Key::SentOn(d) => SearchKey::SentOn(day(d)),
        Key::SentSince(d) => SearchKey::SentSince(day(d)),
        Key::From(t) => SearchKey::From(astring(t)),
        Key::To(t) => SearchKey::To(astring(t)),
        Key::Cc(t) => SearchKey::Cc(astring(t)),
        Key::Bcc(t) => SearchKey::Bcc(astring(t)),
        Key::Subject(t) => SearchKey::Subject(astring(t)),
        Key::Header(n, t) => SearchKey::Header(astring(n), astring(t)),
        Key::Body(t) => SearchKey::Body(astring(t)),
        Key::Text(t) => SearchKey::Text(astring(t)),
    }
}

/// `None`: a command this server does not offer.
fn convert(old: &Old<'_>) -> Option<New> {
    Some(match old {
        Old::Capability => New::Capability,
        Old::Noop => New::Noop,
        Old::Logout => New::Logout,
        Old::Id { .. } => New::Id,
        Old::Login { username, password } => New::Login {
            username: astring(username),
            password: Secret::new(astring(password.declassify())),
        },
        Old::Authenticate { mechanism, initial_response } => New::Authenticate {
            plain: mechanism.as_ref().eq_ignore_ascii_case("PLAIN"),
            initial: initial_response.as_ref().map(|d| Secret::new(d.declassify().to_vec())),
        },
        Old::Idle => New::Idle,
        Old::Enable { .. } => New::Enable,
        Old::Namespace => New::Namespace,
        Old::List { reference, mailbox_wildcard } => New::List { reference: box_name(reference), pattern: pattern(mailbox_wildcard) },
        Old::Lsub { reference, mailbox_wildcard } => New::Lsub { reference: box_name(reference), pattern: pattern(mailbox_wildcard) },
        Old::Status { mailbox, item_names } => New::Status {
            mailbox: box_name(mailbox),
            items: item_names.iter().map(|n| match n {
                Stat::Messages => StatusItem::Messages,
                Stat::Recent => StatusItem::Recent,
                Stat::UidNext => StatusItem::UidNext,
                Stat::UidValidity => StatusItem::UidValidity,
                Stat::Unseen => StatusItem::Unseen,
                _ => StatusItem::Deleted,
            }).collect(),
        },
        Old::Select { mailbox } => New::Select(box_name(mailbox)),
        Old::Examine { mailbox } => New::Examine(box_name(mailbox)),
        Old::Create { mailbox } => New::Create(box_name(mailbox)),
        Old::Delete { mailbox } => New::Delete(box_name(mailbox)),
        Old::Rename { from, to } => New::Rename { from: box_name(from), to: box_name(to) },
        Old::Subscribe { mailbox } => New::Subscribe(box_name(mailbox)),
        Old::Unsubscribe { mailbox } => New::Unsubscribe(box_name(mailbox)),
        Old::Append { mailbox, flags, date, message } => New::Append {
            mailbox: box_name(mailbox),
            flags: flags.iter().map(flag).collect(),
            date: date.as_ref().map(|d| d.as_ref().timestamp()),
            message: match message {
                imap_codec::imap_types::extensions::binary::LiteralOrLiteral8::Literal(l) => l.as_ref().to_vec(),
                _ => return None,
            },
        },
        Old::Check => New::Check,
        Old::Close => New::Close,
        Old::Unselect => New::Unselect,
        Old::Expunge => New::Expunge,
        Old::ExpungeUid { sequence_set } => New::UidExpunge(set(sequence_set)),
        Old::Fetch { sequence_set, macro_or_item_names, uid } => {
            let items = match macro_or_item_names {
                Names::Macro(m) => {
                    let mut items = vec![FetchItem::Flags, FetchItem::InternalDate, FetchItem::Rfc822Size];
                    if matches!(m, Macro::All | Macro::Full) {
                        items.push(FetchItem::Envelope);
                    }
                    if matches!(m, Macro::Full) {
                        items.push(FetchItem::Body);
                    }
                    items
                }
                Names::MessageDataItemNames(names) => names.iter().map(item).collect::<Option<_>>()?,
            };
            New::Fetch { set: set(sequence_set), items, uid: *uid }
        }
        Old::Store { sequence_set, kind, response, flags, uid } => New::Store {
            set: set(sequence_set),
            kind: match kind {
                StoreType::Replace => StoreKind::Replace,
                StoreType::Add => StoreKind::Add,
                StoreType::Remove => StoreKind::Remove,
            },
            silent: matches!(response, StoreResponse::Silent),
            flags: flags.iter().map(flag).collect(),
            uid: *uid,
        },
        Old::Copy { sequence_set, mailbox, uid } => New::Copy { set: set(sequence_set), mailbox: box_name(mailbox), uid: *uid },
        Old::Move { sequence_set, mailbox, uid } => New::Move { set: set(sequence_set), mailbox: box_name(mailbox), uid: *uid },
        Old::Search { charset, criteria, uid } => New::Search {
            charset: charset.as_ref().map(|c| match c {
                imap_codec::imap_types::core::Charset::Atom(a) => a.as_ref().as_bytes().to_vec(),
                imap_codec::imap_types::core::Charset::Quoted(q) => {
                    let text: &str = q.as_ref();
                    text.as_bytes().to_vec()
                }
            }),
            keys: criteria.as_ref().iter().map(key).collect(),
            uid: *uid,
        },
        _ => return None,
    })
}

/// Names differing only in how `INBOX` is spelt are the same to both.
fn spelling(mut body: New) -> New {
    let fix = |name: &mut Vec<u8>| {
        if name.eq_ignore_ascii_case(b"INBOX") {
            *name = b"INBOX".to_vec();
        }
    };
    match &mut body {
        New::List { reference, .. } | New::Lsub { reference, .. } => fix(reference),
        New::Status { mailbox, .. } | New::Append { mailbox, .. } | New::Copy { mailbox, .. } | New::Move { mailbox, .. } => fix(mailbox),
        New::Select(m) | New::Examine(m) | New::Create(m) | New::Delete(m) | New::Subscribe(m) | New::Unsubscribe(m) => fix(m),
        New::Rename { from, to } => {
            fix(from);
            fix(to);
        }
        _ => {}
    }
    body
}

fuzz_target!(|line: &[u8]| {
    // The library takes a bare LF for a line end; the server never did (it refused the command).
    let bare_lf = line.iter().enumerate().any(|(at, &b)| b == b'\n' && (at == 0 || line[at - 1] != b'\r'));
    if bare_lf {
        return;
    }
    let new = mailadmin_imap::parse::command(line);
    let old = CommandCodec::default().decode(line).ok().filter(|(rest, _)| rest.is_empty());
    let old = old.and_then(|(_, command)| convert(&command.body).map(|body| (command.tag.inner().to_owned(), body)));
    // `AUTHENTICATE x ` with nothing after the space: the library reads empty data.
    if line.ends_with(b" \r\n") {
        return;
    }
    match (old, new) {
        (Some((tag, old)), Ok(new)) => {
            assert_eq!(tag, new.tag.as_str());
            // The library undoes `\\` and `\"` in the wrong order.
            if !line.contains(&b'\\') {
                assert_eq!(spelling(old), spelling(new.body), "{:?}", String::from_utf8_lossy(line));
            }
        }
        (None, Err(_)) => {}
        // The CR before the final LF is the end of a literal, so this is a bare LF too.
        (Some(_), Err(_)) if line.ends_with(b"\n") && {
            let mut closed = line[..line.len() - 1].to_vec();
            closed.extend_from_slice(b"\r\n");
            mailadmin_imap::parse::command(&closed).is_ok()
        } => {}
        (old, new) => panic!("old {old:?}\nnew {new:?}\n{:?}", String::from_utf8_lossy(line)),
    }
});
