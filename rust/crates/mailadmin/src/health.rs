//! Test-mode stub (stage R0): a tiny HTTP responder for `GET /api/health`.
//!
//! The real HTTP server arrives in stage R5; this stub lets the test harness and the browser
//! fixtures check that the binary starts, binds and answers, without any extra dependency.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

const MAX_REQUEST_BYTES: usize = 4096;
const MAX_CONNECTIONS: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
const HEALTH_BODY: &str = r#"{"status":"ok"}"#;
const HEAD_END: &[u8] = b"\r\n\r\n";

/// Test mode must never listen beyond this machine.
pub fn loopback_address(text: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = text
        .parse()
        .map_err(|_| format!("not an ip:port address: {text}"))?;
    if address.ip().is_loopback() {
        Ok(address)
    } else {
        Err(format!("test mode listens on loopback only, not {address}"))
    }
}

/// Accepts connections forever, at most `MAX_CONNECTIONS` at a time.
pub async fn serve(listener: TcpListener) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    // The semaphore is never closed, so this loop only ends with the process.
    while let Ok(permit) = Arc::clone(&permits).acquire_owned().await {
        match listener.accept().await {
            Ok((stream, _peer)) => {
                tokio::spawn(async move {
                    // A broken or slow client only ends its own connection.
                    let _ = tokio::time::timeout(REQUEST_TIMEOUT, handle(stream)).await;
                    drop(permit);
                });
            }
            Err(error) => {
                // For example: out of file descriptors. Wait and keep serving.
                eprintln!("accept failed: {error}");
                tokio::time::sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

async fn handle(mut stream: TcpStream) -> io::Result<()> {
    let head = read_request_head(&mut stream).await?;
    let response = response_for(head.as_deref());
    stream.write_all(&response).await?;
    stream.shutdown().await
}

/// The complete request head, or `None` if it is unterminated or over the limit.
async fn read_request_head(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut buffer = Vec::with_capacity(512);
    let mut chunk = [0_u8; 512];
    loop {
        if let Some(end) = buffer
            .windows(HEAD_END.len())
            .position(|window| window == HEAD_END)
        {
            let head = buffer
                .get(..end)
                .filter(|_| end + HEAD_END.len() <= MAX_REQUEST_BYTES);
            return Ok(head.map(|bytes| String::from_utf8_lossy(bytes).into_owned()));
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 || buffer.len() >= MAX_REQUEST_BYTES {
            return Ok(None);
        }
        buffer.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
}

/// Builds the full HTTP response for a request head (`None` for a malformed request).
pub fn response_for(head: Option<&str>) -> Vec<u8> {
    let (status, body) = match head.map(|head| head.lines().next().unwrap_or_default()) {
        Some("GET /api/health HTTP/1.1" | "GET /api/health HTTP/1.0") => ("200 OK", HEALTH_BODY),
        Some(_) => ("404 Not Found", r#"{"error":"not_found"}"#),
        None => ("400 Bad Request", r#"{"error":"invalid_request"}"#),
    };
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).expect("utf8")
    }

    async fn start() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(serve(listener));
        address
    }

    async fn exchange(address: SocketAddr, request: &[u8]) -> String {
        let mut client = TcpStream::connect(address).await.expect("connect");
        client.write_all(request).await.expect("write");
        client.shutdown().await.expect("half close");
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).await.expect("read");
        text(reply)
    }

    const REQUEST: &[u8] = b"GET /api/health HTTP/1.1\r\nHost: test\r\n\r\n";

    #[test]
    fn health_request_gets_ok_json() {
        let response = text(response_for(Some("GET /api/health HTTP/1.1\r\nHost: x")));
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.ends_with(HEALTH_BODY));
        assert!(response.contains(&format!("Content-Length: {}", HEALTH_BODY.len())));
    }

    #[test]
    fn other_paths_and_methods_get_404() {
        for head in ["GET /other HTTP/1.1", "POST /api/health HTTP/1.1", ""] {
            let reply = text(response_for(Some(head)));
            assert!(reply.starts_with("HTTP/1.1 404 Not Found\r\n"), "{head:?}");
        }
    }

    #[test]
    fn only_loopback_addresses_are_accepted() {
        assert!(loopback_address("127.0.0.1:0").is_ok());
        assert!(loopback_address("[::1]:80").is_ok());
        for value in [
            "0.0.0.0:0",
            "[::]:0",
            "192.0.2.1:1",
            "localhost:1",
            "nonsense",
        ] {
            assert!(loopback_address(value).is_err(), "{value}");
        }
    }

    #[tokio::test]
    async fn answers_over_a_real_socket() {
        let reply = exchange(start().await, REQUEST).await;
        assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
        assert!(reply.ends_with(HEALTH_BODY));
    }

    #[tokio::test]
    async fn unterminated_and_oversized_heads_get_400() {
        let address = start().await;
        let unterminated = exchange(address, b"GET /api/health HTTP/1.1").await;
        assert!(unterminated.starts_with("HTTP/1.1 400"), "{unterminated}");
        let long = format!(
            "GET /api/health HTTP/1.1\r\nX: {}\r\n\r\n",
            "a".repeat(4080)
        );
        let oversized = exchange(address, long.as_bytes()).await;
        assert!(oversized.starts_with("HTTP/1.1 400"), "{oversized}");
    }

    #[tokio::test]
    async fn a_client_that_sends_garbage_does_not_stop_the_server() {
        let address = start().await;
        let mut garbage = TcpStream::connect(address).await.expect("connect");
        garbage
            .write_all(&[0xff, 0xfe, 0x00, 0x01])
            .await
            .expect("write");
        drop(garbage);
        assert!(
            exchange(address, REQUEST)
                .await
                .starts_with("HTTP/1.1 200 OK")
        );
    }

    #[tokio::test]
    async fn connections_beyond_the_limit_wait_for_a_free_slot() {
        let address = start().await;
        let mut idle = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            idle.push(TcpStream::connect(address).await.expect("connect"));
        }
        let wait = Duration::from_millis(300);
        let blocked = tokio::time::timeout(wait, exchange(address, REQUEST)).await;
        assert!(blocked.is_err(), "served beyond the connection limit");
        idle.clear();
        assert!(
            exchange(address, REQUEST)
                .await
                .starts_with("HTTP/1.1 200 OK")
        );
    }
}
