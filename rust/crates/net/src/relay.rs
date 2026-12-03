//! The client that hands outbound mail to the relay (Brevo): SMTP on 587, `STARTTLS` always,
//! a verified certificate, `AUTH PLAIN` (03-PROTOCOLS section 3).
//!
//! One connection carries a batch of messages, one at a time. Whatever goes wrong with the
//! connection itself is an `Err`; what the relay says about each recipient is an `Outcome`.

use std::sync::Arc;
use std::time::Duration;

use mailadmin_core::{Address, Secret, encode_base64};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// Longest reply line read; longer ones end the connection.
const LONGEST_LINE: u64 = 4096;
/// Most lines in one reply.
const MOST_LINES: usize = 100;
/// Bytes of the message written at once.
const CHUNK: usize = 64 * 1024;

/// How long each step may take (03 section 3: 15 s, 30 s, 2 min).
#[derive(Debug, Clone, Copy)]
pub struct RelayTimeouts {
    /// Opening the TCP connection.
    pub connect: Duration,
    /// Each reply, and the TLS handshake.
    pub reply: Duration,
    /// Sending the message and the reply to its end.
    pub data: Duration,
}

impl Default for RelayTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(15),
            reply: Duration::from_secs(30),
            data: Duration::from_secs(120),
        }
    }
}

/// Where the relay is and how to sign in.
#[derive(Debug, Clone)]
pub struct RelaySettings {
    /// Host name, also the name its certificate must carry.
    pub host: String,
    /// Usually 587.
    pub port: u16,
    /// The name this server gives in `EHLO`.
    pub hello: String,
    /// The relay account.
    pub username: String,
    /// Its SMTP key.
    pub password: Secret<String>,
    /// Which certificates are trusted: `trusted_roots` in production.
    pub tls: Arc<ClientConfig>,
    /// Step limits.
    pub timeouts: RelayTimeouts,
}

/// The public web roots (Mozilla's list), TLS 1.2 and 1.3.
pub fn trusted_roots() -> Result<Arc<ClientConfig>, rustls::Error> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Why the connection could not be used. Every recipient on it is tried again later.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// Reading or writing failed, or the relay closed the connection.
    #[error("connection failed: {0}")]
    Io(#[from] std::io::Error),
    /// A step took longer than its limit.
    #[error("the relay did not answer in time")]
    Timeout,
    /// The relay does not offer `STARTTLS`; nothing is sent in the clear.
    #[error("the relay does not offer STARTTLS")]
    NoStartTls,
    /// The relay sent bytes before the TLS handshake, which could be injected.
    #[error("the relay sent data before the TLS handshake")]
    Injected,
    /// The relay's name or certificate was refused.
    #[error("TLS failed: {0}")]
    Tls(String),
    /// The relay does not offer `AUTH PLAIN`.
    #[error("the relay does not offer AUTH PLAIN")]
    NoAuthPlain,
    /// The relay refused a step of the session (greeting, `EHLO`, `AUTH`, ...).
    #[error("the relay refused: {0}")]
    Refused(String),
    /// The reply could not be read as SMTP.
    #[error("the relay sent a malformed reply")]
    Malformed,
}

/// What the relay said about one recipient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted for delivery.
    Sent,
    /// A temporary failure (`4xx`): try again later.
    Retry(String),
    /// A permanent failure (`5xx`): bounce.
    Refused(String),
}

/// One message and its envelope.
#[derive(Debug, Clone, Copy)]
pub struct Envelope<'a> {
    /// The envelope sender; `None` is the null sender.
    pub sender: Option<&'a Address>,
    /// The recipients, in order; the outcomes come back in the same order.
    pub recipients: &'a [Address],
    /// The message, lines ending in CR LF.
    pub message: &'a [u8],
}

/// A signed-in session with the relay.
#[derive(Debug)]
pub struct RelayConnection {
    conversation: Conversation<tokio_rustls::client::TlsStream<TcpStream>>,
    timeouts: RelayTimeouts,
    /// Messages whose sender (`MAIL FROM`) the relay refused for good.
    senders_refused: usize,
}

