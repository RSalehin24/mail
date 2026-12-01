//! All network I/O: listeners, TLS, connection limits and timeouts. The protocol rules live in
//! pure crates; this one only moves bytes and carries out what they ask for.

mod connection;
mod delivery;
mod judge;
mod local_delivery;
mod permits;
mod smtp_server;
mod spool;
mod tls;
mod trace;

pub use connection::Timeouts;
pub use delivery::{Delivery, Incoming};
pub use judge::Judge;
pub use local_delivery::{DeliverySettings, LocalDelivery, Receiving, Storage};
pub use permits::ConnectionLimits;
pub use smtp_server::{SmtpServer, SmtpSettings};
pub use tls::{TlsError, TlsSource};
