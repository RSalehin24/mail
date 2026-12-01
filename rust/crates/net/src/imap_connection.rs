//! One IMAP connection: framing by `imap-next`, commands run by the session off the async
//! workers, and the limits on how long and how much a client may take.

use std::io;
use std::net::IpAddr;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imap_next::imap_types::auth::{AuthMechanism, AuthenticateData};
use imap_next::imap_types::command::Command;
use imap_next::imap_types::core::{Tag, Text};
use imap_next::imap_types::response::{
    Bye, CommandContinuationRequest, Response, Status, StatusBody, StatusKind, Tagged,
};
use imap_next::server::{Error, Event, Options, ResponseHandle, Server};
use imap_next::types::CommandAuthenticate;
use imap_next::{Interrupt, Io, State};
use mailadmin_imap::{
    Action, Context, Expecting, Job, LARGEST_MESSAGE, Login, Scanned, Scanner, Session,
};
use mailadmin_store::Store;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, interval_at, timeout, timeout_at};

use crate::Changes;
use crate::imap_accounts::{Refusal, Session as SignedIn, SignIn};

const READ_BUFFER: usize = 8 * 1024;
const WRITE_PIECE: usize = 64 * 1024;
/// A client that has not signed in may not send more than this in one command.
const BEFORE_SIGN_IN: u64 = 8 * 1024;
const MOST_ERRORS: usize = 10;
const MIB: u64 = 1024 * 1024;
/// Message data of large uploads and replies held at once by all connections together, in
/// MiB; each unit costs a few times its size while it is being handled.
pub(crate) const BUDGET_MIB: u32 = 32;
/// Smaller amounts are not counted.
const UNCOUNTED: u64 = 256 * 1024;
/// A command or reply above this leaves large buffers behind in the framing library.
const LEAVES_BUFFERS: u64 = MIB;
/// The slowest transfer allowed once a size is known.
const SLOWEST_BYTES_PER_SECOND: u64 = 16 * 1024;
/// RFC 2177: say something now and then so that nothing in between gives the connection up.
const STILL_HERE: Duration = Duration::from_secs(29 * 60);

/// How long a client may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImapTimeouts {
    /// To sign in, from connecting.
    pub sign_in: Duration,
    /// Silence of a signed-in client outside `IDLE`.
    pub quiet: Duration,
    /// Length of one `IDLE`.
    pub idle: Duration,
    /// For the client to take (or send) a piece of data.
    pub write: Duration,
}

impl Default for ImapTimeouts {
    fn default() -> Self {
        Self {
            sign_in: Duration::from_secs(2 * 60),
            quiet: Duration::from_secs(30 * 60),
            idle: Duration::from_secs(60 * 60),
            write: Duration::from_secs(60),
        }
    }
}

/// What every connection of a listener shares.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) store: Arc<Mutex<Store>>,
    pub(crate) sign_in: SignIn,
    pub(crate) changes: Changes,
    pub(crate) timeouts: ImapTimeouts,
    pub(crate) budget: Arc<Semaphore>,
}

type Flow = io::Result<ControlFlow<()>>;

const CONTINUE: Flow = Ok(ControlFlow::Continue(()));
const STOP: Flow = Ok(ControlFlow::Break(()));

/// A large command being received: its share of the budget and the time it has left.
struct Upload {
    _share: OwnedSemaphorePermit,
    until: Instant,
}

/// What has been read and not yet understood.
struct Inbound {
    scanner: Scanner,
    /// Read from the socket and not yet given to the framing.
    held: Vec<u8>,
    upload: Option<Upload>,
    /// Size of the last complete command.
    command_size: u64,
}

pub(crate) struct Connection<S> {
    stream: S,
    server: Server,
    session: Session,
    shared: Arc<Shared>,
    peer: IpAddr,
    stopping: watch::Receiver<bool>,
    signed_in: Option<SignedIn>,
    /// The tag of an `AUTHENTICATE` waiting for its data.
    authenticating: Option<Tag<'static>>,
    idling: bool,
    inbound: Inbound,
    /// Bytes sent for the current command.
    sent: u64,
    connected: Instant,
    errors: usize,
}