impl RelayConnection {
    /// Connects, switches to TLS and signs in.
    pub async fn open(settings: &RelaySettings) -> Result<Self, RelayError> {
        let timeouts = settings.timeouts;
        let address = (settings.host.as_str(), settings.port);
        let tcp = within(timeouts.connect, TcpStream::connect(address)).await??;
        let mut plain = Conversation::new(tcp, timeouts.reply);
        plain.reply().await?.require(220)?;
        let hello = format!("EHLO {}", settings.hello);
        let offered = plain.command(&hello).await?.required(250)?;
        if !offers(&offered, "STARTTLS") {
            return Err(RelayError::NoStartTls);
        }
        plain.command("STARTTLS").await?.require(220)?;
        let tcp = plain.into_stream()?;
        let name = ServerName::try_from(settings.host.clone())
            .map_err(|error| RelayError::Tls(error.to_string()))?;
        let connector = TlsConnector::from(Arc::clone(&settings.tls));
        let tls = within(timeouts.reply, connector.connect(name, tcp))
            .await?
            .map_err(|error| RelayError::Tls(error.to_string()))?;
        let mut conversation = Conversation::new(tls, timeouts.reply);
        let offered = conversation.command(&hello).await?.required(250)?;
        if !offers_auth_plain(&offered) {
            return Err(RelayError::NoAuthPlain);
        }
        let token = plain_token(&settings.username, &settings.password);
        conversation.command(&token).await?.require(235)?;
        Ok(Self {
            conversation,
            timeouts,
            senders_refused: 0,
        })
    }

    /// Hands one message over. Returns one outcome per recipient, in order.
    pub async fn send(&mut self, envelope: Envelope<'_>) -> Result<Vec<Outcome>, RelayError> {
        let sender = envelope.sender.map_or("", Address::as_str);
        let reply = self
            .conversation
            .command(&format!("MAIL FROM:<{sender}>"))
            .await?;
        if !reply.is_positive() {
            let outcome = reply.outcome();
            if matches!(outcome, Outcome::Refused(_)) {
                self.senders_refused += 1;
            }
            self.reset().await?;
            return Ok(vec![outcome; envelope.recipients.len()]);
        }
        let mut outcomes = Vec::with_capacity(envelope.recipients.len());
        for recipient in envelope.recipients {
            let command = format!("RCPT TO:<{}>", recipient.as_str());
            outcomes.push(self.conversation.command(&command).await?.outcome());
        }
        if !outcomes.contains(&Outcome::Sent) {
            self.reset().await?;
            return Ok(outcomes);
        }
        let ending = self.data(envelope.message).await?;
        if !ending.is_positive() {
            let failed = ending.outcome();
            for outcome in outcomes
                .iter_mut()
                .filter(|outcome| **outcome == Outcome::Sent)
            {
                *outcome = failed.clone();
            }
        }
        Ok(outcomes)
    }

    /// `DATA`, the message, and the reply to its end.
    async fn data(&mut self, message: &[u8]) -> Result<Reply, RelayError> {
        let reply = self.conversation.command("DATA").await?;
        if reply.code != 354 {
            // Some relays keep the envelope after a refused DATA; clear it for the next one.
            self.reset().await?;
            return Ok(reply);
        }
        // A reply before the message is out would be taken for the reply to its end.
        if self.conversation.has_waiting_bytes() {
            return Err(RelayError::Malformed);
        }
        let written = self.conversation.write_message(message);
        within(self.timeouts.data, written).await??;
        within(self.timeouts.data, self.conversation.read_reply()).await?
    }

    /// Clears the envelope after a message that was not sent.
    async fn reset(&mut self) -> Result<(), RelayError> {
        self.conversation.command("RSET").await?.require(250)
    }

    /// How many messages on this connection had their sender refused for good (`5xx` to
    /// `MAIL FROM`), which the monitors count apart from refused recipients.
    #[must_use]
    pub const fn senders_refused(&self) -> usize {
        self.senders_refused
    }

