//! Outbound HTTPS for provider APIs (the Brevo credit quota now; Cloudflare in 7.1 and 7.6):
//! HTTP/1.1 only, our compiled-in roots, no redirects, a total time limit and a cap on the size
//! of the reply.

use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rustls::ClientConfig;
use tokio::time::timeout;

/// Limits of every request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpsLimits {
    /// From connecting to the last byte of the reply.
    pub total: Duration,
    /// The largest reply body read.
    pub reply_bytes: usize,
}

impl Default for HttpsLimits {
    fn default() -> Self {
        Self {
            total: Duration::from_secs(15),
            reply_bytes: 2 * 1024 * 1024,
        }
    }
}

/// A reply: its status, headers and whole body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpsReply {
    /// The HTTP status code.
    pub status: u16,
    /// The headers (ACME reads its nonces and locations there).
    pub headers: hyper::HeaderMap,
    /// The body, at most `reply_bytes` long.
    pub body: Vec<u8>,
}

/// Why a request got no usable reply. The messages never carry headers or bodies, which may
/// hold credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpsError {
    /// Connecting, TLS or the exchange failed.
    #[error("request failed: {0}")]
    Failed(String),
    /// The whole request took longer than allowed.
    #[error("request timed out")]
    TimedOut,
    /// The reply body was larger than allowed, or broke off.
    #[error("reply too large or incomplete")]
    Reply,
}

/// An HTTPS client for provider APIs.
#[derive(Debug, Clone)]
pub struct HttpsClient {
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    limits: HttpsLimits,
}

impl HttpsClient {
    /// A client that trusts the roots in `tls` (`trusted_roots` in production).
    #[must_use]
    pub fn new(tls: &ClientConfig, limits: HttpsLimits) -> Self {
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls.clone())
            .https_only()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Self { client, limits }
    }

    /// A client that also speaks plain HTTP, only for the link-local metadata server, which
    /// answers on nothing else (`GoogleMetadata`).
    #[must_use]
    pub(crate) fn metadata(tls: &ClientConfig, limits: HttpsLimits) -> Self {
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls.clone())
            .https_or_http()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Self { client, limits }
    }

    /// Sends `request` and reads the whole reply within the limits.
    pub async fn send(
        &self,
        request: hyper::Request<Full<Bytes>>,
    ) -> Result<HttpsReply, HttpsError> {
        timeout(self.limits.total, self.exchange(request))
            .await
            .map_err(|_| HttpsError::TimedOut)?
    }

    async fn exchange(
        &self,
        request: hyper::Request<Full<Bytes>>,
    ) -> Result<HttpsReply, HttpsError> {
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| HttpsError::Failed(error.to_string()))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = Limited::new(response.into_body(), self.limits.reply_bytes)
            .collect()
            .await
            .map_err(|_| HttpsError::Reply)?
            .to_bytes()
            .to_vec();
        Ok(HttpsReply {
            status,
            headers,
            body,
        })
    }
}
