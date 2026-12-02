//! The outbound HTTPS client against a local TLS server with a throwaway certificate.

#![allow(clippy::expect_used)]

mod certificates;

use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_net::{HttpsClient, HttpsError, HttpsLimits, TlsSource};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves one connection: reads the request head, then writes `reply` (or nothing).
async fn server(chain: &[u8], key: &[u8], reply: Option<Vec<u8>>) -> u16 {
    let tls = Arc::new(TlsSource::from_pem(chain, key).expect("tls"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.expect("accept");
        let Ok(mut stream) = tls.acceptor().accept(socket).await else {
            return;
        };
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).await.unwrap_or(0) == 1 {
            head.extend_from_slice(&byte);
        }
        match reply {
            Some(reply) => {
                let _ = stream.write_all(&reply).await;
                let _ = stream.shutdown().await;
            }
            None => tokio::time::sleep(Duration::from_secs(30)).await,
        }
    });
    port
}

fn trusting(chain: &[u8]) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("root");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn get(port: u16) -> hyper::Request<Full<Bytes>> {
    hyper::Request::get(format!("https://localhost:{port}/v3/account"))
        .header("accept", "application/json")
        .body(Full::new(Bytes::new()))
        .expect("request")
}

fn reply(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

const LIMITS: HttpsLimits = HttpsLimits {
    total: Duration::from_secs(2),
    reply_bytes: 64,
};

#[tokio::test]
async fn a_reply_comes_back_whole_with_its_status() {
    let directory = tempfile::tempdir().expect("dir");
    let pair = certificates::certificate(directory.path(), "localhost");
    let port = server(
        &pair.chain,
        &pair.key,
        Some(reply("200 OK", "{\"plan\":[]}")),
    )
    .await;
    let client = HttpsClient::new(&trusting(&pair.chain), LIMITS);
    let answer = client.send(get(port)).await.expect("reply");
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, b"{\"plan\":[]}");
}

#[tokio::test]
async fn an_error_status_is_returned_not_followed() {
    let directory = tempfile::tempdir().expect("dir");
    let pair = certificates::certificate(directory.path(), "localhost");
    let redirect = b"HTTP/1.1 302 Found\r\nLocation: https://elsewhere.example/\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
        .to_vec();
    let port = server(&pair.chain, &pair.key, Some(redirect)).await;
    let client = HttpsClient::new(&trusting(&pair.chain), LIMITS);
    assert_eq!(client.send(get(port)).await.expect("reply").status, 302);
}

#[tokio::test]
async fn a_reply_over_the_limit_is_refused() {
    let directory = tempfile::tempdir().expect("dir");
    let pair = certificates::certificate(directory.path(), "localhost");
    let port = server(
        &pair.chain,
        &pair.key,
        Some(reply("200 OK", &"x".repeat(65))),
    )
    .await;
    let client = HttpsClient::new(&trusting(&pair.chain), LIMITS);
    assert_eq!(client.send(get(port)).await, Err(HttpsError::Reply));
}

#[tokio::test]
async fn a_silent_server_times_out() {
    let directory = tempfile::tempdir().expect("dir");
    let pair = certificates::certificate(directory.path(), "localhost");
    let port = server(&pair.chain, &pair.key, None).await;
    let client = HttpsClient::new(&trusting(&pair.chain), LIMITS);
    assert_eq!(client.send(get(port)).await, Err(HttpsError::TimedOut));
}

#[tokio::test]
async fn an_untrusted_certificate_and_plain_http_are_refused() {
    let directory = tempfile::tempdir().expect("dir");
    let pair = certificates::certificate(directory.path(), "localhost");
    let other = tempfile::tempdir().expect("dir");
    let stranger = certificates::certificate(other.path(), "localhost");
    let port = server(&pair.chain, &pair.key, Some(reply("200 OK", "{}"))).await;
    let client = HttpsClient::new(&trusting(&stranger.chain), LIMITS);
    assert!(matches!(
        client.send(get(port)).await,
        Err(HttpsError::Failed(_))
    ));
    let plain = hyper::Request::get(format!("http://localhost:{port}/"))
        .body(Full::new(Bytes::new()))
        .expect("request");
    assert!(matches!(
        client.send(plain).await,
        Err(HttpsError::Failed(_))
    ));
}