fn unix_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    i64::try_from(since.map_or(0, |elapsed| elapsed.as_secs())).unwrap_or(i64::MAX)
}

/// The units of the budget that `bytes` of message data take.
fn units(bytes: u64) -> u32 {
    u32::try_from(bytes.div_ceil(MIB))
        .unwrap_or(BUDGET_MIB)
        .clamp(1, BUDGET_MIB)
}

fn transfer_time(bytes: u64) -> Duration {
    Duration::from_secs(bytes / SLOWEST_BYTES_PER_SECOND)
}

/// A tagged status with a fixed text.
fn status(tag: Tag<'static>, kind: StatusKind, text: &'static str) -> Status<'static> {
    Status::Tagged(Tagged {
        tag,
        body: StatusBody {
            kind,
            code: None,
            text: Text::unvalidated(text),
        },
    })
}

/// The tag a rejected command began with, if it began with one.
fn tag_of(command: &[u8]) -> Option<Tag<'static>> {
    let end = command.iter().position(|&byte| byte == b' ')?;
    let word = std::str::from_utf8(command.get(..end)?).ok()?;
    Tag::try_from(word.to_owned()).ok()
}

fn bye(text: &'static str) -> Response<'static> {
    Response::Status(Status::Bye(Bye {
        code: None,
        text: Text::unvalidated(text),
    }))
}

fn largest_literal() -> u32 {
    u32::try_from(LARGEST_MESSAGE).unwrap_or(u32::MAX)
}

fn server() -> Server {
    let mut options = Options::default();
    options.max_literal_size = largest_literal();
    options.max_command_size = largest_literal().saturating_add(128 * 1024);
    Server::new(options, Session::greeting())
}

/// A framing with empty buffers for a connection already greeted.
fn renewed_server() -> Server {
    let mut renewed = server();
    // Its greeting is produced and thrown away; after that it waits for input.
    for _ in 0..4 {
        if matches!(renewed.next(), Err(Interrupt::Io(Io::NeedMoreInput))) {
            break;
        }
    }
    renewed
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Connection<S> {
    pub(crate) fn new(
        stream: S,
        shared: Arc<Shared>,
        (peer, stopping): (IpAddr, watch::Receiver<bool>),
    ) -> Self {
        Self {
            stream,
            server: server(),
            session: Session::new(),
            shared,
            peer,
            stopping,
            signed_in: None,
            authenticating: None,
            idling: false,
            inbound: Inbound {
                scanner: Scanner::new(u64::from(largest_literal())),
                held: Vec::new(),
                upload: None,
                command_size: 0,
            },
            sent: 0,
            connected: Instant::now(),
            errors: 0,
        }
    }

    /// Serves the client until it leaves or must be sent away.
    pub(crate) async fn run(mut self) -> io::Result<()> {
        loop {
            let flow = match self.server.next() {
                Ok(event) => self.handle(event).await?,
                Err(Interrupt::Io(Io::Output(bytes))) => {
                    self.write(&bytes).await?;
                    ControlFlow::Continue(())
                }
                Err(Interrupt::Io(Io::NeedMoreInput)) => self.receive().await?,
                Err(Interrupt::Error(error)) => self.protocol_error(&error).await?,
            };
            if flow.is_break() {
                break;
            }
        }
        timeout(self.shared.timeouts.write, self.stream.shutdown()).await?
    }

    /// Sends bytes to a client that must keep taking them.
    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let step = self.shared.timeouts.write;
        let length = bytes.len() as u64;
        self.sent = self.sent.saturating_add(length);
        let all = async {
            for piece in bytes.chunks(WRITE_PIECE) {
                timeout(step, self.stream.write_all(piece)).await??;
            }
            timeout(step, self.stream.flush()).await?
        };
        timeout(step + transfer_time(length), all).await?
    }

    /// When to give up waiting for the next bytes. An upload must keep moving and finish in
    /// time, since it holds a share of the budget.
    fn deadline(&self) -> Instant {
        let timeouts = self.shared.timeouts;
        match (&self.signed_in, &self.inbound.upload) {
            (None, _) => self.connected + timeouts.sign_in,
            (Some(_), Some(upload)) => upload.until.min(Instant::now() + timeouts.write),
            (Some(_), None) => Instant::now() + timeouts.quiet,
        }
    }

    fn expecting(&self) -> Expecting {
        if self.authenticating.is_some() || self.idling {
            Expecting::Reply
        } else if self.signed_in.is_some() {
            Expecting::Command
        } else {
            Expecting::StrangersCommand
        }
    }

    /// A share of the budget for `bytes` of data, or `None` if none came free in time or the
    /// server is stopping.
    async fn share(&mut self, bytes: u64) -> Option<OwnedSemaphorePermit> {
        let budget = Arc::clone(&self.shared.budget);
        let wanted = budget.acquire_many_owned(units(bytes));
        tokio::select! {
            share = timeout(self.shared.timeouts.write, wanted) => share.ok()?.ok(),
            () = stopped(&mut self.stopping) => None,
        }
    }

    /// Gives the framing the next bytes, up to the end of one command, reading if needed.
    async fn receive(&mut self) -> Flow {
        if self.inbound.held.is_empty() && self.read().await?.is_break() {
            return STOP;
        }
        let expecting = self.expecting();
        let (used, scanned) = self.inbound.scanner.take(&self.inbound.held, expecting);
        self.server
            .enqueue_input(self.inbound.held.get(..used).unwrap_or_default());
        self.inbound.held.drain(..used);
        match scanned {
            Scanned::Refused => {
                self.farewell("command too long").await?;
                return STOP;
            }
            Scanned::Complete(size) => self.inbound.command_size = size,
            Scanned::More => {}
        }
        if self.signed_in.is_none() && self.inbound.scanner.pending() > BEFORE_SIGN_IN {
            self.farewell("command too long before signing in").await?;
            return STOP;
        }
        CONTINUE
    }

    /// Reads once into `held`.
    async fn read(&mut self) -> Flow {
        let coming = self.inbound.scanner.expected();
        if coming > MIB && self.inbound.upload.is_none() && self.signed_in.is_some() {
            // Not reading until there is room holds the client back.
            let Some(share) = self.share(coming).await else {
                self.farewell("server busy, try again").await?;
                return STOP;
            };
            let until = Instant::now() + self.shared.timeouts.write + transfer_time(coming);
            self.inbound.upload = Some(Upload {
                _share: share,
                until,
            });
        }
        let deadline = self.deadline();
        let mut buffer = vec![0_u8; READ_BUFFER];
        // A deadline already passed must not be beaten by bytes already waiting.
        let read = if Instant::now() < deadline {
            tokio::select! {
                read = timeout_at(deadline, self.stream.read(&mut buffer)) => read.ok(),
                () = stopped(&mut self.stopping) => {
                    self.farewell("server shutting down").await?;
                    return STOP;
                }
            }
        } else {
            None
        };
        let Some(read) = read else {
            self.farewell("timeout").await?;
            return STOP;
        };
        buffer.truncate(read?);
        if buffer.is_empty() {
            return STOP;
        }
        self.inbound.held = buffer;
        CONTINUE
    }

    async fn protocol_error(&mut self, error: &Error) -> Flow {
        self.errors += 1;
        self.inbound.upload = None;
        if self.errors > MOST_ERRORS || matches!(error, Error::CommandTooLong { .. }) {
            self.farewell("too many errors").await?;
            return STOP;
        }
        // Data an AUTHENTICATE could not use ends that command.
        if let Some(tag) = self.authenticating.take() {
            let refused = status(tag, StatusKind::Bad, "authentication data not understood");
            return self.finish_authentication(refused).await;
        }
        let discarded = match error {
            Error::MalformedMessage { discarded_bytes }
            | Error::ExpectedCrlfGotLf { discarded_bytes } => discarded_bytes.declassify(),
            // A rejected literal has had its tagged answer from the framing already.
            Error::LiteralTooLong { .. } | Error::CommandTooLong { .. } => return CONTINUE,
        };
        let body = StatusBody {
            kind: StatusKind::Bad,
            code: None,
            text: Text::unvalidated("command not understood"),
        };
        // A client waits for the reply to its tag, so use it whenever it can be read.
        let refusal = match tag_of(discarded) {
            Some(tag) => Status::Tagged(Tagged { tag, body }),
            None => Status::Untagged(body),
        };
        self.send(vec![Response::Status(refusal)]).await?;
        // A refused command may have been large too.
        self.forget_large_buffers();
        CONTINUE
    }

    async fn handle(&mut self, event: Event) -> Flow {
        match event {
            Event::CommandReceived { command } => {
                self.sent = 0;
                let flow = self.command(command).await?;
                self.forget_large_buffers();
                Ok(flow)
            }
            Event::CommandAuthenticateReceived {
                command_authenticate,
            } => self.authenticate(command_authenticate).await,
            Event::AuthenticateDataReceived { authenticate_data } => {
                self.authentication_data(authenticate_data).await
            }
            Event::IdleCommandReceived { tag } => self.idle(tag).await,
            Event::GreetingSent { .. } | Event::ResponseSent { .. } | Event::IdleDoneReceived => {
                CONTINUE
            }
        }
    }

    /// The framing keeps the capacity of its largest message; after a large one it is
    /// replaced. It holds nothing else, because it is fed one command at a time.
    fn forget_large_buffers(&mut self) {
        self.inbound.upload = None;
        if self.inbound.command_size.max(self.sent) > LEAVES_BUFFERS {
            self.server = renewed_server();
            self.inbound.command_size = 0;
        }
    }

    fn enqueue(&mut self, response: Response<'static>) -> ResponseHandle {
        match response {
            Response::Data(data) => self.server.enqueue_data(data),
            Response::Status(status) => self.server.enqueue_status(status),
            Response::CommandContinuationRequest(request) => {
                self.server.enqueue_continuation_request(request)
            }
        }
    }

    /// Sends the responses before anything more is produced, so replies never pile up.
    async fn send(&mut self, responses: Vec<Response<'static>>) -> io::Result<()> {
        let mut last = None;
        for response in responses {
            last = Some(self.enqueue(response));
        }
        match last {
            Some(last) => self.flush(last).await,
            None => Ok(()),
        }
    }

    async fn flush(&mut self, last: ResponseHandle) -> io::Result<()> {
        loop {
            match self.server.next() {
                Err(Interrupt::Io(Io::Output(bytes))) => self.write(&bytes).await?,
                Ok(Event::ResponseSent { handle, .. }) if handle == last => return Ok(()),
                Ok(Event::ResponseSent { .. } | Event::GreetingSent { .. }) => {}
                Err(Interrupt::Io(Io::NeedMoreInput)) => return Ok(()),
                // The framing holds one command at a time, so nothing else can arrive here.
                Ok(_) | Err(Interrupt::Error(_)) => {
                    return Err(io::Error::other("unexpected input while replying"));
                }
            }
        }
    }

    async fn farewell(&mut self, text: &'static str) -> io::Result<()> {
        self.send(vec![bye(text)]).await
    }

    /// Runs `work` with the session and the store, away from the async workers.
    async fn with_store<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut Session, &mut Store) -> T + Send + 'static,
    ) -> io::Result<T> {
        let mut session = std::mem::take(&mut self.session);
        let store = Arc::clone(&self.shared.store);
        let (session, outcome) = spawn_blocking(move || {
            // The store's transactions keep it consistent if a holder panicked.
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let outcome = work(&mut session, &mut store);
            (session, outcome)
        })
        .await
        .map_err(io::Error::other)?;
        self.session = session;
        Ok(outcome)
    }

    fn announce_changes(&mut self) {
        if self.session.take_changed() {
            self.shared.changes.announce();
        }
    }

    async fn command(&mut self, command: Command<'static>) -> Flow {
        let action = match self.session.command_offline(command) {
            Ok(action) => action,
            Err(command) => {
                let now = unix_time();
                self.with_store(move |session, store| {
                    session.command(*command, Context { store, now })
                })
                .await?
            }
        };
        match action {
            Action::Respond(responses) => {
                self.announce_changes();
                self.send(responses).await?;
            }
            Action::Stream(job) => return self.stream(job).await,
            Action::Logout(responses) => {
                self.send(responses).await?;
                return STOP;
            }
            Action::Authenticate(login) => {
                let response = self.sign_in(login).await;
                self.send(vec![response]).await?;
            }
        }
        CONTINUE
    }

    /// Does a job piece by piece, releasing the store while each piece is sent.
    async fn stream(&mut self, mut job: Job) -> Flow {
        loop {
            let (load, returned) = self
                .with_store(move |session, store| (session.next_load(&job, store), job))
                .await?;
            job = returned;
            let load = load.map_err(io::Error::other)?;
            let _share = if load > UNCOUNTED {
                let Some(share) = self.share(load).await else {
                    self.farewell("server busy, try again").await?;
                    return STOP;
                };
                Some(share)
            } else {
                None
            };
            let (next, returned) = self
                .with_store(move |session, store| (session.stream_next(&mut job, store), job))
                .await?;
            job = returned;
            let Some(responses) = next else {
                break;
            };
            self.send(responses).await?;
        }
        // Reading can mark messages as read, which others should see.
        self.announce_changes();
        CONTINUE
    }

    async fn sign_in(&mut self, login: Login) -> Response<'static> {
        let tag = login.tag.clone();
        if self.session.is_authenticated() {
            return Response::Status(status(tag, StatusKind::Bad, "already logged in"));
        }
        let checked = self
            .shared
            .sign_in
            .check((login.address, login.password), self.peer)
            .await;
        match checked {
            Ok(signed_in) => {
                let response = self.session.logged_in(&tag, Some(signed_in.account));
                self.signed_in = Some(signed_in);
                response
            }
            Err(Refusal::Wrong) => self.session.logged_in(&tag, None),
            Err(refusal) => {
                let text = match refusal {
                    Refusal::Wait => "too many failures, try again later",
                    Refusal::Busy => "too many connections for this account",
                    _ => "temporarily unavailable",
                };
                Response::Status(status(tag, StatusKind::No, text))
            }
        }
    }

    async fn authenticate(&mut self, command: CommandAuthenticate) -> Flow {
        let CommandAuthenticate {
            tag,
            mechanism,
            initial_response,
        } = command;
        if mechanism != AuthMechanism::Plain {
            let refused = status(tag, StatusKind::No, "mechanism not supported");
            return self.finish_authentication(refused).await;
        }
        self.authenticating = Some(tag);
        match initial_response {
            Some(data) => self.plain(data.declassify()).await,
            None => {
                let request = CommandContinuationRequest::base64(Vec::new());
                if self.server.authenticate_continue(request).is_err() {
                    return STOP;
                }
                CONTINUE
            }
        }
    }

    async fn authentication_data(&mut self, data: AuthenticateData<'static>) -> Flow {
        match data {
            AuthenticateData::Continue(data) => self.plain(data.declassify()).await,
            AuthenticateData::Cancel => {
                let Some(tag) = self.authenticating.take() else {
                    return STOP;
                };
                let cancelled = status(tag, StatusKind::Bad, "authentication cancelled");
                self.finish_authentication(cancelled).await
            }
        }
    }

    async fn plain(&mut self, data: &[u8]) -> Flow {
        let Some(tag) = self.authenticating.take() else {
            return STOP;
        };
        let Some(login) = Session::plain_login(tag.clone(), data) else {
            let refused = status(tag, StatusKind::No, "authentication failed");
            return self.finish_authentication(refused).await;
        };
        match self.sign_in(login).await {
            Response::Status(status) => self.finish_authentication(status).await,
            _ => STOP,
        }
    }

    async fn finish_authentication(&mut self, status: Status<'static>) -> Flow {
        match self.server.authenticate_finish(status) {
            Ok(handle) => {
                self.flush(handle).await?;
                CONTINUE
            }
            Err(_) => STOP,
        }
    }

    /// `IDLE`: tell the client about changes as they happen, until it says `DONE`.
    async fn idle(&mut self, tag: Tag<'static>) -> Flow {
        if !self.session.may_idle() {
            let refused = status(tag, StatusKind::Bad, "log in first");
            return match self.server.idle_reject(refused) {
                Ok(handle) => {
                    self.flush(handle).await?;
                    CONTINUE
                }
                Err(_) => STOP,
            };
        }
        // Listen before looking, so a change between the two is not missed.
        let mut changed = self.shared.changes.listen();
        let continuation = CommandContinuationRequest::basic(None, Text::unvalidated("idling"))
            .map_err(|_| io::Error::other("continuation"))?;
        let Ok(handle) = self.server.idle_accept(continuation) else {
            return STOP;
        };
        self.flush(handle).await?;
        self.idling = true;
        self.report_changes().await?;
        let waited = self.wait_for_done(&mut changed).await?;
        self.idling = false;
        if waited.is_break() {
            return STOP;
        }
        let finished = status(tag, StatusKind::Ok, "idle done");
        self.send(vec![Response::Status(finished)]).await?;
        CONTINUE
    }

    async fn wait_for_done(&mut self, changed: &mut watch::Receiver<()>) -> Flow {
        let until = Instant::now() + self.shared.timeouts.idle;
        let mut still_here = interval_at(Instant::now() + STILL_HERE, STILL_HERE);
        loop {
            match self.server.next() {
                Ok(Event::IdleDoneReceived) => return CONTINUE,
                Ok(_) => continue,
                Err(Interrupt::Io(Io::Output(bytes))) => {
                    self.write(&bytes).await?;
                    continue;
                }
                Err(Interrupt::Io(Io::NeedMoreInput)) => {}
                // Anything but DONE ends the connection: the framing cannot recover.
                Err(Interrupt::Error(_)) => return STOP,
            }
            if !self.inbound.held.is_empty() {
                if self.receive().await?.is_break() {
                    return STOP;
                }
                continue;
            }
            let mut buffer = vec![0_u8; READ_BUFFER];
            tokio::select! {
                read = timeout_at(until, self.stream.read(&mut buffer)) => {
                    let Ok(read) = read else {
                        self.farewell("idle too long").await?;
                        return STOP;
                    };
                    buffer.truncate(read?);
                    if buffer.is_empty() {
                        return STOP;
                    }
                    self.inbound.held = buffer;
                }
                signal = changed.changed() => {
                    if signal.is_err() {
                        return STOP;
                    }
                    self.report_changes().await?;
                }
                _ = still_here.tick() => {
                    let note = StatusBody {
                        kind: StatusKind::Ok,
                        code: None,
                        text: Text::unvalidated("still here"),
                    };
                    self.send(vec![Response::Status(Status::Untagged(note))]).await?;
                }
                () = stopped(&mut self.stopping) => {
                    self.farewell("server shutting down").await?;
                    return STOP;
                }
            }
        }
    }

    async fn report_changes(&mut self) -> io::Result<()> {
        let responses = self
            .with_store(|session, store| session.changes(store))
            .await?
            .map_err(io::Error::other)?;
        self.send(responses).await
    }
}

/// Completes once the server is asked to stop.
async fn stopped(stopping: &mut watch::Receiver<bool>) {
    // A closed channel means the server is gone, which is also a reason to stop.
    let _ = stopping.wait_for(|stop| *stop).await;
}
