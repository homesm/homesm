//! A visitor's connection on which the HTTP library's own answer carries
//! `X-Robots-Tag` too.
//!
//! Every answer of the core's router leaves with the header
//! ([`crate::web::headers`]). What a visitor sends that is no HTTP request
//! (bytes that are no request, an address too long, a head with too many
//! headers or too large a one) never becomes a request: the HTTP library
//! answers it by itself, with `400`, `414` or `431`, a status line and
//! nothing the router adds, and closes the connection
//! (docs/contracts/api.md, "Search engines"). Through the relay only the
//! home can add the header, since the relay passes bytes it cannot read. So
//! [`Marked`] stands between the library and the visitor's connection and
//! writes the header's line after the status line of such an answer.
//!
//! It does so only where no answer of the router can be leaving: in the
//! connection's first write, and only while no request of the connection
//! has reached the core's service (`asked`, which the service sets). Until
//! then the library has nothing to write but an answer of its own. From the
//! first write on, and from the first request on, every byte passes as it
//! is, for as long as the connection lives: nothing is ever added to an
//! answer of the router, to a body, or to the event connection's frames, so
//! whoever chose a body's bytes cannot move where an answer ends. What is no
//! request, sent behind a request on the same connection, is therefore
//! answered as the library writes it, without the header.
//!
//! The first write gets the line only when it is such an answer
//! ([`with_header`]): at most [`OWN_ANSWER`] bytes that are one whole head
//! of an answer and nothing after it, with a status of 400 or above, and
//! without the header.
//!
//! The limits: while such an answer leaves, a [`Marked`] holds it with the
//! line added, at most [`OWN_ANSWER`] bytes and the line, until the
//! connection has taken it, once in a connection's life; at every other
//! time it holds nothing.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::web::ROBOTS_TAG;

/// The longest answer of the HTTP library's own that gets the header. Such
/// an answer is a status line, `content-length: 0`, `connection: close` and
/// a date: about 110 bytes.
pub const OWN_ANSWER: usize = 512;

/// The header's name, as [`crate::web::headers`] writes it.
const NAME: &str = "x-robots-tag";

/// A visitor's connection as the HTTP library reads from it and writes to
/// it.
pub struct Marked<S> {
    io: S,
    /// Whether a request of this connection has reached the core's service.
    asked: Arc<AtomicBool>,
    writing: Writing,
}

/// What a [`Marked`] does with the bytes written to it.
enum Writing {
    /// Nothing was written yet.
    Nothing,
    /// The library's own answer with the header's line added, and how much
    /// of it the connection has taken: at most [`OWN_ANSWER`] bytes and the
    /// line.
    Own { answer: Vec<u8>, written: usize },
    /// Every byte passes as it is.
    Through,
}

impl<S> Marked<S> {
    /// The visitor's connection `io`. The service sets `asked` when a
    /// request of the connection reaches it.
    pub fn new(io: S, asked: Arc<AtomicBool>) -> Marked<S> {
        Marked {
            io,
            asked,
            writing: Writing::Nothing,
        }
    }
}

impl<S: AsyncWrite + Unpin> Marked<S> {
    /// Writes what is left of the library's own answer.
    fn poll_own(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            let Writing::Own { answer, written } = &mut self.writing else {
                return Poll::Ready(Ok(()));
            };
            let left = answer.get(*written..).unwrap_or_default();
            if left.is_empty() {
                self.writing = Writing::Through;
                return Poll::Ready(Ok(()));
            }
            let size = ready!(Pin::new(&mut self.io).poll_write(context, left))?;
            if size == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            *written += size;
        }
    }

    /// The connection's first write, `bytes`, which hold something. They
    /// are taken whole when no request has reached the service and they are
    /// an answer of the library's own: they go out with the header added,
    /// here as far as the connection takes them, and the rest when the
    /// library flushes or writes again. None for any other bytes and for
    /// every later write, which the caller passes on; from here on every
    /// byte passes.
    fn poll_first(&mut self, context: &mut Context<'_>, bytes: &[u8]) -> Option<Poll<io::Result<usize>>> {
        if !matches!(self.writing, Writing::Nothing) {
            return None;
        }
        let own = if self.asked.load(Ordering::Relaxed) {
            None
        } else {
            with_header(bytes)
        };
        let Some(answer) = own else {
            self.writing = Writing::Through;
            return None;
        };
        self.writing = Writing::Own { answer, written: 0 };
        Some(match self.poll_own(context) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            _ => Poll::Ready(Ok(bytes.len())),
        })
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Marked<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Marked<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if !bytes.is_empty()
            && let Some(taken) = this.poll_first(context, bytes)
        {
            return taken;
        }
        ready!(this.poll_own(context))?;
        Pin::new(&mut this.io).poll_write(context, bytes)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if matches!(this.writing, Writing::Nothing) {
            // The library's own answer is one piece with nothing behind it.
            let mut filled = slices.iter().filter(|slice| !slice.is_empty());
            match (filled.next(), filled.next()) {
                (Some(only), None) => {
                    if let Some(taken) = this.poll_first(context, only) {
                        return taken;
                    }
                }
                (Some(_), Some(_)) => this.writing = Writing::Through,
                _ => {}
            }
        }
        ready!(this.poll_own(context))?;
        Pin::new(&mut this.io).poll_write_vectored(context, slices)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        ready!(this.poll_own(context))?;
        Pin::new(&mut this.io).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        ready!(this.poll_own(context))?;
        Pin::new(&mut this.io).poll_shutdown(context)
    }
}

