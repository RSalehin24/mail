//! Outbound queue policy (03-PROTOCOLS section 3). The records live in the store; sending is
//! the relay client's work in `net`.

mod bounce;
mod schedule;

pub use bounce::{Failure, Notice, bounce};
pub use schedule::{LIFETIME, next_attempt};
