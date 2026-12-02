//! All network I/O: listeners, TLS, connection limits and timeouts. The protocol rules live in
//! pure crates; this one only moves bytes and carries out what they ask for.

mod changes;
mod connection;
mod delivery;
mod imap_accounts;
mod imap_connection;
mod imap_server;
mod judge;
mod local_delivery;
mod outbound;
mod permits;
mod relay;
mod smtp_server;
mod spool;
mod tls;

pub use changes::Changes;
pub use connection::Timeouts;
pub use delivery::{Delivery, Incoming};
pub use imap_accounts::SignIn;
pub use imap_connection::ImapTimeouts;
pub use imap_server::{ImapBackend, ImapServer, ImapSettings};
pub use judge::Judge;
pub use local_delivery::{DeliverySettings, LocalDelivery, Receiving, Storage};
pub use outbound::{QueueWorker, Sending};
pub use permits::ConnectionLimits;
pub use relay::{
    Envelope, Outcome, RelayConnection, RelayError, RelaySettings, RelayTimeouts, trusted_roots,
};
pub use smtp_server::{SmtpServer, SmtpSettings};
pub use tls::{TlsError, TlsSource};
