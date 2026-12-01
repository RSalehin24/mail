//! IMAP4rev1 session over the mail store. Command syntax comes from `imap-codec`; this crate
//! decides what each command does.

mod fetch;
mod fetching;
mod flags;
mod jobs;
mod mailboxes;
mod messages;
mod mime;
mod names;
mod respond;
mod scanner;
mod search;
mod sequence;
mod session;
mod strings;
mod view;

#[cfg(fuzzing)]
pub mod fuzzing;

pub use jobs::Job;
pub use scanner::{Expecting, Scanned, Scanner};
pub use session::{Action, Context, LARGEST_MESSAGE, Login, Session};

#[cfg(test)]
mod tests;
