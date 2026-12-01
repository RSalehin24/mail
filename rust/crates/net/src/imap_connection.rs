//! One IMAP connection: framing by `imap-next`, commands run by the session off the async
//! workers, and the limits on how long and how much a client may take.

use std::collections::VecDeque;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imap_next::imap_types::auth::{AuthMechanism, AuthenticateData};
use imap_next::imap_types::core::{Tag, Text};
use imap_next::imap_types::response::{
    Bye, CommandContinuationRequest, Response, Status, StatusBody, StatusKind, Tagged,
};
use imap_next::server::{Error, Event, Options, ResponseHandle, Server};
use imap_next::types::CommandAuthenticate;
use imap_next::{Interrupt, Io, State};
use mailadmin_imap::{Action, Context, FetchJob, LARGEST_MESSAGE, Login, Session};
use mailadmin_store::Store;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout, timeout_at};

use crate::Changes;
use crate::imap_accounts::{Refusal, Session as SignedIn, SignIn};

const READ_BUFFER: usize = 8 * 1024;
/// A client that has not signed in may not send more than this in one command.
const BEFORE_SIGN_IN: usize = 8 * 1024;
/// Commands longer than this are received one at a time, to bound memory.
const LARGE_COMMAND: usize = 1024 * 1024;
const MOST_ERRORS: usize = 10;

/// How long a client may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImapTimeouts {
    /// To sign in, from connecting.
    pub sign_in: Duration,
    /// Silence of a signed-in client outside `IDLE`.
    pub quiet: Duration,
    /// Length of one `IDLE`.
    pub idle: Duration,
    /// For the client to take what is sent to it.
    pub write: Duration,
}

