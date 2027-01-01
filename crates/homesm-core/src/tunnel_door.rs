//! The tunnel door: a second listener of the core, for the modules that carry
//! visitors in from a tunnel (the module table's tunnel modules: Tailscale,
//! WireGuard). It serves the same pages and API as the home's own listener,
//! on `127.0.0.1` and a port the system picks, which the core gives each
//! tunnel module as `--core-tunnel <ip:port>` (host.rs).
//!
//! A connection through the door is judged by the door, never by its
//! address (docs/contracts/api.md, "The home network only"): a tunnel's
//! addresses are private ones (`10.x`, `192.168.x`, `fd..`), which on the
//! home's listener would count as the home's network. So:
//!
//! - a connection must begin with a PROXY protocol line, version 1
//!   (`PROXY TCP4|TCP6 <visitor> <local> <port> <port>\r\n`), naming the
//!   visitor's address; without a valid one, within [`LINE_WAIT`], it is
//!   closed. The door fails closed: `UNKNOWN`, a line that is not one, a
//!   connection that says nothing, are all closed, never served;
//! - each of its requests carries the mark [`Tunnel`] with that address as
//!   its connection's information, in place of an address of the home's
//!   listener: [`crate::api::peer_of`] answers none for it, so nothing that
//!   asks about the home's network answers yes, failed attempts are counted
//!   under `tunnel:<net>` ([`crate::access::Origin::Tunnel`]), and the MCP
//!   endpoint answers it as near when that address is of the tunnel's own
//!   network ([`crate::mcp::tunnel_nearby`]), as from away when it is public
//!   or loopback, and never offers OAuth
//!   ([`crate::mcp::Via::Tunnel`]).
//!
//! Limits, the home listener's own (proxy.rs, serving.rs): [`WAITING`]
//! connections wait for their line at once, and one more is closed at once;
//! one waits at most [`LINE_WAIT`]; a line is at most [`MAX_LINE`] bytes, as
//! the protocol says; [`QUEUE`] connections whose line was read wait for the
//! server; a request's head is whole within [`HEAD_WAIT`] after the server
//! took the connection, once its line was read, or after the previous
//! answer was flushed, or the connection is closed, and so is one
//! whose request's body sends nothing for [`BODY_IDLE`]; at the core's stop
//! a connection is waited for at most [`STOP_WAIT`], then cut off
//! (cutoff.rs).

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

use crate::access::Tunnel;
use crate::core::Core;
use crate::cutoff::Cutoff;
pub use crate::cutoff::STOP_WAIT;
pub use crate::proxy::{LINE_WAIT, MAX_LINE, WAITING};
use crate::serving::Waits;
pub use crate::serving::{BODY_IDLE, HEAD_WAIT};

/// Connections whose line was read and that the server has not taken yet.
pub const QUEUE: usize = 64;

/// The door's listener: what it hands the server has passed its line, and
/// carries the visitor's address as the mark.
pub struct Door {
    rx: mpsc::Receiver<(TcpStream, Tunnel)>,
    local: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Where the door is opened: `127.0.0.1`, and `[::1]` on a machine whose
/// loopback has no IPv4; a port the system picks.
pub const AT: [SocketAddr; 2] = [
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0),
    SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 0),
];

impl Door {
    /// Opens the door on the first of `at` that can be bound.
    pub async fn open(at: &[SocketAddr]) -> io::Result<Door> {
        let mut last = io::Error::new(io::ErrorKind::AddrNotAvailable, "no address to open it on");
        for a in at {
            match TcpListener::bind(a).await {
                Ok(l) => return Door::new(l),
                Err(e) => last = io::Error::new(e.kind(), format!("{a}: {e}")),
            }
        }
        Err(last)
    }

    pub fn new(l: TcpListener) -> io::Result<Door> {
        let local = l.local_addr()?;
        let (tx, rx) = mpsc::channel(QUEUE);
        let task = tokio::spawn(accept(l, tx));
        Ok(Door { rx, local, task })
    }

    /// Where the door is, as tunnel modules are told (`--core-tunnel`).
    pub fn address(&self) -> SocketAddr {
        self.local
    }
}

impl axum::serve::Listener for Door {
    type Io = TcpStream;
    type Addr = Tunnel;

    async fn accept(&mut self) -> (TcpStream, Tunnel) {
        loop {
            if let Some(c) = self.rx.recv().await {
                return c;
            }
            // The accepting task ended (it does not, but then nothing comes any more).
            std::future::pending::<()>().await;
        }
    }

    fn local_addr(&self) -> io::Result<Tunnel> {
        Ok(Tunnel(self.local))
    }
}

