//! How the core's two listeners, the home's own (lib.rs) and the tunnel door
//! (tunnel_door.rs), serve their connections: HTTP/1.1 with the core's own
//! service ([`crate::app`]), each request carrying its connection's
//! information (`ConnectInfo`: the address on the home's listener, the mark
//! [`crate::access::Tunnel`] through the door), and four limits.
//!
//! **At most [`MAX_CONNECTIONS`] at once.** Each listener serves so many
//! connections of its own; those beyond are not taken until one ends, so
//! they wait with the listener (64 places) and then in the system's queue,
//! and are answered late, not refused. Whoever holds connections without
//! signing in then takes a bounded part of the memory: for each a head of
//! at most [`MAX_HEAD`] for the time below, or a body of at most 16 KiB, a
//! webhook's 64 KiB (api.rs, `at_most`). An event connection gives its
//! place back at its upgrade and is counted by its own limits (ws.rs).
//!
//! **Sent at once.** Every connection is taken with `TCP_NODELAY`
//! ([`SendAtOnce`]): what the server writes leaves as it is written, never
//! held back by the system until the other side has acknowledged what went
//! before (Nagle's algorithm), which that side may delay. An event
//! connection's frames are small, and so is many an answer.
//!
//! **A request's head within [`HEAD_WAIT`].** The server waits at most
//! [`HEAD_WAIT`] for the whole head of a request (its request line and its
//! headers): from the moment it takes the connection, not from the
//! connection's first byte, and on a kept-alive connection from the moment
//! its previous answer was flushed (handed whole to the system to send). A
//! head that is not whole by then closes the connection, without an answer.
//! The time is the whole head's, not each byte's: a visitor who sends one
//! byte and then holds the connection, or a byte now and then, keeps a place
//! no longer, and neither does a connection on which no byte comes. The
//! server takes a connection at once; one from this machine on the home's
//! listener once its first bytes show whether it begins with a PROXY line,
//! and after the line when it does (proxy.rs); one through the door after
//! its PROXY line (tunnel_door.rs). HTTP's own timer does this (hyper's
//! `header_read_timeout`): it runs only while the server waits for a head,
//! not while a request is answered or its body is read, and not on an event
//! connection once its upgrade is done (that one ends at the core's stop,
//! ws.rs). A connection it closes is not logged: that is how every idle
//! kept-alive connection ends.
//!
//! **A request's body that stops for [`BODY_IDLE`].** Every request's body
//! is read through [`Paced`]: once no part of it has arrived for
//! [`BODY_IDLE`] while its handler waits for it, the handler is told that
//! the body stopped arriving ([`Stopped`]) and answers so, with an answer of
//! its own (`408 body_stopped` in the API, api.rs), never as a request it
//! did not understand; the connection is closed after that answer, since
//! the rest of the body was never read. The time is each pause's, not the
//! whole body's: a body that keeps coming, however slowly overall, is read
//! to its end, within the size limit of the route that reads it (1 MiB for
//! the API's JSON, 64 KiB for the MCP endpoint, 2 GiB for a package, what
//! the disk has room for with a backup). The time runs only while the
//! handler waits for the body, from the moment it finds nothing to read,
//! not while it handles what came (an upload's writing to its file); a part
//! that came meanwhile is read at once. With
//! `Expect: 100-continue` the server sends its `100` when the handler first
//! reads, and the time starts there. An event connection has no body: once
//! upgraded it is its handler's. What a handler began with a body it then
//! gives up is not kept half-written: an upload's partial file is removed
//! (backup.rs, moving/). The relay's visitors' bodies are read through
//! [`Paced`] too, with the same [`BODY_IDLE`] (remote_link.rs).
//!
//! **The stop.** When `stop` ends, the server takes no new connection and
//! ends each open one when its request is answered, one that waits for its
//! next request at once; the listener's [`crate::cutoff::Cutoff`] cuts off
//! what is still open at its deadline (cutoff.rs).

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::{ConnectInfo, Request};
use axum::response::Response;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore, watch};

/// Connections one listener serves at once (the module's text): some 40
/// browsers that load a page at the same moment, 6 connections each.
pub const MAX_CONNECTIONS: usize = 256;