    /// Says goodbye; the batch is over whatever the relay answers.
    pub async fn close(mut self) {
        let _ = self.conversation.command("QUIT").await;
    }
}

/// `AUTH PLAIN` with the credentials in the initial response (RFC 4616).
fn plain_token(username: &str, password: &Secret<String>) -> String {
    let mut credentials = vec![0];
    credentials.extend_from_slice(username.as_bytes());
    credentials.push(0);
    credentials.extend_from_slice(password.expose().as_bytes());
    format!(
        "AUTH PLAIN {}",
        String::from_utf8_lossy(&encode_base64(&credentials))
    )
}

/// Whether an `EHLO` reply names the extension.
fn offers(reply: &Reply, extension: &str) -> bool {
    reply.lines.iter().skip(1).any(|line| {
        line.split_ascii_whitespace()
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case(extension))
    })
}

fn offers_auth_plain(reply: &Reply) -> bool {
    reply.lines.iter().skip(1).any(|line| {
        let mut words = line.split_ascii_whitespace();
        words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("AUTH"))
            && words.any(|word| word.eq_ignore_ascii_case("PLAIN"))
    })
}

async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Result<T, RelayError> {
    timeout(limit, work).await.map_err(|_| RelayError::Timeout)
}

/// One SMTP reply: its code and the text of each line.
#[derive(Debug)]
struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    /// `2xx`: done.
    fn is_positive(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// Exactly the expected reply, or the session cannot go on.
    fn required(self, code: u16) -> Result<Self, RelayError> {
        if self.code == code {
            Ok(self)
        } else {
            Err(RelayError::Refused(self.text()))
        }
    }

    fn require(self, code: u16) -> Result<(), RelayError> {
        self.required(code).map(drop)
    }

    fn text(&self) -> String {
        format!("{} {}", self.code, self.lines.join(" "))
    }

    fn outcome(&self) -> Outcome {
        match self.code {
            200..=299 => Outcome::Sent,
            // Out of sequence says nothing about the recipient; try again.
            503 => Outcome::Retry(self.text()),
            500..=599 => Outcome::Refused(self.text()),
            _ => Outcome::Retry(self.text()),
        }
    }
}

/// Commands and replies over one stream.
#[derive(Debug)]
struct Conversation<S> {
    stream: BufReader<S>,
    reply_limit: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Conversation<S> {
    fn new(stream: S, reply_limit: Duration) -> Self {
        Self {
            stream: BufReader::new(stream),
            reply_limit,
        }
    }

    async fn command(&mut self, line: &str) -> Result<Reply, RelayError> {
        let mut bytes = line.as_bytes().to_vec();
        bytes.extend_from_slice(b"\r\n");
        within(self.reply_limit, self.stream.get_mut().write_all(&bytes)).await??;
        self.reply().await
    }

    async fn reply(&mut self) -> Result<Reply, RelayError> {
        within(self.reply_limit, self.read_reply()).await?
    }

    /// Reads lines up to the one without `-` after the code (RFC 5321 section 4.2).
    async fn read_reply(&mut self) -> Result<Reply, RelayError> {
        let mut lines = Vec::new();
        let mut first_code = None;
        loop {
            let line = self.read_line().await?;
            let (code, more, text) = split_reply_line(&line).ok_or(RelayError::Malformed)?;
            // Every line of one reply carries the same code (RFC 5321 section 4.2.1).
            if lines.len() >= MOST_LINES || *first_code.get_or_insert(code) != code {
                return Err(RelayError::Malformed);
            }
            lines.push(text);
            if !more {
                return Ok(Reply { code, lines });
            }
        }
    }

    async fn read_line(&mut self) -> Result<Vec<u8>, RelayError> {
        let mut line = Vec::new();
        (&mut self.stream)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut line)
            .await?;
        if line.last() != Some(&b'\n') {
            return Err(if line.is_empty() {
                RelayError::Io(std::io::ErrorKind::UnexpectedEof.into())
            } else {
                RelayError::Malformed
            });
        }
        Ok(line)
    }

