//! The data items of `FETCH` and the sections of `BODY[...]`.

use super::{Input, Invalid, Parsed};
use crate::command::{FetchItem, Piece, Section};

/// Longer names first where one starts another.
const PLAIN: [(&str, FetchItem); 10] = [
    ("ENVELOPE", FetchItem::Envelope),
    ("FLAGS", FetchItem::Flags),
    ("INTERNALDATE", FetchItem::InternalDate),
    ("BODYSTRUCTURE", FetchItem::BodyStructure),
    ("BODY", FetchItem::Body),
    ("UID", FetchItem::Uid),
    ("RFC822.HEADER", FetchItem::Rfc822Header),
    ("RFC822.SIZE", FetchItem::Rfc822Size),
    ("RFC822.TEXT", FetchItem::Rfc822Text),
    ("RFC822", FetchItem::Rfc822),
];

impl Input<'_> {
    /// A macro, one item or a list of items.
    pub(crate) fn fetch_items(&mut self) -> Parsed<Vec<FetchItem>> {
        if self.accept("(") {
            return self.list_or_empty(Self::fetch_item);
        }
        let basic = [
            FetchItem::Flags,
            FetchItem::InternalDate,
            FetchItem::Rfc822Size,
        ];
        let more = if self.accept("ALL") {
            vec![FetchItem::Envelope]
        } else if self.accept("FAST") {
            Vec::new()
        } else if self.accept("FULL") {
            vec![FetchItem::Envelope, FetchItem::Body]
        } else {
            return Ok(vec![self.fetch_item()?]);
        };
        Ok(basic.into_iter().chain(more).collect())
    }

    fn fetch_item(&mut self) -> Parsed<FetchItem> {
        if self.accept("BODY.PEEK[") {
            return self.body_section(true);
        }
        if self.accept("BODY[") {
            return self.body_section(false);
        }
        PLAIN
            .iter()
            .find(|(name, _)| self.accept(name))
            .map(|(_, item)| item.clone())
            .ok_or(Invalid)
    }

    /// `section "]" ["<" offset "." count ">"]`
    fn body_section(&mut self, peek: bool) -> Parsed<FetchItem> {
        let section = if self.accept("]") {
            None
        } else {
            let section = self.section()?;
            self.expect("]")?;
            Some(section)
        };
        let partial = if self.accept("<") {
            let offset = self.number()?;
            self.expect(".")?;
            let count = self.nonzero()?;
            self.expect(">")?;
            Some((offset, count))
        } else {
            None
        };
        Ok(FetchItem::BodySection {
            section,
            partial,
            peek,
        })
    }

    fn section(&mut self) -> Parsed<Section> {
        let mut part = Vec::new();
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            part.push(self.nonzero()?);
            if !self.accept(".") {
                return Ok(Section { part, piece: None });
            }
        }
        let piece = self.piece(!part.is_empty())?;
        Ok(Section {
            part,
            piece: Some(piece),
        })
    }

    fn piece(&mut self, of_a_part: bool) -> Parsed<Piece> {
        if self.accept("HEADER.FIELDS.NOT ") {
            return self.header_names().map(Piece::HeaderFieldsNot);
        }
        if self.accept("HEADER.FIELDS ") {
            return self.header_names().map(Piece::HeaderFields);
        }
        if self.accept("HEADER") {
            Ok(Piece::Header)
        } else if self.accept("TEXT") {
            Ok(Piece::Text)
        } else if of_a_part && self.accept("MIME") {
            Ok(Piece::Mime)
        } else {
            Err(Invalid)
        }
    }

    fn header_names(&mut self) -> Parsed<Vec<Vec<u8>>> {
        self.expect("(")?;
        self.list(Self::astring)
    }
}
