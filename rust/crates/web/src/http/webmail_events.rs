//! Live updates for the webmail (R9 10.4): a server-sent event stream that says `changed`
//! whenever mail changed on the server, so the open page fetches what it shows again. The
//! events carry no data: every fetch checks the session. A stream ends after a while and the
//! browser reconnects, which checks the session again.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use hyper::body::{Body, Frame};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until};

/// A comment now and then keeps proxies and the browser from closing a quiet stream.
const KEEPALIVE: Duration = Duration::from_secs(25);
/// How long one stream lasts before the browser must reconnect (and pass the session check).
const LIFETIME: Duration = Duration::from_secs(10 * 60);
const OPENED: &[u8] = b"retry: 5000\n\n";
const CHANGED: &[u8] = b"event: changed\ndata: {}\n\n";
const PING: &[u8] = b": keep-alive\n\n";

type Next = Pin<Box<dyn Future<Output = Option<(watch::Receiver<()>, &'static [u8])>> + Send>>;

/// The event stream over the server's change signal.
pub(crate) struct Events {
    next: Next,
    keepalive: Duration,
    deadline: Instant,
}

impl Events {
    /// A stream that starts with the reconnect delay, then reports each change.
    pub(crate) fn new(receiver: watch::Receiver<()>) -> Self {
        Self::timed(receiver, (KEEPALIVE, LIFETIME))
    }

    fn timed(receiver: watch::Receiver<()>, (keepalive, lifetime): (Duration, Duration)) -> Self {
        Self {
            next: Box::pin(async move { Some((receiver, OPENED)) }),
            keepalive,
            deadline: Instant::now() + lifetime,
        }
    }
}

/// The next chunk: a change, a keep-alive, or the end (lifetime over, or the server stopping).
fn wait(mut receiver: watch::Receiver<()>, (keepalive, deadline): (Duration, Instant)) -> Next {
    Box::pin(async move {
        tokio::select! {
            changed = receiver.changed() => changed.ok().map(|()| (receiver, CHANGED)),
            () = sleep(keepalive) => Some((receiver, PING)),
            () = sleep_until(deadline) => None,
        }
    })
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
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Ready(Some((receiver, chunk))) => {
                self.next = wait(receiver, (self.keepalive, self.deadline));
                Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(chunk)))))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use http_body_util::BodyExt;

    use super::*;

    async fn chunk(events: &mut Events) -> Option<Bytes> {
        events
            .frame()
            .await
            .map(|frame| frame.expect("frame").into_data().expect("data"))
    }

    #[tokio::test]
    async fn a_stream_opens_reports_changes_keeps_alive_and_ends() {
        let (sender, receiver) = watch::channel(());
        let timing = (Duration::from_millis(20), Duration::from_millis(300));
        let mut events = Events::timed(receiver, timing);
        assert_eq!(chunk(&mut events).await.as_deref(), Some(OPENED));
        sender.send_replace(());
        assert_eq!(chunk(&mut events).await.as_deref(), Some(CHANGED));
        let mut pings = 0;
        while let Some(next) = chunk(&mut events).await {
            assert_eq!(next.as_ref(), PING);
            pings += 1;
        }
        assert!(pings >= 1, "kept alive until the lifetime was over");
    }

    #[tokio::test]
    async fn a_stream_ends_when_the_signal_goes_away() {
        let (sender, receiver) = watch::channel(());
        let mut events = Events::new(receiver);
        assert_eq!(chunk(&mut events).await.as_deref(), Some(OPENED));
        drop(sender);
        assert_eq!(chunk(&mut events).await, None);
    }
}