    /// The message with each line that starts with a dot given a second one, then the
    /// closing dot (RFC 5321 section 4.5.2).
    async fn write_message(&mut self, message: &[u8]) -> Result<(), RelayError> {
        let mut chunk = Vec::with_capacity(CHUNK + 2);
        for line in message.split_inclusive(|&byte| byte == b'\n') {
            if line.first() == Some(&b'.') {
                chunk.push(b'.');
            }
            chunk.extend_from_slice(line);
            if chunk.len() >= CHUNK {
                self.stream.get_mut().write_all(&chunk).await?;
                chunk.clear();
            }
        }
        if !message.is_empty() && !message.ends_with(b"\r\n") {
            chunk.extend_from_slice(b"\r\n");
        }
        chunk.extend_from_slice(b".\r\n");
        self.stream.get_mut().write_all(&chunk).await?;
        self.stream.get_mut().flush().await?;
        Ok(())
    }

    /// Whether the relay has sent something nobody asked for yet.
    fn has_waiting_bytes(&self) -> bool {
        !self.stream.buffer().is_empty()
    }

    /// The stream, for the TLS handshake. Anything already received would be read as if it
    /// had come over TLS, so it is refused (the `STARTTLS` injection of CVE-2011-0411).
    fn into_stream(self) -> Result<S, RelayError> {
        if self.has_waiting_bytes() {
            Err(RelayError::Injected)
        } else {
            Ok(self.stream.into_inner())
        }
    }
}

/// `250-text` into (250, more lines follow, "text").
fn split_reply_line(line: &[u8]) -> Option<(u16, bool, String)> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let digits = line.get(..3)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let code: u16 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    let (more, text) = match line.get(3) {
        None => (false, &b""[..]),
        Some(b' ') => (false, line.get(4..)?),
        Some(b'-') => (true, line.get(4..)?),
        Some(_) => return None,
    };
    Some((code, more, String::from_utf8_lossy(text).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_lines() {
        assert_eq!(
            split_reply_line(b"250-PIPELINING\r\n"),
            Some((250, true, "PIPELINING".to_owned()))
        );
        assert_eq!(
            split_reply_line(b"250 ok\r\n"),
            Some((250, false, "ok".to_owned()))
        );
        assert_eq!(
            split_reply_line(b"220\r\n"),
            Some((220, false, String::new()))
        );
        assert_eq!(split_reply_line(b"25x ok\r\n"), None);
        assert_eq!(split_reply_line(b"250_ok\r\n"), None);
        assert_eq!(split_reply_line(b"250 ok"), None);
    }

    #[test]
    fn the_plain_token_carries_both_names_and_hides_nothing_else() {
        let token = plain_token("user@example.com", &Secret::new("key".to_owned()));
        assert_eq!(token, "AUTH PLAIN AHVzZXJAZXhhbXBsZS5jb20Aa2V5");
    }

    #[test]
    fn outcomes_by_code() {
        let reply = |code| Reply {
            code,
            lines: vec!["text".to_owned()],
        };
        assert_eq!(reply(250).outcome(), Outcome::Sent);
        assert_eq!(reply(451).outcome(), Outcome::Retry("451 text".to_owned()));
        assert_eq!(
            reply(550).outcome(),
            Outcome::Refused("550 text".to_owned())
        );
        assert_eq!(reply(354).outcome(), Outcome::Retry("354 text".to_owned()));
        assert_eq!(reply(503).outcome(), Outcome::Retry("503 text".to_owned()));
    }

    #[test]
    fn extensions_are_read_from_the_ehlo_reply() {
        let reply = Reply {
            code: 250,
            lines: vec![
                "relay.example STARTTLS".to_owned(),
                "8BITMIME".to_owned(),
                "AUTH LOGIN PLAIN".to_owned(),
            ],
        };
        assert!(!offers(&reply, "STARTTLS"));
        assert!(offers(&reply, "8bitmime"));
        assert!(offers_auth_plain(&reply));
    }
}
