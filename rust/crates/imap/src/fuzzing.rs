//! Entry points for the fuzz targets only (built with `--cfg fuzzing`).

use mailadmin_store::{Flags, Message, Uid};

use crate::command::{FetchItem, Piece, Section};
use crate::fetch::{self, Subject};
use crate::flags::Marks;
use crate::response::{self, Response};

/// Everything `FETCH` can say about one message, as the response it would send.
#[must_use]
pub fn describe(raw: &[u8]) -> Option<Response> {
    let stored = Message::for_fuzzing(Uid(1), raw.len() as u64, Flags::default());
    let marks = Marks::default();
    let mut names = vec![
        FetchItem::Uid,
        FetchItem::Flags,
        FetchItem::InternalDate,
        FetchItem::Rfc822Size,
        FetchItem::Envelope,
        FetchItem::Body,
        FetchItem::BodyStructure,
    ];
    let section = |part: &[u32], piece: Option<Piece>| {
        Some(Section {
            part: part.to_vec(),
            piece,
        })
    };
    let sections = [
        None,
        section(&[], Some(Piece::Header)),
        section(&[], Some(Piece::Text)),
        section(&[1], None),
        section(&[2, 1], None),
        section(&[1], Some(Piece::Mime)),
        section(&[2], Some(Piece::Header)),
    ];
    names.extend(sections.into_iter().map(|section| FetchItem::BodySection {
        section,
        partial: None,
        peek: true,
    }));
    let subject = Subject {
        stored: &stored,
        marks: &marks,
        raw: Some(raw),
    };
    Some(response::fetch(1, &fetch::items(&names, &subject)?))
}