/// An answer of the HTTP library's own with `X-Robots-Tag` after its status
/// line. None for bytes that are not one: longer than [`OWN_ANSWER`], not
/// the head of an answer, a head with something after it or not whole, a
/// status below 400, or a head that carries the header already.
pub fn with_header(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > OWN_ANSWER || !bytes.starts_with(b"HTTP/1.") {
        return None;
    }
    // One whole head, and nothing after its empty line.
    let end = bytes.windows(4).position(|four| four == b"\r\n\r\n")?;
    if end + 4 != bytes.len() {
        return None;
    }
    let line = bytes.windows(2).position(|pair| pair == b"\r\n")? + 2;
    let (status, rest) = bytes.split_at_checked(line)?;
    // `HTTP/1.1 400 Bad Request`: an error's status.
    let code = status.split(|byte| *byte == b' ').nth(1)?;
    if code.len() != 3 || !matches!(code.first(), Some(b'4' | b'5')) || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let carries = rest.split(|byte| *byte == b'\n').any(|header| {
        header
            .split(|byte| *byte == b':')
            .next()
            .is_some_and(|name| name.trim_ascii().eq_ignore_ascii_case(NAME.as_bytes()))
    });
    if carries {
        return None;
    }
    let mut answer = Vec::with_capacity(bytes.len() + NAME.len() + ROBOTS_TAG.len() + 4);
    answer.extend_from_slice(status);
    answer.extend_from_slice(NAME.as_bytes());
    answer.extend_from_slice(b": ");
    answer.extend_from_slice(ROBOTS_TAG.as_bytes());
    answer.extend_from_slice(b"\r\n");
    answer.extend_from_slice(rest);
    Some(answer)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    const BARE: &[u8] = b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
    const MARKED: &str = "HTTP/1.1 400 Bad Request\r\n\
                          x-robots-tag: noindex, nofollow, noarchive, nosnippet, noimageindex\r\n\
                          content-length: 0\r\nconnection: close\r\n\r\n";
    /// An answer of the router's own: it carries the header.
    const OWN: &[u8] = b"HTTP/1.1 404 Not Found\r\nx-robots-tag: noindex, nofollow, noarchive, nosnippet, noimageindex\r\ncontent-length: 0\r\n\r\n";
    /// Another, with its body in the same write.
    const WITH_BODY: &[u8] = b"HTTP/1.1 200 OK\r\nx-robots-tag: none\r\ncontent-length: 2\r\n\r\nok";

    #[test]
    fn the_librarys_own_answer_gets_the_header() {
        assert_eq!(String::from_utf8(with_header(BARE).unwrap()).unwrap(), MARKED);
        let large = b"HTTP/1.1 431 Request Header Fields Too Large\r\ncontent-length: 0\r\n\r\n";
        assert_eq!(
            String::from_utf8(with_header(large).unwrap()).unwrap(),
            format!(
                "HTTP/1.1 431 Request Header Fields Too Large\r\nx-robots-tag: {ROBOTS_TAG}\r\ncontent-length: 0\r\n\r\n"
            )
        );
        assert!(with_header(b"HTTP/1.0 500 Internal Server Error\r\n\r\n").is_some());
        // Not an answer of the library's own: one that carries the header,
        // however its name is written; a status that is no error; a head
        // with a body behind it; a head that is not whole; what begins no
        // answer; and what is too long to be one.
        for other in [
            OWN,
            b"HTTP/1.1 400 Bad Request\r\nX-Robots-Tag: none\r\n\r\n",
            b"HTTP/1.1 400 Bad Request\r\nX-ROBOTS-TAG : none\r\n\r\n",
            b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n",
            b"HTTP/1.1 100 Continue\r\n\r\n",
            b"HTTP/1.1 304 Not Modified\r\n\r\n",
            b"HTTP/1.1 404 Not Found\r\ncontent-length: 2\r\n\r\nno",
            b"HTTP/1.1 400 Bad Request\r\n\r\nHTTP/1.1 400 Bad Request\r\n\r\n",
            b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n",
            b"HTTP/1.1 400 Bad Request",
            b"HTTP/1.1 4000 Bad Request\r\n\r\n",
            b"HTTP/1.1 4x0 Bad Request\r\n\r\n",
            b"HTTP/1.1\r\n\r\n",
            b"",
            b"{\"error\":{\"code\":\"not_found\"}}",
            b"<!doctype html>\r\n\r\n",
        ] {
            assert!(with_header(other).is_none(), "{}", String::from_utf8_lossy(other));
        }
        let long = [
            &b"HTTP/1.1 400 Bad Request\r\nx: "[..],
            &[b'x'; OWN_ANSWER],
            b"\r\n\r\n",
        ]
        .concat();
        assert!(with_header(&long).is_none());
    }

    /// Two ends of one connection of this machine: the home's and the
    /// visitor's.
    async fn connection() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (visitor, accepted) = tokio::join!(TcpStream::connect(address), listener.accept());
        (accepted.unwrap().0, visitor.unwrap())
    }

    /// What a visitor reads when `write` wrote to the home's end, on a
    /// connection of which a request has reached the service (`asked`) or
    /// none has; `write` may set the mark itself.
    async fn read_after(
        asked: bool,
        write: impl AsyncFnOnce(&mut Marked<TcpStream>, &AtomicBool),
    ) -> Vec<u8> {
        let (home, mut visitor) = connection().await;
        let asked = Arc::new(AtomicBool::new(asked));
        let mut marked = Marked::new(home, asked.clone());
        write(&mut marked, &asked).await;
        marked.shutdown().await.unwrap();
        drop(marked);
        let mut read = Vec::new();
        visitor.read_to_end(&mut read).await.unwrap();
        read
    }

    #[tokio::test]
    async fn the_librarys_own_answer_leaves_with_the_header() {
        // In one write, as the library writes it.
        let read = read_after(false, async |marked, _| marked.write_all(BARE).await.unwrap()).await;
        assert_eq!(String::from_utf8_lossy(&read), MARKED);
        // Written and never flushed: closing the connection sends it.
        let read = read_after(false, async |marked, _| {
            assert_eq!(marked.write(BARE).await.unwrap(), BARE.len());
        })
        .await;
        assert_eq!(String::from_utf8_lossy(&read), MARKED);
        // In a write of several pieces of which one holds something.
        let read = read_after(false, async |marked, _| {
            let pieces = [IoSlice::new(b""), IoSlice::new(BARE), IoSlice::new(b"")];
            assert_eq!(marked.write_vectored(&pieces).await.unwrap(), BARE.len());
        })
        .await;
        assert_eq!(String::from_utf8_lossy(&read), MARKED);
        // A write of nothing before it is no write.
        let read = read_after(false, async |marked, _| {
            assert_eq!(marked.write(b"").await.unwrap(), 0);
            assert_eq!(marked.write_vectored(&[IoSlice::new(b"")]).await.unwrap(), 0);
            marked.write_all(BARE).await.unwrap();
        })
        .await;
        assert_eq!(String::from_utf8_lossy(&read), MARKED);
        // Once in a connection's life: what follows it passes as it is.
        let read = read_after(false, async |marked, _| {
            marked.write_all(BARE).await.unwrap();
            marked.write_all(BARE).await.unwrap();
        })
        .await;
        assert_eq!(
            String::from_utf8_lossy(&read),
            [MARKED, String::from_utf8_lossy(BARE).as_ref()].concat()
        );
    }

    /// Nothing is added where an answer of the router can be leaving: what
    /// reads like the library's bare answer passes byte for byte once a
    /// request has reached the service, and after the connection's first
    /// write whatever that was.
    #[tokio::test]
    async fn what_reads_like_the_librarys_answer_passes_once_a_request_came() {
        // A request has reached the service: the first write passes, in one
        // piece and as the one piece of several that holds something.
        let read = read_after(true, async |marked, _| marked.write_all(BARE).await.unwrap()).await;
        assert_eq!(read, BARE);
        let read = read_after(true, async |marked, _| {
            let pieces = [IoSlice::new(b""), IoSlice::new(BARE)];
            assert_eq!(marked.write_vectored(&pieces).await.unwrap(), BARE.len());
        })
        .await;
        assert_eq!(read, BARE);
        // A body of known length whose one piece leaves after its head, and
        // reads like the library's answer: the visitor reads as many bytes
        // as the head says, the same ones.
        let head = format!(
            "HTTP/1.1 200 OK\r\nx-robots-tag: {ROBOTS_TAG}\r\ncontent-length: {}\r\n\r\n",
            BARE.len()
        );
        let whole = [head.as_bytes(), BARE].concat();
        let read = read_after(false, async |marked, asked| {
            asked.store(true, Ordering::Relaxed);
            marked.write_all(head.as_bytes()).await.unwrap();
            marked.flush().await.unwrap();
            marked.write_all(BARE).await.unwrap();
        })
        .await;
        assert_eq!(read, whole);
        let read = read_after(true, async |marked, _| {
            marked.write_all(head.as_bytes()).await.unwrap();
            marked.flush().await.unwrap();
            let pieces = [IoSlice::new(BARE)];
            assert_eq!(marked.write_vectored(&pieces).await.unwrap(), BARE.len());
        })
        .await;
        assert_eq!(read, whole);
        // After answers of the router's own on the same connection, what is
        // no request is answered by the library, bare.
        let read = read_after(true, async |marked, _| {
            marked.write_all(OWN).await.unwrap();
            marked.write_all(WITH_BODY).await.unwrap();
            marked.flush().await.unwrap();
            marked.write_all(BARE).await.unwrap();
        })
        .await;
        assert_eq!(read, [OWN, WITH_BODY, BARE].concat());
        // The mark is read at the first write alone: whatever was written
        // first, nothing is added behind it.
        for first in [&b"ok\n"[..], OWN, b"HTTP/1.1 400 Bad Request"] {
            let read = read_after(false, async |marked, _| {
                marked.write_all(first).await.unwrap();
                marked.flush().await.unwrap();
                marked.write_all(BARE).await.unwrap();
            })
            .await;
            assert_eq!(read, [first, BARE].concat());
        }
    }

    #[tokio::test]
    async fn everything_else_passes_as_it_is() {
        // Answers of the router's own, the answer that opens the event
        // connection, a body, and a frame of the event connection, whether
        // a request has reached the service or not.
        let passing: [&[u8]; 5] = [
            OWN,
            WITH_BODY,
            b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n",
            b"ok\n",
            b"\x81\x05hello",
        ];
        for asked in [false, true] {
            for bytes in passing {
                let read = read_after(asked, async |marked, _| marked.write_all(bytes).await.unwrap()).await;
                assert_eq!(read, bytes);
            }
        }
        // A head with something behind it in the same write is not the
        // library's: both pieces pass.
        let both = [BARE, b"more"].concat();
        let read = read_after(false, async |marked, _| {
            let pieces = [IoSlice::new(BARE), IoSlice::new(b"more")];
            let written = marked.write_vectored(&pieces).await.unwrap();
            marked.write_all(&both[written..]).await.unwrap();
        })
        .await;
        assert_eq!(read, both);
        // What a visitor sends is read as it is.
        let (home, mut visitor) = connection().await;
        let mut marked = Marked::new(home, Arc::new(AtomicBool::new(false)));
        visitor.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        visitor.shutdown().await.unwrap();
        let mut read = Vec::new();
        marked.read_to_end(&mut read).await.unwrap();
        assert_eq!(read, b"GET / HTTP/1.1\r\n\r\n");
    }
}
