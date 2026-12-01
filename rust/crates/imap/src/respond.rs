//! Building status responses.

use imap_types::core::{Tag, Text};
use imap_types::response::{Code, Data, Response, Status, StatusBody, StatusKind, Tagged};

/// The texts are fixed ASCII without line breaks, which is what `Text` requires.
fn body(kind: StatusKind, code: Option<Code<'static>>, text: &'static str) -> StatusBody<'static> {
    StatusBody {
        kind,
        code,
        text: Text::unvalidated(text),
    }
}

fn tagged(tag: &Tag<'static>, body: StatusBody<'static>) -> Response<'static> {
    Response::Status(Status::Tagged(Tagged {
        tag: tag.clone(),
        body,
    }))
}

pub(crate) fn ok(tag: &Tag<'static>, text: &'static str) -> Response<'static> {
    tagged(tag, body(StatusKind::Ok, None, text))
}

pub(crate) fn ok_with(
    tag: &Tag<'static>,
    code: Code<'static>,
    text: &'static str,
) -> Response<'static> {
    tagged(tag, body(StatusKind::Ok, Some(code), text))
}

pub(crate) fn no(tag: &Tag<'static>, text: &'static str) -> Response<'static> {
    tagged(tag, body(StatusKind::No, None, text))
}

pub(crate) fn no_with(
    tag: &Tag<'static>,
    code: Code<'static>,
    text: &'static str,
) -> Response<'static> {
    tagged(tag, body(StatusKind::No, Some(code), text))
}

pub(crate) fn bad(tag: &Tag<'static>, text: &'static str) -> Response<'static> {
    tagged(tag, body(StatusKind::Bad, None, text))
}

/// An untagged `OK` carrying a response code.
pub(crate) fn note(code: Code<'static>, text: &'static str) -> Response<'static> {
    Response::Status(Status::Untagged(body(StatusKind::Ok, Some(code), text)))
}

pub(crate) fn data(data: Data<'static>) -> Response<'static> {
    Response::Data(data)
}