/// The largest head of a request, its request line and headers: past it the
/// server answers `431` and closes the connection.
pub const MAX_HEAD: usize = 64 * 1024;

/// How long the server waits for the whole head of a request: from the
/// moment it takes a connection, and on a kept-alive connection from the
/// moment its previous answer was flushed.
pub const HEAD_WAIT: Duration = Duration::from_secs(30);

/// A request's body is given up when no part of it arrives for this long
/// while its handler waits for it: an upload may take as long as it needs
/// while it moves, and holds nothing once it has stopped.
pub const BODY_IDLE: Duration = Duration::from_secs(30);

/// The server's two times (the module's text): [`Waits::default`] is
/// [`HEAD_WAIT`] and [`BODY_IDLE`], shorter only in tests.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For the whole head of a request.
    pub head: Duration,
    /// For the next part of a request's body.
    pub body: Duration,
}

impl Default for Waits {
    fn default() -> Waits {
        Waits {
            head: HEAD_WAIT,
            body: BODY_IDLE,
        }
    }
}

/// A connection as a listener hands it to [`serve`]: one that can be told to
/// send what is written at once (the module's text).
pub trait SendAtOnce {
    /// Turns on `TCP_NODELAY`.
    fn send_at_once(&self) -> io::Result<()>;
}

impl SendAtOnce for tokio::net::TcpStream {
    fn send_at_once(&self) -> io::Result<()> {
        self.set_nodelay(true)
    }
}

/// A connection that is cut off at the core's stop (cutoff.rs) is its
/// socket's.
impl<T: SendAtOnce> SendAtOnce for crate::cutoff::Cut<T> {
    fn send_at_once(&self) -> io::Result<()> {
        self.get_ref().send_at_once()
    }
}

/// Serves `listener`'s connections with `app` until `stop` ends, then waits
/// until the connections still open are done (the module's text). Each is
/// told to send at once as it is taken; a request's head must be whole
/// within `waits.head`, and its body may pause for at most `waits.body`. It
/// never fails: an error ends only its own connection.
pub async fn serve<L, S>(
    mut listener: L,
    app: S,
    waits: Waits,
    stop: impl Future<Output = ()>,
) -> io::Result<()>
where
    L: axum::serve::Listener,
    L::Io: SendAtOnce,
    L::Addr: Clone + Sync + 'static,
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    // Set when the stop is asked; every connection watches it.
    let (stopping, told) = watch::channel(false);
    // Every connection holds a receiver: `closed` once the last one is done.
    let (done, held) = watch::channel(());
    let places = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut stop = pin!(stop);
    loop {
        // A place first, then the connection it is for.
        let next = async {
            let place = places.clone().acquire_owned().await;
            (listener.accept().await, place)
        };
        let ((io, addr), place) = tokio::select! {
            c = next => c,
            () = &mut stop => break,
        };
        // Fails only on a socket that is gone already; it is served all the
        // same, and ends as such a connection ends.
        if let Err(e) = io.send_at_once() {
            tracing::debug!("a connection could not be told to send at once: {e}");
        }
        tokio::spawn(connection(
            io,
            addr,
            app.clone(),
            waits,
            told.clone(),
            (held.clone(), place),
        ));
    }
    stopping.send_replace(true);
    drop((listener, told, held));
    done.closed().await;
    Ok(())
}

/// Serves one connection until it ends, or until it is told of the stop and
/// its request is answered; `_held` is let go then, which [`serve`] waits
/// for, and its place with it. An event connection ends here at its
/// upgrade: from then on it is its handler's (ws.rs).
async fn connection<I, A, S>(
    io: I,
    addr: A,
    app: S,
    waits: Waits,
    told: watch::Receiver<bool>,
    _held: (watch::Receiver<()>, Result<OwnedSemaphorePermit, AcquireError>),
) where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    A: Clone + Send + Sync + 'static,
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let service = hyper::service::service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
        request.extensions_mut().insert(ConnectInfo(addr.clone()));
        tower::ServiceExt::oneshot(
            app.clone(),
            request.map(|body| axum::body::Body::new(Paced::new(body, waits.body))),
        )
    });
    let mut conn = pin!(
        hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(waits.head)
            .max_header_size(MAX_HEAD)
            .serve_connection(TokioIo::new(io), service)
            .with_upgrades()
    );
    // The stop, or the server gone at its deadline.
    let stopping = async move {
        let mut told = told;
        let _ = told.wait_for(|s| *s).await;
    };
    let ended = tokio::select! {
        r = conn.as_mut() => r,
        // The request on its way is answered, and the connection ends.
        () = stopping => {
            conn.as_mut().graceful_shutdown();
            conn.await
        }
    };
    if let Err(e) = ended
        && said(&e)
    {
        tracing::debug!("a connection ended: {e}");
    }
}

