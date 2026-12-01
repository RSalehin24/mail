//! One IMAP connection: commands framed by the scanner, run by the session off the async
//! workers, and the limits on how long and how much a client may take.

use std::io;
use std::net::IpAddr;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mailadmin_core::{Secret, decode_base64};
use mailadmin_imap::response::{Condition, bye, continuation, note, tagged};
use mailadmin_imap::{
    Action, Command, CommandBody, Context, Expecting, Job, LARGEST_MESSAGE, Login, Response,
    Scanned, Scanner, Session, Tag, parse,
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

/// A command that has ended, if one has.
type Received = Option<Vec<u8>>;

/// A large command being received: its share of the budget and the time it has left.
struct Upload {
    _share: OwnedSemaphorePermit,
    until: Instant,
}

/// What has been read and not yet understood.
struct Inbound {
    scanner: Scanner,
    /// Read from the socket and not yet given to the scanner.
    held: Vec<u8>,
    upload: Option<Upload>,
}

pub(crate) struct Connection<S> {
    stream: S,
    session: Session,
    shared: Arc<Shared>,
    peer: IpAddr,
    stopping: watch::Receiver<bool>,
    signed_in: Option<SignedIn>,
    /// The tag of an `AUTHENTICATE` waiting for its data.
    authenticating: Option<Tag>,
    inbound: Inbound,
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

/// The tag a rejected command began with, if it began with one.
fn tag_of(command: &[u8]) -> Option<Tag> {
    let end = command.iter().position(|&byte| byte == b' ')?;
    Tag::parse(command.get(..end)?)
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Connection<S> {
    pub(crate) fn new(
        stream: S,
        shared: Arc<Shared>,
        (peer, stopping): (IpAddr, watch::Receiver<bool>),
    ) -> Self {
        let largest = u64::try_from(LARGEST_MESSAGE).unwrap_or(u64::MAX);
        Self {
            stream,
            session: Session::new(),
            shared,
            peer,
            stopping,
            signed_in: None,
            authenticating: None,
            inbound: Inbound {
                scanner: Scanner::new(largest),
                held: Vec::new(),
                upload: None,
            },
            connected: Instant::now(),
            errors: 0,
        }
    }

    /// Serves the client until it leaves or must be sent away.
    pub(crate) async fn run(mut self) -> io::Result<()> {
        self.send(vec![Session::greeting()]).await?;
        loop {
            let expecting = self.expecting();
            let flow = match self.receive(expecting).await? {
                ControlFlow::Break(()) => ControlFlow::Break(()),
                ControlFlow::Continue(None) => ControlFlow::Continue(()),
                ControlFlow::Continue(Some(command)) => self.take(command).await?,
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
        if self.authenticating.is_some() {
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

    /// Gives the scanner the next bytes, reading if needed; returns a command once one has
    /// ended.
    async fn receive(&mut self, expecting: Expecting) -> io::Result<ControlFlow<(), Received>> {
        if self.inbound.held.is_empty() && self.read().await?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
        let (used, scanned) = self.inbound.scanner.take(&self.inbound.held, expecting);
        self.inbound.held.drain(..used);
        if self.signed_in.is_none() && self.inbound.scanner.pending() > BEFORE_SIGN_IN {
            self.farewell("command too long before signing in").await?;
            return Ok(ControlFlow::Break(()));
        }
        Ok(match scanned {
            Scanned::More => ControlFlow::Continue(None),
            Scanned::Continue => {
                self.send(vec![continuation("ready")]).await?;
                ControlFlow::Continue(None)
            }
            Scanned::Complete(command) => ControlFlow::Continue(Some(command)),
            Scanned::TooLarge(tag) => {
                let refused = tagged(&tag, Condition::Bad, None, "message too large");
                self.refuse(refused).await?.map_continue(|()| None)
            }
            Scanned::Refused => {
                self.farewell("command too long").await?;
                ControlFlow::Break(())
            }
        })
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

    /// Answers input that could not be used; a client that keeps sending it is sent away.
    async fn refuse(&mut self, answer: Response) -> Flow {
        self.errors += 1;
        self.inbound.upload = None;
        if self.errors > MOST_ERRORS {
            self.farewell("too many errors").await?;
            return STOP;
        }
        self.send(vec![answer]).await?;
        CONTINUE
    }

    /// Acts on one complete command, or on the line an `AUTHENTICATE` is waiting for.
    async fn take(&mut self, line: Vec<u8>) -> Flow {
        if let Some(tag) = self.authenticating.take() {
            return self.authentication_data(tag, &line).await;
        }
        let Ok(Command { tag, body }) = parse::command(&line) else {
            // A client waits for the reply to its tag, so use it whenever it can be read.
            let text = "command not understood";
            let refusal = match tag_of(&line) {
                Some(tag) => tagged(&tag, Condition::Bad, None, text),
                None => note(Condition::Bad, None, text),
            };
            return self.refuse(refusal).await;
        };
        // The bytes are not needed while the command runs.
        drop(line);
        let flow = match body {
            CommandBody::Authenticate { plain, initial } => {
                self.authenticate(tag, (plain, initial)).await
            }
            CommandBody::Idle => self.idle(tag).await,
            body => self.command(Command { tag, body }).await,
        };
        self.inbound.upload = None;
        flow
    }

    async fn send(&mut self, responses: Vec<Response>) -> io::Result<()> {
        // One at a time, so replies never pile up in a second buffer.
        for response in responses {
            self.write(response.as_bytes()).await?;
        }
        Ok(())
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

    async fn command(&mut self, command: Command) -> Flow {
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

    async fn sign_in(&mut self, login: Login) -> Response {
        let tag = login.tag.clone();
        if self.session.is_authenticated() {
            return tagged(&tag, Condition::Bad, None, "already logged in");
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
                tagged(&tag, Condition::No, None, text)
            }
        }
    }

    async fn authenticate(
        &mut self,
        tag: Tag,
        (plain, initial): (bool, Option<Secret<Vec<u8>>>),
    ) -> Flow {
        if !plain {
            let refused = tagged(&tag, Condition::No, None, "mechanism not supported");
            self.send(vec![refused]).await?;
            return CONTINUE;
        }
        match initial {
            Some(data) => self.plain(tag, data.expose()).await,
            None => {
                self.authenticating = Some(tag);
                // An empty challenge.
                self.send(vec![continuation("")]).await?;
                CONTINUE
            }
        }
    }

    /// The line after the challenge: base64 data, or `*` to give up (RFC 3501 6.2.2).
    async fn authentication_data(&mut self, tag: Tag, line: &[u8]) -> Flow {
        let text = line.strip_suffix(b"\r\n");
        if text == Some(b"*") {
            let cancelled = tagged(&tag, Condition::Bad, None, "authentication cancelled");
            self.send(vec![cancelled]).await?;
            return CONTINUE;
        }
        let Some(data) = text.and_then(decode_base64).map(Secret::new) else {
            let text = "authentication data not understood";
            return self.refuse(tagged(&tag, Condition::Bad, None, text)).await;
        };
        self.plain(tag, data.expose()).await
    }

    async fn plain(&mut self, tag: Tag, data: &[u8]) -> Flow {
        let response = match Session::plain_login(tag.clone(), data) {
            Some(login) => self.sign_in(login).await,
            None => tagged(&tag, Condition::No, None, "authentication failed"),
        };
        self.send(vec![response]).await?;
        CONTINUE
    }

    /// `IDLE`: tell the client about changes as they happen, until it says `DONE`.
    async fn idle(&mut self, tag: Tag) -> Flow {
        if !self.session.may_idle() {
            let refused = tagged(&tag, Condition::Bad, None, "log in first");
            self.send(vec![refused]).await?;
            return CONTINUE;
        }
        // Listen before looking, so a change between the two is not missed.
        let mut changed = self.shared.changes.listen();
        self.send(vec![continuation("idling")]).await?;
        self.report_changes().await?;
        if self.wait_for_done(&mut changed).await?.is_break() {
            return STOP;
        }
        let finished = tagged(&tag, Condition::Ok, None, "idle done");
        self.send(vec![finished]).await?;
        CONTINUE
    }

    async fn wait_for_done(&mut self, changed: &mut watch::Receiver<()>) -> Flow {
        let until = Instant::now() + self.shared.timeouts.idle;
        let mut still_here = interval_at(Instant::now() + STILL_HERE, STILL_HERE);
        loop {
            if !self.inbound.held.is_empty() {
                match self.receive(Expecting::Reply).await? {
                    ControlFlow::Continue(None) => continue,
                    ControlFlow::Continue(Some(line)) if line.eq_ignore_ascii_case(b"DONE\r\n") => {
                        return CONTINUE;
                    }
                    // Anything but DONE ends the connection.
                    ControlFlow::Continue(Some(_)) | ControlFlow::Break(()) => return STOP,
                }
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
                    self.send(vec![note(Condition::Ok, None, "still here")]).await?;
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
