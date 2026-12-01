//! Asking whether a message is junk, so delivery does not depend on how that is decided.

use std::future::Future;

use mailadmin_auth::{Arrival, SenderChecker, Verdict};

/// Judges inbound mail.
pub trait Judge: Send + Sync + 'static {
    /// The verdict for one message.
    fn judge(&self, arrival: Arrival<'_>) -> impl Future<Output = Verdict> + Send;
}

/// The SPF, DKIM, DMARC and MX checks, with the resolver's own cache.
impl Judge for SenderChecker {
    fn judge(&self, arrival: Arrival<'_>) -> impl Future<Output = Verdict> + Send {
        self.check(arrival)
    }
}
