//! Status responses, by their usual shapes.

use crate::command::Tag;
use crate::response::{Condition, Response, tagged};

pub(crate) fn ok(tag: &Tag, text: &'static str) -> Response {
    tagged(tag, Condition::Ok, None, text)
}

pub(crate) fn ok_with(tag: &Tag, code: &str, text: &'static str) -> Response {
    tagged(tag, Condition::Ok, Some(code), text)
}

pub(crate) fn no(tag: &Tag, text: &'static str) -> Response {
    tagged(tag, Condition::No, None, text)
}

pub(crate) fn no_with(tag: &Tag, code: &str, text: &'static str) -> Response {
    tagged(tag, Condition::No, Some(code), text)
}

pub(crate) fn bad(tag: &Tag, text: &'static str) -> Response {
    tagged(tag, Condition::Bad, None, text)
}

/// An untagged `OK` carrying a response code.
pub(crate) fn note(code: &str, text: &'static str) -> Response {
    crate::response::note(Condition::Ok, Some(code), text)
}
