//! Outbound queue policy (03-PROTOCOLS section 3). The records live in the store; sending is
//! the relay client's work in `net`.

mod schedule;

pub use schedule::{LIFETIME, next_attempt};
