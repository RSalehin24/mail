//! IMAP4rev1 over the mail store, without network I/O: [`Scanner`] cuts commands out of the
//! bytes received, [`parse`] reads them, [`Session`] decides what they do and answers with
//! [`Response`]s.

mod chars;
mod command;
mod fetch;
mod fetching;
mod flags;
mod jobs;
mod mailboxes;
mod messages;
mod mime;
mod names;
pub mod parse;
mod respond;
pub mod response;
mod scanner;
mod search;
mod sequence;
mod session;
mod view;

#[cfg(fuzzing)]
pub mod fuzzing;

pub use command::{
    Bytes, Command, CommandBody, Day, FetchItem, Flag, Piece, SearchKey, Section, StatusItem,
    StoreKind, Tag,
};
pub use jobs::Job;
pub use response::Response;
pub use scanner::{Expecting, Scanned, Scanner};
pub use sequence::{End, SequenceSet};
pub use session::{Action, Context, LARGEST_MESSAGE, Login, Session};

#[cfg(test)]
mod tests;
