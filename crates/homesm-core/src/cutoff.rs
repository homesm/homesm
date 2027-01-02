//! The core's stop, as its two listeners (the home's own, lib.rs, and the
//! tunnel door, tunnel_door.rs) see it: one deadline for both. When the stop
//! is asked a listener takes no new connection and ends each open one when
//! its request is answered. [`STOP_WAIT`] after the stop was asked, a
//! connection still open (a request whose headers or body never finish, a
//! visitor that reads nothing of its answer) is cut off: its reads and
//! writes fail, the server lets it go, and the core goes on to stop its
//! modules and save its state. The request's handler goes with it, dropped
//! where it next waits, as when a visitor's connection breaks: a request
//! cut off may be partly carried out, and gets no answer (an uploaded
//! backup's partial file is removed, backup.rs). An event connection does
//! not wait for the deadline: it ends at the stop itself (ws.rs).
//!
//! Each connection of a listener served this way carries two small waits
//! for the deadline, one for reading and one for writing, so that either
//! side that waits on its socket is woken by it.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;

/// How long after the stop is asked a listener's open connections are
/// waited for.
pub const STOP_WAIT: Duration = Duration::from_secs(5);

/// The deadline of one listener's stop: given to each of its connections
/// ([`Cutoff::listener`]), started when the stop is asked
/// ([`Cutoff::after`]).
#[derive(Clone)]
pub struct Cutoff(Arc<watch::Sender<bool>>);

impl Default for Cutoff {
    fn default() -> Self {
        Cutoff(Arc::new(watch::channel(false).0))
    }
}

impl Cutoff {
    /// The listener `inner`, whose connections are cut off at the deadline.
    pub fn listener<L>(&self, inner: L) -> Cutting<L> {
        Cutting {
            inner,
            cut: self.0.subscribe(),
        }
    }

    /// The stop was asked: every connection still open in `wait` is cut off.
    pub fn after(&self, wait: Duration) {
        let tx = self.0.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            tx.send_replace(true);
        });
    }

    /// Serves until `serving` (a listener's serving, with its graceful stop)
    /// ends, or the deadline: then the connections still open are cut off
    /// and are not waited for any longer.
    pub async fn within(&self, serving: impl Future<Output = io::Result<()>>) -> io::Result<()> {
        let mut cut = self.0.subscribe();
        tokio::select! {
            biased;
            r = serving => r,
            _ = cut.wait_for(|c| *c) => {
                tracing::info!("requests still open {} s after the stop was asked were cut off", STOP_WAIT.as_secs());
                Ok(())
            }
        }
    }
}

/// A listener whose connections are cut off at its [`Cutoff`].
pub struct Cutting<L> {
    inner: L,
    cut: watch::Receiver<bool>,
}

impl<L: axum::serve::Listener> axum::serve::Listener for Cutting<L> {
    type Io = Cut<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = self.inner.accept().await;
        (Cut::new(io, &self.cut), addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

type Wait = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Resolves at the deadline; never when the deadline is gone without one.
fn wait(cut: &watch::Receiver<bool>) -> Wait {
    let mut cut = cut.clone();
    Box::pin(async move {
        if cut.wait_for(|c| *c).await.is_err() {
            std::future::pending::<()>().await;
        }
    })
}

/// A connection of a [`Cutting`] listener: its own until the deadline, then
/// every read and write fails.
pub struct Cut<T> {
    io: T,
    read: Wait,
    write: Wait,
    gone: bool,
}

impl<T> Cut<T> {
    /// `io`, cut off once `cut` says true: at a listener's deadline, or
    /// (the app's link, app_link.rs) when the phone was removed.
    pub(crate) fn new(io: T, cut: &watch::Receiver<bool>) -> Cut<T> {
        Cut {
            io,
            read: wait(cut),
            write: wait(cut),
            gone: false,
        }
    }

    /// The connection itself, for its socket's options (serving.rs).
    pub fn get_ref(&self) -> &T {
        &self.io
    }
}

fn cut_off() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "cut off at the core's stop")
}

/// Whether the deadline has come; `side` waits for it with `cx`'s waker.
fn gone(gone: &mut bool, side: &mut Wait, cx: &mut Context<'_>) -> bool {
    if !*gone && side.as_mut().poll(cx).is_ready() {
        *gone = true;
    }
    *gone
}

impl<T: AsyncRead + Unpin> AsyncRead for Cut<T> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        if gone(&mut me.gone, &mut me.read, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut me.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Cut<T> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let me = self.get_mut();
        if gone(&mut me.gone, &mut me.write, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut me.io).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let me = self.get_mut();
        if gone(&mut me.gone, &mut me.write, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut me.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        if gone(&mut me.gone, &mut me.write, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut me.io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        if gone(&mut me.gone, &mut me.write, cx) {
            return Poll::Ready(Err(cut_off()));
        }
        Pin::new(&mut me.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
