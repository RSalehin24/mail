//! Telling waiting clients that the store changed, so `IDLE` can report new mail at once.

use std::sync::Arc;

use tokio::sync::watch;

/// A signal shared by everything that changes mail and everything that waits for changes.
#[derive(Debug, Clone)]
pub struct Changes(Arc<watch::Sender<()>>);

impl Default for Changes {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(())))
    }
}

impl Changes {
    /// A signal nobody has raised yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Something changed.
    pub fn announce(&self) {
        self.0.send_replace(());
    }

    /// Waits for announcements made from now on.
    pub(crate) fn listen(&self) -> watch::Receiver<()> {
        self.0.subscribe()
    }
}
