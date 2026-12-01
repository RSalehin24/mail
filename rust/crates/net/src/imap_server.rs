//! The port 993 listener: TLS from the first byte, then IMAP.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_store::Store;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::imap_connection::{BUDGET_MIB, Connection, ImapTimeouts, Shared};
use crate::permits::{ConnectionLimits, Permits};
use crate::{Changes, SignIn, TlsSource};

const ACCEPT_RETRY: Duration = Duration::from_millis(200);
const HANDSHAKE: Duration = Duration::from_secs(30);

/// Settings of the IMAP listener.
#[derive(Debug, Clone)]
pub struct ImapSettings {
    /// Connections at once, in total and per client address.
    pub connections: ConnectionLimits,
    /// Time limits.
    pub timeouts: ImapTimeouts,
    /// How long open connections may take to close after a shutdown request.
    pub drain: Duration,
}

impl Default for ImapSettings {
    fn default() -> Self {
        Self {
            connections: ConnectionLimits {
                total: 60,
                per_client: 15,
            },
            timeouts: ImapTimeouts::default(),
            drain: Duration::from_secs(10),
        }
    }
}

/// The mail and the sign-in an IMAP server serves.
#[derive(Debug)]
pub struct ImapBackend {
    /// The open store.
    pub store: Arc<Mutex<Store>>,
    /// Password checks.
    pub sign_in: SignIn,
    /// Raised when mail changes.
    pub changes: Changes,
}

/// An IMAP server.
#[derive(Debug)]
pub struct ImapServer {
    settings: ImapSettings,
    shared: Arc<Shared>,
    tls: Arc<TlsSource>,
}

impl ImapServer {
    /// A server over `backend`, presenting the certificate of `tls`.
    #[must_use]
    pub fn new(settings: ImapSettings, backend: ImapBackend, tls: Arc<TlsSource>) -> Self {
        let shared = Arc::new(Shared {
            store: backend.store,
            sign_in: backend.sign_in,
            changes: backend.changes,
            timeouts: settings.timeouts,
            budget: Arc::new(Semaphore::new(BUDGET_MIB as usize)),
        });
        Self {
            settings,
            shared,
            tls,
        }
    }

    /// Accepts connections until `shutdown` completes, then says goodbye to the open ones.
    pub async fn serve(self, listener: TcpListener, shutdown: impl Future<Output = ()>) {
        let permits = Permits::new(self.settings.connections);
        let (stop, stopping) = watch::channel(false);
        let mut connections = JoinSet::new();
        let mut shutdown = pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                Some(_) = connections.join_next() => {}
                accepted = listener.accept() => match accepted {
                    Ok((socket, peer)) => {
                        // Over the limit the connection is simply closed: without TLS there is
                        // nothing a client could read.
                        if let Some(permit) = permits.acquire(peer.ip()) {
                            let client = self.client(socket, peer, stopping.clone());
                            connections.spawn(async move {
                                // A broken connection concerns only that client.
                                let _ = client.await;
                                drop(permit);
                            });
                        }
                    }
                    Err(_) => sleep(ACCEPT_RETRY).await,
                },
            }
        }
        drop(listener);
        stop.send_replace(true);
        let drained = async { while connections.join_next().await.is_some() {} };
        let _ = timeout(self.settings.drain, drained).await;
    }

    fn client(
        &self,
        socket: TcpStream,
        peer: SocketAddr,
        stopping: watch::Receiver<bool>,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let (acceptor, shared) = (self.tls.acceptor(), Arc::clone(&self.shared));
        async move {
            let stream = timeout(HANDSHAKE, acceptor.accept(socket)).await??;
            Connection::new(stream, shared, (peer.ip().to_canonical(), stopping))
                .run()
                .await
        }
    }
}
