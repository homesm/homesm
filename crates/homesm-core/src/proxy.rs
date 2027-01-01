//! The core's listener: connections as they come, with one addition. A connection from this
//! machine may begin with a PROXY protocol line (version 1,
//! `PROXY TCP4 <source> <destination> <source port> <destination port>\r\n`); its address is
//! then the source the line names, judged as any address on this listener is. A tunnel
//! module does not come this way: it passes its visitors through the tunnel door
//! (tunnel_door.rs), where the line is required and every visitor is away.
//!
//! Only a connection from this machine is read for the line: a program here is trusted as
//! this machine already, and naming another address can only give it what that address has.
//! From anywhere else the first bytes are never read as a line.
//!
//! Limits: [`WAITING`] connections from this machine wait for their first bytes at once (more
//! are taken as they are); one waits at most [`LINE_WAIT`]; a line is at most [`MAX_LINE`]
//! bytes, as the protocol says.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

/// Connections accepted and not yet taken by the server.
const QUEUE: usize = 64;
pub const WAITING: usize = 64;
pub const LINE_WAIT: Duration = Duration::from_secs(5);
pub const MAX_LINE: usize = 107;
const PREFIX: &[u8] = b"PROXY ";

pub struct Listener {
    rx: mpsc::Receiver<(TcpStream, SocketAddr)>,
    local: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listener {
    pub fn new(l: TcpListener) -> io::Result<Listener> {
        let local = l.local_addr()?;
        let (tx, rx) = mpsc::channel(QUEUE);
        let task = tokio::spawn(accept(l, tx));
        Ok(Listener { rx, local, task })
    }
}

impl axum::serve::Listener for Listener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        loop {
            if let Some(c) = self.rx.recv().await {
                return c;
            }
            // The accepting task ended (it does not, but then nothing comes any more).
            std::future::pending::<()>().await;
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

async fn accept(l: TcpListener, tx: mpsc::Sender<(TcpStream, SocketAddr)>) {
    let waiting = Arc::new(Semaphore::new(WAITING));
    loop {
        let (s, peer) = match l.accept().await {
            Ok(c) => c,
            Err(e) => {
                // Out of file descriptors and the like: a pause, as axum's own listener does.
                tracing::debug!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if !peer.ip().to_canonical().is_loopback() {
            if tx.send((s, peer)).await.is_err() {
                return;
            }
            continue;
        }
        let Ok(permit) = waiting.clone().try_acquire_owned() else {
            if tx.send((s, peer)).await.is_err() {
                return;
            }
            continue;
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let c = proxied(s, peer).await;
            let _ = tx.send(c).await;
        });
    }
}

/// Reads the PROXY line a connection from this machine may begin with.
async fn proxied(mut s: TcpStream, peer: SocketAddr) -> (TcpStream, SocketAddr) {
    let deadline = tokio::time::Instant::now() + LINE_WAIT;
    let mut buf = [0u8; MAX_LINE];
    loop {
        let n = match tokio::time::timeout_at(deadline, s.peek(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => return (s, peer),
        };
        let seen = &buf[..n];
        let k = seen.len().min(PREFIX.len());
        if seen[..k] != PREFIX[..k] {
            return (s, peer); // an ordinary request
        }
        if let Some(end) = seen.windows(2).position(|w| w == b"\r\n") {
            let line = String::from_utf8_lossy(&seen[..end]).into_owned();
            // Only the line is taken; what follows is the request.
            if s.read_exact(&mut buf[..end + 2]).await.is_err() {
                return (s, peer);
            }
            return (s, parse(&line).unwrap_or(peer));
        }
        if n >= MAX_LINE {
            return (s, peer); // not a line of the protocol
        }
        // The line came in parts: look again shortly.
        if tokio::time::Instant::now() >= deadline {
            return (s, peer);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The source address of a PROXY line; `None` for `UNKNOWN` or a line that is not one.
pub fn parse(line: &str) -> Option<SocketAddr> {
    let mut f = line.split(' ');
    if f.next()? != "PROXY" {
        return None;
    }
    let fam = f.next()?;
    let src: IpAddr = f.next()?.parse().ok()?;
    let _dst: IpAddr = f.next()?.parse().ok()?;
    let sport: u16 = f.next()?.parse().ok()?;
    let _dport: u16 = f.next()?.parse().ok()?;
    if f.next().is_some() {
        return None;
    }
    match (fam, src) {
        ("TCP4", IpAddr::V4(_)) | ("TCP6", IpAddr::V6(_)) => Some(SocketAddr::new(src, sport)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::serve::Listener as _;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn lines() {
        assert_eq!(
            parse("PROXY TCP4 100.64.0.5 100.64.0.2 51000 80"),
            Some("100.64.0.5:51000".parse().unwrap())
        );
        assert_eq!(
            parse("PROXY TCP6 fd7a:115c:a1e0::5 fd7a:115c:a1e0::2 4 80"),
            Some("[fd7a:115c:a1e0::5]:4".parse().unwrap())
        );
        assert_eq!(parse("PROXY UNKNOWN"), None);
        assert_eq!(parse("PROXY TCP4 fd7a::5 100.64.0.2 4 80"), None);
        assert_eq!(parse("PROXY TCP4 100.64.0.5 100.64.0.2 51000 80 extra"), None);
        assert_eq!(parse("GET / HTTP/1.1"), None);
    }

    #[tokio::test]
    async fn a_line_from_this_machine_names_the_source() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let mut l = Listener::new(l).unwrap();
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(b"PROXY TCP4 100.64.0.5 100.64.0.2 51000 80\r\nGET / HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (mut s, from) = l.accept().await;
        assert_eq!(from, "100.64.0.5:51000".parse().unwrap());
        let mut rest = [0u8; 4];
        s.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"GET ");
        // An ordinary connection keeps its own address and every byte.
        let mut c2 = TcpStream::connect(addr).await.unwrap();
        c2.write_all(b"GET /x HTTP/1.1\r\n\r\n").await.unwrap();
        let (mut s2, from2) = l.accept().await;
        assert!(from2.ip().is_loopback());
        let mut first = [0u8; 6];
        s2.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"GET /x");
        // A line in two parts is read whole.
        let mut c3 = TcpStream::connect(addr).await.unwrap();
        c3.write_all(b"PROX").await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        c3.write_all(b"Y TCP4 100.64.0.9 100.64.0.2 7 80\r\nGET")
            .await
            .unwrap();
        let (_s3, from3) = l.accept().await;
        assert_eq!(from3, "100.64.0.9:7".parse().unwrap());
        drop((c, c2, c3));
    }
}