/// Whether a connection's end by `e` is logged: bytes that are no request,
/// a connection that broke or was cut off at the stop are, at debug level;
/// a head not whole in time is not, since that is how every idle kept-alive
/// connection ends. On an HTTP/1 server hyper's only timeout is the head's.
fn said(e: &hyper::Error) -> bool {
    !e.is_timeout()
}

/// The error of a request's body that stopped arriving: no part of it came
/// for the time it holds, while its handler waited for it ([`Paced`]). A
/// handler that finds it among a body error's sources ([`stopped`]) answers
/// `408` with the code `body_stopped` (api.rs), or as its protocol says (the
/// MCP endpoint `408` in JSON-RPC, OAuth's endpoints `400 invalid_request`,
/// mcp/).
#[derive(Debug)]
pub struct Stopped(pub Duration);

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the request's body stopped arriving: nothing of it came for {} s",
            self.0.as_secs_f32()
        )
    }
}

impl std::error::Error for Stopped {}

/// The error of type `T` that `e` is, or that it comes from by its sources.
pub fn among<'a, T: std::error::Error + 'static>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a T> {
    let mut at = Some(e);
    while let Some(e) = at {
        if let Some(t) = e.downcast_ref::<T>() {
            return Some(t);
        }
        at = e.source();
    }
    None
}

/// Whether `e`, a body's error or one made of it (an extractor's
/// rejection), is a body that stopped arriving.
pub fn stopped<'a>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a Stopped> {
    among::<Stopped>(e)
}

/// Where a body's timer waits while it is not armed: so far ahead that it
/// wakes nobody while the body lives.
const PARKED: Duration = Duration::from_secs(365 * 24 * 3600);

/// A request's body as it arrives on its connection: an error ([`Stopped`])
/// once no part of it has arrived for `idle`. The wait runs only while the
/// handler is waiting for the body, from the moment it finds nothing to
/// read, and stops when a part comes. One timer serves the whole body: made
/// at its first wait, set again at each later one, parked when a part
/// comes, dropped when the body ends. The core's listeners read every body
/// through it ([`connection`]), and so does the relay (remote_link.rs).
pub(crate) struct Paced<B> {
    body: B,
    idle: Duration,
    timer: Option<Pin<Box<tokio::time::Sleep>>>,
    /// Whether the timer runs for a wait of the handler.
    armed: bool,
}

impl<B> Paced<B> {
    pub(crate) fn new(body: B, idle: Duration) -> Paced<B> {
        Paced {
            body,
            idle,
            timer: None,
            armed: false,
        }
    }
}

impl<B> hyper::body::Body for Paced<B>
where
    B: hyper::body::Body + Unpin,
    B::Error: Into<axum::BoxError>,
{
    type Data = B::Data;
    type Error = axum::BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if let Poll::Ready(frame) = Pin::new(&mut this.body).poll_frame(cx) {
            match &frame {
                // A part: the wait is over until the handler waits again.
                Some(Ok(_)) => {
                    if this.armed
                        && let Some(t) = this.timer.as_mut()
                    {
                        t.as_mut().reset(tokio::time::Instant::now() + PARKED);
                    }
                }
                // The end, or the body broke off: nothing more to wait for.
                None | Some(Err(_)) => this.timer = None,
            }
            this.armed = false;
            return Poll::Ready(frame.map(|frame| frame.map_err(Into::into)));
        }
        let idle = this.idle;
        let fresh = this.timer.is_none();
        let timer = this
            .timer
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(idle)));
        if !this.armed {
            if !fresh {
                timer.as_mut().reset(tokio::time::Instant::now() + idle);
            }
            this.armed = true;
        }
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => {
                this.armed = false;
                Poll::Ready(Some(Err(Box::new(Stopped(this.idle)))))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests;