async fn accept(l: TcpListener, tx: mpsc::Sender<(TcpStream, Tunnel)>) {
    let waiting = Arc::new(Semaphore::new(WAITING));
    loop {
        let (s, peer) = match l.accept().await {
            Ok(c) => c,
            Err(e) => {
                // Out of file descriptors and the like: a pause, as axum's own listener does.
                tracing::debug!("tunnel door: accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        // Bound to loopback, the door hears only this machine; should that
        // ever not hold, it is closed all the same.
        if !peer.ip().to_canonical().is_loopback() {
            continue;
        }
        let Ok(permit) = waiting.clone().try_acquire_owned() else {
            tracing::debug!(
                "tunnel door: {WAITING} connections wait for their line already; one more is closed"
            );
            continue;
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut s = s;
            match tokio::time::timeout(LINE_WAIT, line(&mut s)).await {
                Ok(Some(visitor)) => {
                    let _ = tx.send((s, Tunnel(visitor))).await;
                }
                _ => tracing::debug!("tunnel door: a connection without a valid PROXY line was closed"),
            }
        });
    }
}

/// Reads the PROXY line a connection through the door must begin with, and
/// nothing after it: the visitor's address, or none when the line is not
/// one (then the connection is closed). Bytes are taken as they come, each
/// read waiting for the next part; at most [`MAX_LINE`] are read.
async fn line(s: &mut TcpStream) -> Option<SocketAddr> {
    let mut seen = [0u8; MAX_LINE];
    let mut taken = 0;
    loop {
        // Look at what has come, without taking what follows the line.
        let n = s.peek(&mut seen[taken..]).await.ok()?;
        if n == 0 {
            return None;
        }
        let fresh = &seen[taken..taken + n];
        let end = fresh.iter().position(|b| *b == b'\n');
        let want = end.map_or(n, |i| i + 1);
        s.read_exact(&mut seen[taken..taken + want]).await.ok()?;
        taken += want;
        if end.is_some() {
            let text = seen[..taken].strip_suffix(b"\r\n")?;
            return crate::proxy::parse(std::str::from_utf8(text).ok()?);
        }
        if taken >= MAX_LINE {
            return None;
        }
    }
}

/// The door being served: where it is, and its serving, which ends when
/// the core stops, or [`Serving::stop`] is called, and the door's open
/// connections are done.
pub struct Serving {
    pub at: SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Serving {
    /// Stops the door and waits until its connections are done: a request
    /// through a tunnel is answered before the core stops its modules and
    /// saves its state, as the home's listener's are (lib.rs), and one still
    /// open [`STOP_WAIT`] after the stop was asked is cut off (cutoff.rs).
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// Opens the door on `at` ([`AT`]) and serves it with the core's own service
/// `app` until the core stops: a clone of the home listener's router
/// ([`crate::app`]), built once for it, the door and Remote Link, since
/// nothing in it differs between them (the door's mark is each request's
/// connection information, serving.rs). The door is always open, whether a
/// tunnel module is on or not: it costs one idle socket, two idle tasks and
/// its queue, and no copy of the routes (measured idle, a fresh core with no
/// module on, x86-64 Linux, profile `dev-fast`: within 40 KiB of the
/// anonymous memory of a core without the door; a router of the door's own
/// held 0.37 MiB more). A door that opened and closed with the modules would
/// move between their starts. A door that cannot be opened does not stop the
/// start: it is said, the core runs without it, and a tunnel module then
/// fails to start with "the tunnel door is not open" (host.rs).
pub async fn start<S>(core: &Arc<Core>, app: S, at: &[SocketAddr]) -> Option<Serving>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let door = match Door::open(at).await {
        Ok(d) => d,
        Err(e) => {
            tracing::error!(
                "cannot open the tunnel door for tunnel modules ({e}); HomeSM runs without it, and Tailscale and WireGuard cannot start"
            );
            return None;
        }
    };
    Some(serve(core, door, app))
}

/// Serves an open door with the core's own service. A connection whose
/// request's head is not whole [`HEAD_WAIT`] after the server took it, once
/// its PROXY line was read, or after its previous answer was flushed, is
/// closed, and so is one whose request's body sends
/// nothing for [`BODY_IDLE`] (serving.rs). At its stop it takes no new
/// connection and ends each open one when its request is answered, and cuts
/// off what is still open [`STOP_WAIT`] after the stop was asked, as the
/// home's listener does (lib.rs, cutoff.rs).
pub fn serve<S>(core: &Arc<Core>, door: Door, app: S) -> Serving
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    serve_with(core, door, app, Waits::default())
}

/// [`serve`], with `waits` in place of [`HEAD_WAIT`] and [`BODY_IDLE`]: a
/// test does not wait 30 s.
pub(crate) fn serve_with<S>(core: &Arc<Core>, door: Door, app: S, waits: Waits) -> Serving
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let at = door.address();
    let _ = core.tunnel_door.set(at);
    let core2 = core.clone();
    let (stop, told) = tokio::sync::oneshot::channel::<()>();
    let cut = Cutoff::default();
    let task = tokio::spawn(async move {
        let cut2 = cut.clone();
        let stop = async move {
            tokio::select! {
                _ = core2.stop.notified() => {}
                // A `Serving` that is dropped leaves the door to the core's stop.
                Ok(()) = told => {}
            }
            cut2.after(STOP_WAIT);
        };
        // Each request's connection information is the mark, as the door gives it.
        let serving = crate::serving::serve(cut.listener(door), app, waits, stop);
        let r = cut.within(serving).await;
        if let Err(e) = r {
            tracing::warn!("tunnel door: {e}");
        }
    });
    tracing::info!("the tunnel door for tunnel modules is at {at}");
    Serving { at, stop, task }
}

#[cfg(test)]
mod tests;
