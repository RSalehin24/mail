//! Live updates for the webmail (R9 10.4): a server-sent event stream that says `changed`
//! whenever the signed-in user's own mail changed, so the open page fetches what it shows
//! again. The events carry no data. On each server-wide change and each keep-alive the stream
//! checks that its session still lives and compares the user's mail fingerprint; it ends with
//! the session (logout, a new password, idle or old), when the server stops, or after a while
//! (the browser then reconnects through the session check).

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use hyper::body::{Body, Frame};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

/// A comment now and then keeps proxies and the browser from closing a quiet stream.
const KEEPALIVE: Duration = Duration::from_secs(25);
/// How long one stream lasts before the browser must reconnect.
const LIFETIME: Duration = Duration::from_secs(10 * 60);
const OPENED: &[u8] = b"retry: 5000\n\n";
const CHANGED: &[u8] = b"event: changed\ndata: {}\n\n";
const PING: &[u8] = b": keep-alive\n\n";

/// The user's mail fingerprint now, or `None` once the session has ended. Blocking.
pub(crate) type StateCheck = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// What a stream listens to.
pub(crate) struct Signals {
    /// Raised on every change to mail on the server.
    pub(crate) changes: watch::Receiver<()>,
    /// Becomes true when the server stops.
    pub(crate) stopping: watch::Receiver<bool>,
}

/// Everything one stream carries from chunk to chunk.
struct Watch {
    signals: Signals,
    check: StateCheck,
    last: String,
    keepalive: Duration,
    next_ping: Instant,
    deadline: Instant,
}

type Next = Pin<Box<dyn Future<Output = Option<(Watch, &'static [u8])>> + Send>>;

/// The event stream.
pub(crate) struct Events {
    next: Next,
}

impl Events {
    /// A stream that starts with the reconnect delay, then reports each change of the mail
    /// whose fingerprint was `first`.
    pub(crate) fn new(signals: Signals, (check, first): (StateCheck, String)) -> Self {
        Self::timed(signals, (check, first), (KEEPALIVE, LIFETIME))
    }

    fn timed(
        signals: Signals,
        (check, first): (StateCheck, String),
        (keepalive, lifetime): (Duration, Duration),
    ) -> Self {
        let now = Instant::now();
        let watch = Watch {
            signals,
            check,
            last: first,
            keepalive,
            next_ping: now + keepalive,
            deadline: now + lifetime,
        };
        Self {
            next: Box::pin(async move { Some((watch, OPENED)) }),
        }
    }
}

/// What woke a stream.
enum Woken {
    Changed,
    Ping,
    End,
}

/// The next chunk: a change of the user's mail, a keep-alive, or the end.
async fn next(mut watch: Watch) -> Option<(Watch, &'static [u8])> {
    loop {
        let woken = tokio::select! {
            changed = watch.signals.changes.changed() => {
                if changed.is_ok() { Woken::Changed } else { Woken::End }
            }
            () = sleep_until(watch.next_ping) => Woken::Ping,
            () = sleep_until(watch.deadline) => Woken::End,
            () = stopped(&mut watch.signals.stopping) => Woken::End,
        };
        if matches!(woken, Woken::End) {
            return None;
        }
        let check = Arc::clone(&watch.check);
        let state = tokio::task::spawn_blocking(move || check()).await.ok()??;
        let chunk = if state != watch.last {
            watch.last = state;
            CHANGED
        } else if matches!(woken, Woken::Ping) {
            PING
        } else {
            // Someone else's mail changed.
            continue;
        };
        watch.next_ping = Instant::now() + watch.keepalive;
        return Some((watch, chunk));
    }
}

/// Completes when the server stops; never, if nothing can tell it to.
async fn stopped(stopping: &mut watch::Receiver<bool>) {
    if stopping.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

impl Body for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        match self.next.as_mut().poll(context) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => {
                self.next = Box::pin(async { None });
                Poll::Ready(None)
            }
            Poll::Ready(Some((watch, chunk))) => {
                self.next = Box::pin(next(watch));
                Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(chunk)))))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use std::sync::Mutex;

    use http_body_util::BodyExt;

    use super::*;

    async fn chunk(events: &mut Events) -> Option<Bytes> {
        events
            .frame()
            .await
            .map(|frame| frame.expect("frame").into_data().expect("data"))
    }

    struct Fixture {
        changes: watch::Sender<()>,
        stopping: watch::Sender<bool>,
        state: Arc<Mutex<Option<String>>>,
        events: Events,
    }

    fn fixture(timing: (Duration, Duration)) -> Fixture {
        let (changes, changes_receiver) = watch::channel(());
        let (stopping, stopping_receiver) = watch::channel(false);
        let state = Arc::new(Mutex::new(Some("a".to_owned())));
        let seen = Arc::clone(&state);
        let check: StateCheck = Arc::new(move || seen.lock().expect("state").clone());
        let signals = Signals {
            changes: changes_receiver,
            stopping: stopping_receiver,
        };
        let events = Events::timed(signals, (check, "a".to_owned()), timing);
        Fixture {
            changes,
            stopping,
            state,
            events,
        }
    }

    fn set(fixture: &Fixture, state: Option<&str>) {
        *fixture.state.lock().expect("state") = state.map(str::to_owned);
    }

    #[tokio::test]
    async fn only_the_users_own_changes_are_reported_and_quiet_streams_are_kept_alive() {
        let mut fixture = fixture((Duration::from_millis(50), Duration::from_secs(5)));
        assert_eq!(chunk(&mut fixture.events).await.as_deref(), Some(OPENED));
        // A change elsewhere: the fingerprint is the same, so the next chunk is a ping.
        fixture.changes.send_replace(());
        assert_eq!(chunk(&mut fixture.events).await.as_deref(), Some(PING));
        set(&fixture, Some("b"));
        fixture.changes.send_replace(());
        assert_eq!(chunk(&mut fixture.events).await.as_deref(), Some(CHANGED));
    }

    #[tokio::test]
    async fn a_stream_ends_with_its_session() {
        let mut fixture = fixture((Duration::from_secs(5), Duration::from_secs(5)));
        assert_eq!(chunk(&mut fixture.events).await.as_deref(), Some(OPENED));
        set(&fixture, None);
        fixture.changes.send_replace(());
        assert_eq!(chunk(&mut fixture.events).await, None);
        assert_eq!(chunk(&mut fixture.events).await, None, "and stays ended");
    }

    #[tokio::test]
    async fn a_stream_ends_when_the_server_stops_or_its_lifetime_is_over() {
        let mut stopped = fixture((Duration::from_secs(5), Duration::from_secs(5)));
        assert_eq!(chunk(&mut stopped.events).await.as_deref(), Some(OPENED));
        stopped.stopping.send_replace(true);
        assert_eq!(chunk(&mut stopped.events).await, None);

        let mut old = fixture((Duration::from_secs(5), Duration::from_millis(50)));
        assert_eq!(chunk(&mut old.events).await.as_deref(), Some(OPENED));
        assert_eq!(chunk(&mut old.events).await, None);
    }
}
