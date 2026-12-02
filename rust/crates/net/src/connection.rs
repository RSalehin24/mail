//! One inbound SMTP connection: moves bytes between the socket and the session, carries out
//! its steps and enforces the time limits.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use mailadmin_smtp::{Reply, Session, Step};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};

use crate::{Delivery, Incoming, TlsSource};

const READ_BUFFER: usize = 8 * 1024;

/// How long a client may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Silence required before the greeting; a client that talks first is turned away.
    pub greeting_delay: Duration,
    /// For a whole command to arrive, however slowly the bytes come.
    pub command: Duration,
    /// For a whole message to arrive.
    pub data: Duration,
    /// For the whole connection, whatever it is doing: nobody keeps a slot for ever.
    pub session: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            greeting_delay: Duration::from_secs(1),
            command: Duration::from_secs(5 * 60),
            data: Duration::from_secs(10 * 60),
            session: Duration::from_secs(30 * 60),
        }
    }
}

enum Outcome {
    Upgrade,
    Closed,
}

pub(crate) struct Connection<'a, D: Delivery> {
    pub(crate) session: Session,
    pub(crate) delivery: &'a D,
    pub(crate) timeouts: Timeouts,
    pub(crate) peer: IpAddr,
    message: Option<D::Message>,
    deadline: Instant,
    closes_at: Instant,
}

impl<'a, D: Delivery> Connection<'a, D> {
    pub(crate) fn new(
        session: Session,
        delivery: &'a D,
        (timeouts, peer): (Timeouts, IpAddr),
    ) -> Self {
        Self {
            session,
            delivery,
            timeouts,
            peer,
            message: None,
            deadline: Instant::now() + timeouts.command,
            closes_at: Instant::now() + timeouts.session,
        }
    }

    /// Runs the whole connection, switching to TLS when the client asks.
    pub(crate) async fn serve(
        mut self,
        mut socket: TcpStream,
        tls: Option<&TlsSource>,
    ) -> io::Result<()> {
        if talks_first(&mut socket, self.timeouts.greeting_delay).await? {
            let reply = Reply::new(554, "5.5.1 wait for the greeting");
            return send(&mut socket, &reply, self.timeouts.command).await;
        }
        let (Outcome::Upgrade, Some(tls)) = (self.converse(&mut socket).await?, tls) else {
            return Ok(());
        };
        let handshake = tls.acceptor().accept(socket);
        let mut encrypted = timeout(self.timeouts.command, handshake).await??;
        self.session.tls_started();
        self.deadline = Instant::now() + self.timeouts.command;
        self.converse(&mut encrypted).await?;
        // A peer that stopped reading must not hold the slot while we say goodbye.
        timeout(self.timeouts.command, encrypted.shutdown()).await?
    }

    async fn converse<S>(&mut self, stream: &mut S) -> io::Result<Outcome>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let mut buffer = vec![0_u8; READ_BUFFER];
        loop {
            while let Some(step) = self.session.next_step() {
                if let Some(outcome) = self.carry_out(stream, step).await? {
                    return Ok(outcome);
                }
            }
            let deadline = self.deadline.min(self.closes_at);
            // A deadline already passed must not be beaten by bytes already waiting.
            let waited = if Instant::now() < deadline {
                timeout_at(deadline, stream.read(&mut buffer)).await.ok()
            } else {
                None
            };
            let Some(read) = waited else {
                let reply = Reply::new(421, "4.4.2 timeout, closing");
                send(stream, &reply, self.timeouts.command).await?;
                return Ok(Outcome::Closed);
            };
            let Some(bytes) = buffer.get(..read?).filter(|bytes| !bytes.is_empty()) else {
                return Ok(Outcome::Closed);
            };
            self.session.input(bytes);
        }
    }

    async fn carry_out<S>(&mut self, stream: &mut S, step: Step) -> io::Result<Option<Outcome>>
    where
        S: AsyncWrite + Unpin,
    {
        match step {
            Step::Send(reply) => {
                send(stream, &reply, self.timeouts.command).await?;
                self.deadline = Instant::now() + self.timeouts.command;
            }
            Step::CheckRecipient(address) => {
                let outcome = self.delivery.recipient(&address).await;
                self.session.recipient_result(outcome);
            }
            Step::Authenticate(credentials) => {
                let outcome = self.delivery.authenticate(credentials, self.peer).await;
                self.session.authentication_result(outcome);
            }
            Step::Begin(envelope) => {
                self.message = Some(self.delivery.begin(envelope, self.peer).await);
                self.deadline = Instant::now() + self.timeouts.data;
            }
            Step::Data(data) => {
                if let Some(message) = &mut self.message {
                    message.write(data).await;
                }
            }
            Step::End => self.finish_message().await,
            Step::Abort => self.message = None,
            Step::StartTls => return Ok(Some(Outcome::Upgrade)),
            Step::Close => return Ok(Some(Outcome::Closed)),
        }
        Ok(None)
    }

    async fn finish_message(&mut self) {
        let reply = match self.message.take() {
            Some(message) => message.finish().await,
            None => Reply::new(451, "4.3.0 message was not stored"),
        };
        self.session.delivery_result(reply);
    }
}

/// A client that stops reading must not hold the connection open.
async fn send<S>(stream: &mut S, reply: &Reply, limit: Duration) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let write = async {
        stream.write_all(&reply.to_wire()).await?;
        stream.flush().await
    };
    timeout(limit, write).await?
}

/// Whether the client sends anything (or hangs up) before it has been greeted.
async fn talks_first(socket: &mut TcpStream, wait: Duration) -> io::Result<bool> {
    let mut first = [0_u8; 1];
    match timeout(wait, socket.peek(&mut first)).await {
        Err(_) => Ok(false),
        Ok(received) => received.map(|_| true),
    }
}
