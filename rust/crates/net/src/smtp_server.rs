//! The SMTP listeners: port 25, and submission on 587.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use mailadmin_smtp::{Config, Limits, Listener, Reply, Session};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::connection::{Connection, Timeouts};
use crate::permits::{ConnectionLimits, Permits};
use crate::{Delivery, TlsSource};

const ACCEPT_RETRY: Duration = Duration::from_millis(200);
const TURN_AWAY: Duration = Duration::from_secs(1);

/// Settings of the inbound listener.
#[derive(Debug, Clone)]
pub struct SmtpSettings {
    /// The server's name.
    pub hostname: String,
    /// Limits within one connection.
    pub limits: Limits,
    /// Limits across connections.
    pub connections: ConnectionLimits,
    /// Time limits.
    pub timeouts: Timeouts,
    /// How long open connections may finish after a shutdown request.
    pub drain: Duration,
    /// Port 25 or submission.
    pub listener: Listener,
}

/// An inbound SMTP server; `STARTTLS` is offered when there is a certificate.
#[derive(Debug)]
pub struct SmtpServer<D> {
    settings: SmtpSettings,
    delivery: D,
    tls: Option<Arc<TlsSource>>,
}

impl<D: Delivery> SmtpServer<D> {
    /// A server that hands mail to `delivery`.
    pub fn new(settings: SmtpSettings, delivery: D, tls: Option<Arc<TlsSource>>) -> Self {
        Self {
            settings,
            delivery,
            tls,
        }
    }

    /// Accepts connections until `shutdown` completes, then lets open ones finish.
    pub async fn serve(self, listener: TcpListener, shutdown: impl Future<Output = ()>) {
        let server = Arc::new(self);
        let permits = Permits::new(server.settings.connections);
        let mut connections = JoinSet::new();
        let mut shutdown = pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                Some(_) = connections.join_next() => {}
                accepted = listener.accept() => match accepted {
                    Ok(client) => admit(&server, &permits, (&mut connections, client)),
                    // Out of file descriptors and the like pass; do not spin on them.
                    Err(_) => sleep(ACCEPT_RETRY).await,
                },
            }
        }
        drop(listener);
        let drained = async { while connections.join_next().await.is_some() {} };
        // Whatever is still open after the grace period is cut when the set is dropped.
        let _ = timeout(server.settings.drain, drained).await;
    }

    async fn handle(&self, socket: TcpStream, peer: SocketAddr) -> io::Result<()> {
        let session = Session::new(Config {
            hostname: self.settings.hostname.clone(),
            limits: self.settings.limits,
            starttls: self.tls.is_some(),
            listener: self.settings.listener,
        });
        let connection = Connection::new(
            session,
            &self.delivery,
            (self.settings.timeouts, peer.ip().to_canonical()),
        );
        connection.serve(socket, self.tls.as_deref()).await
    }
}

fn admit<D: Delivery>(
    server: &Arc<SmtpServer<D>>,
    permits: &Arc<Permits>,
    (connections, (socket, peer)): (&mut JoinSet<()>, (TcpStream, SocketAddr)),
) {
    let Some(permit) = permits.acquire(peer.ip()) else {
        connections.spawn(turn_away(socket));
        return;
    };
    let server = Arc::clone(server);
    connections.spawn(async move {
        // A broken connection concerns only that client; it is not a server failure.
        let _ = server.handle(socket, peer).await;
        drop(permit);
    });
}

async fn turn_away(mut socket: TcpStream) {
    let reply = Reply::new(421, "4.7.0 too many connections, try again later");
    // Best effort: a client that does not read it just gets a closed connection.
    let _ = timeout(TURN_AWAY, socket.write_all(&reply.to_wire())).await;
}
