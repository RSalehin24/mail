//! What the network layer needs from the rest of the application for inbound mail.

use std::future::Future;
use std::net::IpAddr;

use mailadmin_smtp::{Credentials, Envelope, Reply};

/// Decides about recipients and takes in messages.
pub trait Delivery: Send + Sync + 'static {
    /// One message being received. Dropping it without `finish` discards it.
    type Message: Incoming;

    /// Whether mail for `address` is accepted; otherwise the reply to refuse it with.
    fn recipient(&self, address: &str) -> impl Future<Output = Result<(), Reply>> + Send;

    /// The address of the account these credentials sign in to, or the reply to refuse with.
    /// Only submission asks; port 25 offers no `AUTH`.
    fn authenticate(
        &self,
        credentials: Credentials,
        peer: IpAddr,
    ) -> impl Future<Output = Result<String, Reply>> + Send {
        let _ = (credentials, peer);
        async { Err(Reply::new(502, "5.5.1 command not implemented")) }
    }

    /// Starts a message from the client at `peer`.
    fn begin(&self, envelope: Envelope, peer: IpAddr)
    -> impl Future<Output = Self::Message> + Send;
}

/// The data of one message.
pub trait Incoming: Send {
    /// Takes the next piece. A failure is remembered and reported by `finish`.
    fn write(&mut self, data: Vec<u8>) -> impl Future<Output = ()> + Send;

    /// The message is complete. Returns `250` only once it is durably stored.
    fn finish(self) -> impl Future<Output = Reply> + Send;
}
