//! SMTP server protocol: a pure state machine, bytes in and events out.
//!
//! No sockets, clocks or storage here, so every rule can be tested and fuzzed directly.

mod command;
mod forwarded;
mod framing;
mod reply;
mod sasl;
mod session;
mod submitted;
mod trace;

pub use forwarded::{MOST_HOPS, forwarded, hops};
pub use reply::Reply;
pub use sasl::Credentials;
pub use session::{Config, Envelope, Limits, Listener, Session, Step};
pub use submitted::{Completion, completed, written_by};
pub use trace::{HeaderProblem, Receipt, check_header_limits, stamp};

#[cfg(test)]
mod tests;
