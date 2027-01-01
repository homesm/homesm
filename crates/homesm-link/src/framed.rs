//! The inside layer after its handshake: each direction a stream of Noise
//! transport messages, each sent as a two-byte big-endian length and the
//! ciphertext (at most 65,535 bytes, so at most 65,519 bytes of plaintext
//! each). A message that does not decrypt, or a length shorter than a tag,
//! ends the connection: every read after it fails.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use homesm_noise::{MAX_MESSAGE, MAX_PLAINTEXT, TAG_LEN, Transport};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A connection inside the link: what is written is encrypted into Noise
/// transport messages, what is read is decrypted from them.
pub struct Framed<S> {
    inner: S,
    transport: Transport,
    /// What came from the connection and is not a whole message yet.
    incoming: Vec<u8>,
    /// Plaintext decrypted and not read yet, from `at`.
    plain: Vec<u8>,
    at: usize,
    /// A message encrypted and not written whole yet, from `sent`.
    outgoing: Vec<u8>,
    sent: usize,
    /// A message failed: the connection is over.
    broken: bool,
}

impl<S> Framed<S> {
    pub(crate) fn new(inner: S, transport: Transport, incoming: Vec<u8>) -> Framed<S> {
        Framed {
            inner,
            transport,
            incoming,
            plain: Vec::new(),
            at: 0,
            outgoing: Vec::new(),
            sent: 0,
            broken: false,
        }
    }

    /// The connection inside the outside layer.
    pub fn get_ref(&self) -> &S {
        &self.inner
    }

    /// The handshake hash of the inside layer: the same on both ends.
    pub fn handshake_hash(&self) -> &[u8] {
        self.transport.handshake_hash()
    }
}

fn broken(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the inside layer: {why}"))
}

impl<S: AsyncRead + Unpin> Framed<S> {
    /// One whole message from `incoming`, decrypted into `plain`; false when
    /// more bytes must come first.
    fn take_message(&mut self) -> io::Result<bool> {
        if self.incoming.len() < 2 {
            return Ok(false);
        }
        let len = usize::from(u16::from_be_bytes([self.incoming[0], self.incoming[1]]));
        if len < TAG_LEN {
            self.broken = true;
            return Err(broken("a message shorter than its tag"));
        }
        if self.incoming.len() < 2 + len {
            return Ok(false);
        }
        let plain = self.transport.decrypt(&self.incoming[2..2 + len]).map_err(|_| {
            self.broken = true;
            broken("a message failed its authentication")
        })?;
        self.incoming.drain(..2 + len);
        self.plain = plain;
        self.at = 0;
        Ok(true)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Framed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            if this.broken {
                return Poll::Ready(Err(broken("the connection is over")));
            }
            if this.at < this.plain.len() {
                let n = (this.plain.len() - this.at).min(buf.remaining());
                buf.put_slice(&this.plain[this.at..this.at + n]);
                this.at += n;
                return Poll::Ready(Ok(()));
            }
            // An empty transport message carries nothing: look for the next.
            if this.take_message()? {
                continue;
            }
            let mut chunk = [0u8; 16 * 1024];
            let mut rb = ReadBuf::new(&mut chunk);
            match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => {
                    let got = rb.filled();
                    if got.is_empty() {
                        // The end: clean only between messages.
                        return if this.incoming.is_empty() {
                            Poll::Ready(Ok(()))
                        } else {
                            Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "the inside layer: the connection ended within a message",
                            )))
                        };
                    }
                    // Never more than one message and the next one's start.
                    if this.incoming.len() + got.len() > 2 * (2 + MAX_MESSAGE) {
                        this.broken = true;
                        return Poll::Ready(Err(broken("too many bytes at once")));
                    }
                    this.incoming.extend_from_slice(got);
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> Framed<S> {
    /// Writes what is waiting in `outgoing`.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.sent < self.outgoing.len() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.outgoing[self.sent..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "the inside layer: the connection takes no more",
                    )));
                }
                Poll::Ready(Ok(n)) => self.sent += n,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        self.outgoing.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Framed<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if this.broken {
            return Poll::Ready(Err(broken("the connection is over")));
        }
        match this.poll_drain(cx) {
            Poll::Ready(Ok(())) => {}
            other => return other.map(|r| r.map(|()| 0)),
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let n = buf.len().min(MAX_PLAINTEXT);
        let cipher = this.transport.encrypt(&buf[..n]).map_err(|e| {
            this.broken = true;
            broken(&e.to_string())
        })?;
        let len = u16::try_from(cipher.len()).map_err(|_| broken("a message too long"))?;
        this.outgoing.extend_from_slice(&len.to_be_bytes());
        this.outgoing.extend_from_slice(&cipher);
        // Written as far as the connection takes it now; the rest at the next
        // write or flush.
        if let Poll::Ready(Err(e)) = this.poll_drain(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match this.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut this.inner).poll_flush(cx),
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match this.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut this.inner).poll_shutdown(cx),
            other => other,
        }
    }
}
