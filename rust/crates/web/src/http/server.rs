//! The port 443 listener: TLS from the first byte, then HTTP/1.1 into the router.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use mailadmin_net::{ConnectionLimits, Permits, TlsSource};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

const ACCEPT_RETRY: Duration = Duration::from_millis(200);
/// Headers of one request; hyper's floor is 8 KiB.
const HEADER_BUFFER: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;

/// The client address of a request, for rate limits and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress(pub IpAddr);

/// Settings of the HTTPS listener.
#[derive(Debug, Clone, Copy)]
pub struct HttpsSettings {
    /// Connections at once, in total and per client address.
    pub connections: ConnectionLimits,
    /// Time for the TLS handshake.
    pub handshake: Duration,
    /// Time for the headers of a request, and the longest a kept-alive connection idles.
    pub header_read: Duration,
    /// How long open connections may take to close after a shutdown request.
    pub drain: Duration,
}

impl Default for HttpsSettings {
    fn default() -> Self {
        Self {
            // A browser opens about six; a few tabs and a phone fit under 16.
            connections: ConnectionLimits {
                total: 64,
                per_client: 16,
            },
            handshake: Duration::from_secs(10),
            header_read: Duration::from_secs(30),
            drain: Duration::from_secs(10),
        }
    }
}

/// The dashboard over HTTPS.
#[derive(Debug)]
pub struct HttpsServer {
    settings: HttpsSettings,
    router: Router,
    tls: Arc<TlsSource>,
}

impl HttpsServer {
    /// A server for `router`, presenting the certificate of `tls`.
    #[must_use]
    pub fn new(settings: HttpsSettings, router: Router, tls: Arc<TlsSource>) -> Self {
        Self {
            settings,
            router,
            tls,
        }
    }

    /// Accepts connections until `shutdown` completes, then lets open requests finish.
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
                        // Over the limit the connection is closed: no TLS, nothing to say.
                        if let Some(permit) = permits.acquire(peer.ip()) {
                            let client = self.client(socket, peer, stopping.clone());
                            connections.spawn(async move {
                                client.await;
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
    ) -> impl Future<Output = ()> + Send + 'static {
        let (acceptor, router) = (self.tls.acceptor(), self.router.clone());
        let settings = self.settings;
        async move {
            let Ok(Ok(stream)) = timeout(settings.handshake, acceptor.accept(socket)).await else {
                return;
            };
            let client = ClientAddress(peer.ip().to_canonical());
            // A broken connection concerns only that client.
            let _ =
                serve_connection(stream, (router, client), settings.header_read, stopping).await;
        }
    }
}

/// Serves HTTP/1.1 requests on one connection until it closes, or until `stopping` turns true,
/// after which the request in progress finishes and the connection closes.
pub async fn serve_connection<Stream>(
    stream: Stream,
    (router, client): (Router, ClientAddress),
    header_read: Duration,
    mut stopping: watch::Receiver<bool>,
) -> Result<(), hyper::Error>
where
    Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = TowerToHyperService::new(router);
    let service = service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
        request.extensions_mut().insert(client);
        service.call(request)
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(header_read)
        .max_buf_size(HEADER_BUFFER)
        .max_headers(MAX_HEADERS);
    let mut connection = pin!(builder.serve_connection(TokioIo::new(stream), service));
    tokio::select! {
        result = connection.as_mut() => return result,
        _ = stopping.wait_for(|stop| *stop) => connection.as_mut().graceful_shutdown(),
    }
    connection.await
}
