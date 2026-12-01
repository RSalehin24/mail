//! Any bytes as a stored message: what `FETCH` says about it must be a well-formed response,
//! so nothing in a message can be read by a client as another line of the protocol.
#![no_main]

use imap_codec::ResponseCodec;
use imap_codec::decode::Decoder;
use imap_codec::encode::Encoder;
use imap_codec::imap_types::body::{BodyStructure, SpecificFields};
use imap_codec::imap_types::core::Vec1;
use imap_codec::imap_types::fetch::MessageDataItem;
use imap_codec::imap_types::response::{Data, Response};
use libfuzzer_sys::fuzz_target;

/// The checking decoder gives up on structures nested more than 8 deep, though the grammar
/// sets no limit; deeper ones are left out of the check.
const DECODABLE_DEPTH: usize = 6;

fn depth(structure: &BodyStructure<'_>) -> usize {
    match structure {
        BodyStructure::Multi { bodies, .. } => {
            1 + bodies.as_ref().iter().map(depth).max().unwrap_or(0)
        }
        BodyStructure::Single { body, .. } => match &body.specific {
            SpecificFields::Message { body_structure, .. } => 1 + depth(body_structure),
            _ => 1,
        },
    }
}

fn too_deep(item: &MessageDataItem<'_>) -> bool {
    matches!(
        item,
        MessageDataItem::Body(structure) | MessageDataItem::BodyStructure(structure)
            if depth(structure) > DECODABLE_DEPTH
    )
}

fuzz_target!(|message: &[u8]| {
    let Some(Response::Data(Data::Fetch { seq, items })) =
        mailadmin_imap::fuzzing::describe(message)
    else {
        return;
    };
    let items: Vec<_> = items.into_inner().into_iter().filter(|item| !too_deep(item)).collect();
    let Ok(items) = Vec1::try_from(items) else {
        return;
    };
    let response = Response::Data(Data::Fetch { seq, items });
    let wire = ResponseCodec::default().encode(&response).dump();
    match ResponseCodec::default().decode(&wire) {
        Ok((rest, _)) => assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&wire)),
        Err(error) => panic!("{error:?}: {:?}", String::from_utf8_lossy(&wire)),
    }
});