impl Default for ImapTimeouts {
    fn default() -> Self {
        Self {
            sign_in: Duration::from_secs(2 * 60),
            quiet: Duration::from_secs(30 * 60),
            idle: Duration::from_secs(60 * 60),
            write: Duration::from_secs(5 * 60),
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
    pub(crate) large_commands: Arc<Semaphore>,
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
    /// Events that arrived while a reply was still being sent.
    pending: VecDeque<Event>,
    /// Bytes received since the last complete command.
    gathered: usize,
    large: Option<OwnedSemaphorePermit>,
    connected: Instant,
    errors: usize,
}

type Flow = io::Result<std::ops::ControlFlow<()>>;

const CONTINUE: Flow = Ok(std::ops::ControlFlow::Continue(()));
const STOP: Flow = Ok(std::ops::ControlFlow::Break(()));

fn unix_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    i64::try_from(since.map_or(0, |elapsed| elapsed.as_secs())).unwrap_or(i64::MAX)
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

fn server_options() -> Options {
    let mut options = Options::default();
    let literal = u32::try_from(LARGEST_MESSAGE).unwrap_or(u32::MAX);
    options.max_literal_size = literal;
    options.max_command_size = literal.saturating_add(64 * 1024);
    options
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Connection<S> {
    pub(crate) fn new(
        stream: S,
        shared: Arc<Shared>,
        (peer, stopping): (IpAddr, watch::Receiver<bool>),
    ) -> Self {
        Self {
            stream,
            server: Server::new(server_options(), Session::greeting()),
            session: Session::new(),
            shared,
            peer,
            stopping,
            signed_in: None,
            authenticating: None,
            pending: VecDeque::new(),
            gathered: 0,
            large: None,
            connected: Instant::now(),
            errors: 0,
        }
    }

    /// Serves the client until it leaves or must be sent away.
    pub(crate) async fn run(mut self) -> io::Result<()> {
        loop {
            let event = match self.pending.pop_front() {
                Some(event) => Some(event),
                None => match self.server.next() {
                    Ok(event) => Some(event),
                    Err(Interrupt::Io(Io::Output(bytes))) => {
                        self.write(&bytes).await?;
                        None
                    }
                    Err(Interrupt::Io(Io::NeedMoreInput)) => {
                        if self.receive().await?.is_break() {
                            break;
                        }
                        None
                    }
                    Err(Interrupt::Error(error)) => {
                        if self.protocol_error(&error).await?.is_break() {
                            break;
                        }
                        None
                    }
                },
            };
            if let Some(event) = event
                && self.handle(event).await?.is_break()
            {
                break;
            }
        }
        self.stream.shutdown().await
    }

    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let write = async {
            self.stream.write_all(bytes).await?;
            self.stream.flush().await
        };
        timeout(self.shared.timeouts.write, write).await?
    }

    fn deadline(&self) -> Instant {
        if self.signed_in.is_some() {
            Instant::now() + self.shared.timeouts.quiet
        } else {
            self.connected + self.shared.timeouts.sign_in
        }
    }

    /// Reads once and gives the bytes to the framing.
    async fn receive(&mut self) -> Flow {
        let mut buffer = vec![0_u8; READ_BUFFER];
        let deadline = self.deadline();
        let read = tokio::select! {
            read = timeout_at(deadline, self.stream.read(&mut buffer)) => read,
            () = stopped(&mut self.stopping) => {
                self.farewell("server shutting down").await?;
                return STOP;
            }
        };
        let Ok(read) = read else {
            self.farewell("timeout").await?;
            return STOP;
        };
        let length = read?;
        if length == 0 {
            return STOP;
        }
        self.gathered = self.gathered.saturating_add(length);
        if self.signed_in.is_none() && self.gathered > BEFORE_SIGN_IN {
            self.farewell("command too long before signing in").await?;
            return STOP;
        }
        if self.gathered > LARGE_COMMAND && self.large.is_none() {
            // Waiting here stops reading, which holds the client back.
            self.large = Arc::clone(&self.shared.large_commands)
                .acquire_owned()
                .await
                .ok();
        }
        self.server
            .enqueue_input(buffer.get(..length).unwrap_or_default());
        CONTINUE
    }

    async fn protocol_error(&mut self, error: &Error) -> Flow {
        self.errors += 1;
        self.gathered = 0;
        self.large = None;
        if self.errors > MOST_ERRORS || matches!(error, Error::CommandTooLong { .. }) {
            self.farewell("too many errors").await?;
            return STOP;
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
        self.server.enqueue_status(refusal);
        CONTINUE
    }

    async fn handle(&mut self, event: Event) -> Flow {
        match event {
            Event::CommandReceived { command } => {
                let flow = self.command(command).await;
                self.gathered = 0;
                self.large = None;
                flow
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
                // A pipelined command: it waits until this reply has gone.
                Ok(event) => self.pending.push_back(event),
                Err(Interrupt::Io(Io::NeedMoreInput)) => return Ok(()),
                Err(Interrupt::Error(_)) => self.errors += 1,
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

    async fn command(&mut self, command: imap_next::imap_types::command::Command<'static>) -> Flow {
        let now = unix_time();
        let action = self
            .with_store(move |session, store| session.command(command, Context { store, now }))
            .await?;
        match action {
            Action::Respond(responses) => {
                self.shared.changes.announce();
                self.send(responses).await?;
            }
            Action::Fetch(job) => self.fetch(job).await?,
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

    async fn fetch(&mut self, mut job: FetchJob) -> io::Result<()> {
        loop {
            let (next, returned) = self
                .with_store(move |session, store| {
                    let next = session.fetch_next(&mut job, store);
                    (next, job)
                })
                .await?;
            job = returned;
            let Some(responses) = next else {
                break;
            };
            self.send(responses).await?;
        }
        // Reading can mark messages as read, which others should see.
        self.shared.changes.announce();
        Ok(())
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
        self.gathered = 0;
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
        self.report_changes().await?;
        self.wait_for_done(tag, &mut changed).await
    }

    async fn wait_for_done(
        &mut self,
        tag: Tag<'static>,
        changed: &mut watch::Receiver<()>,
    ) -> Flow {
        let until = Instant::now() + self.shared.timeouts.idle;
        let mut buffer = vec![0_u8; READ_BUFFER];
        loop {
            let done = self
                .pending
                .iter()
                .position(|e| matches!(e, Event::IdleDoneReceived));
            if let Some(done) = done {
                self.pending.remove(done);
                break;
            }
            match self.server.next() {
                Ok(Event::IdleDoneReceived) => break,
                Ok(_) => continue,
                Err(Interrupt::Io(Io::Output(bytes))) => {
                    self.write(&bytes).await?;
                    continue;
                }
                Err(Interrupt::Io(Io::NeedMoreInput)) => {}
                // Anything but DONE ends the connection: the framing cannot recover.
                Err(Interrupt::Error(_)) => return STOP,
            }
            tokio::select! {
                read = timeout_at(until, self.stream.read(&mut buffer)) => {
                    let Ok(read) = read else {
                        self.farewell("idle too long").await?;
                        return STOP;
                    };
                    let length = read?;
                    if length == 0 {
                        return STOP;
                    }
                    self.gathered += length;
                    if self.gathered > BEFORE_SIGN_IN {
                        return STOP;
                    }
                    self.server.enqueue_input(buffer.get(..length).unwrap_or_default());
                }
                signal = changed.changed() => {
                    if signal.is_err() {
                        return STOP;
                    }
                    self.report_changes().await?;
                }
                () = stopped(&mut self.stopping) => {
                    self.farewell("server shutting down").await?;
                    return STOP;
                }
            }
        }
        self.gathered = 0;
        let finished = status(tag, StatusKind::Ok, "idle done");
        self.send(vec![Response::Status(finished)]).await?;
        CONTINUE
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
