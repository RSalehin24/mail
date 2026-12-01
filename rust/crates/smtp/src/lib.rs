//! SMTP server protocol: a pure state machine, bytes in and events out.
//!
//! No sockets, clocks or storage here, so every rule can be tested and fuzzed directly.

mod command;
mod framing;
mod reply;
mod session;
mod trace;

pub use reply::Reply;
pub use session::{Config, Envelope, Limits, Session, Step};
pub use trace::{HeaderProblem, Receipt, check_header_limits, stamp};

#[cfg(test)]
mod tests;
