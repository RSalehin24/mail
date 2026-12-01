//! Entry points for the fuzz targets only (built with `--cfg fuzzing`).

use imap_types::core::Vec1;
use imap_types::fetch::{Macro, MacroOrMessageDataItemNames, MessageDataItemName, Part, Section};
use imap_types::response::{Data, Response};
use mailadmin_store::{Flags, Message, Uid};

use crate::fetch::{self, Subject};
use crate::flags::Marks;

/// Everything `FETCH` can say about one message, as the response it would send.
#[must_use]
pub fn describe(raw: &[u8]) -> Option<Response<'static>> {
    let stored = Message::for_fuzzing(Uid(1), raw.len() as u64, Flags::default());
    let marks = Marks::default();
    let mut names = fetch::item_names(MacroOrMessageDataItemNames::Macro(Macro::Full), true);
    names.push(MessageDataItemName::BodyStructure);
    let part = |numbers: &[u32]| {
        let numbers: Vec<_> = numbers
            .iter()
            .filter_map(|&number| std::num::NonZeroU32::new(number))
            .collect();
        Vec1::try_from(numbers).ok().map(Part)
    };
    let sections = [
        None,
        Some(Section::Header(None)),
        Some(Section::Text(None)),
        part(&[1]).map(Section::Part),
        part(&[2, 1]).map(Section::Part),
        part(&[1]).map(Section::Mime),
        part(&[2]).map(|path| Section::Header(Some(path))),
    ];
    names.extend(
        sections
            .into_iter()
            .map(|section| MessageDataItemName::BodyExt {
                section,
                partial: None,
                peek: true,
            }),
    );
    let subject = Subject {
        stored: &stored,
        marks: &marks,
        raw: Some(raw),
    };
    let items = Vec1::try_from(fetch::items(&names, &subject)?).ok()?;
    Some(Response::Data(Data::Fetch {
        seq: std::num::NonZeroU32::MIN,
        items,
    }))
}
