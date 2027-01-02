//! The proxy on the phone's loopback address: the WebView and the app's own
//! client connect to it as to the home. Every request must show the secret of
//! this start, in the cookie [`COOKIE`] (the WebView's) or the header
//! [`HEADER`] (the app's own client), compared in constant time; the proxy
//! takes the secret out of the request before it forwards it.
//!
//! - **A connection's first request** without the secret is closed without
//!   an answer, within [`FIRST_HEAD_WAIT`]; at most [`STRANGERS`] connections
//!   that have not shown it are held at once, a further one is closed at once.
//!   So another program on the phone can neither use up the process's sockets
//!   nor learn from the port that the phone is paired.
//! - **Once shown,** the connection is carried through a link of its own
//!   ([`Opener`]), and the proxy reads every later request's head on it: it
//!   follows each request's body (`Content-Length` or chunked) to find the
//!   next head. A later request without the secret ends the connection with
//!   `403`, after the answer under way.
//! - **A WebSocket** (`Upgrade: websocket`, a connection's first request
//!   only): once the home answers `101`, both ways are carried byte for byte
//!   and no head is read again; any other answer ends the connection after it.
//! - A connection that moves no byte either way for [`IDLE`] is closed, as an
//!   HTTP server closes one kept alive; a WebSocket is not.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zeroize::Zeroize;

/// The cookie the WebView sends the start's secret in.
pub const COOKIE: &str = "homesm_link";
/// The header the app's own client sends it in.
pub const HEADER: &str = "x-homesm-link";
/// The longest head of a request read.
pub const MAX_HEAD: usize = 16 * 1024;
/// The longest line of a chunked body's framing.
pub const MAX_CHUNK_LINE: usize = 4096;
/// How long a new connection may take to send its first request's head.
pub const FIRST_HEAD_WAIT: Duration = Duration::from_secs(2);
/// Connections held at once that have not shown the secret yet.
pub const STRANGERS: usize = 32;
/// A connection that is not a WebSocket is closed after this long without a byte either way.
pub const IDLE: Duration = Duration::from_secs(30);
/// How long the answer under way may take before a refused later request is told.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// The answer to a later request without the secret.
pub const FORBIDDEN: &[u8] =
    b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\nForbidden\n";

/// The secret of this start: 32 random bytes, as base64url without padding.
/// Never printed, wiped when dropped.
pub struct StartSecret(String);

impl StartSecret {
    /// A new one from the system's random source.
    ///
    /// # Errors
    /// The random source failed.
    pub fn random() -> Result<StartSecret, homesm_link::Error> {
        Ok(StartSecret(homesm_link::Secret::random()?.to_b64()))
    }

    /// The text the app sets as the cookie and the header.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// Whether `shown` is this secret, in constant time.
    pub fn is(&self, shown: &[u8]) -> bool {
        aws_lc_rs::constant_time::verify_slices_are_equal(self.0.as_bytes(), shown).is_ok()
    }
}

impl Drop for StartSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for StartSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StartSecret(..)")
    }
}

/// Where the head ends in `bytes`: just after its empty line.
pub fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// The header lines of a request's head, without the request line.
fn headers(head: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    head.split(|b| *b == b'\n')
        .skip(1)
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .filter_map(|line| {
            let colon = line.iter().position(|b| *b == b':')?;
            Some((&line[..colon], line[colon + 1..].trim_ascii()))
        })
}

fn cookie_value(pair: &[u8]) -> Option<&[u8]> {
    pair.trim_ascii()
        .strip_prefix(COOKIE.as_bytes())
        .and_then(|r| r.strip_prefix(b"="))
}

/// Whether the head shows `secret`: in the header [`HEADER`] or the cookie
/// [`COOKIE`], of any of their lines.
pub fn shows_secret(head: &[u8], secret: &StartSecret) -> bool {
    let mut shown = false;
    for (name, value) in headers(head) {
        if name.eq_ignore_ascii_case(HEADER.as_bytes()) {
            shown |= secret.is(value);
        } else if name.eq_ignore_ascii_case(b"cookie") {
            for pair in value.split(|b| *b == b';') {
                if let Some(v) = cookie_value(pair) {
                    shown |= secret.is(v);
                }
            }
        }
    }
    shown
}

/// The head without the secret: no [`HEADER`] line, no [`COOKIE`] in a
/// `Cookie` line (a line left empty goes).
pub fn strip_secret(head: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len());
    let body = head.strip_suffix(b"\r\n\r\n").unwrap_or(head);
    for (i, line) in body.split(|b| *b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if i > 0
            && let Some(colon) = line.iter().position(|b| *b == b':')
        {
            let name = &line[..colon];
            if name.eq_ignore_ascii_case(HEADER.as_bytes()) {
                continue;
            }
            if name.eq_ignore_ascii_case(b"cookie") {
                let kept: Vec<&[u8]> = line[colon + 1..]
                    .split(|b| *b == b';')
                    .map(<[u8]>::trim_ascii)
                    .filter(|p| !p.is_empty() && cookie_value(p).is_none())
                    .collect();
                if kept.is_empty() {
                    continue;
                }
                out.extend_from_slice(name);
                out.extend_from_slice(b": ");
                out.extend_from_slice(&kept.join(&b"; "[..]));
                out.extend_from_slice(b"\r\n");
                continue;
            }
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// Whether the request asks to become a WebSocket (`Upgrade: websocket`).
pub fn is_upgrade(head: &[u8]) -> bool {
    headers(head).any(|(name, value)| {
        name.eq_ignore_ascii_case(b"upgrade") && value.eq_ignore_ascii_case(b"websocket")
    })
}

/// How a request's body is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// None, or a `Content-Length` of this many bytes.
    Length(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
}

/// The body's framing by the head; none for a head whose framing cannot be
/// trusted (another transfer coding, both headers, lengths that differ),
/// which ends the connection.
pub fn body_of(head: &[u8]) -> Option<Body> {
    let mut length: Option<u64> = None;
    let mut chunked = false;
    let mut coded = false;
    for (name, value) in headers(head) {
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            coded = true;
            let last = value.split(|b| *b == b',').next_back().map(<[u8]>::trim_ascii);
            chunked = last.is_some_and(|l| l.eq_ignore_ascii_case(b"chunked"));
            if !chunked {
                return None;
            }
        } else if name.eq_ignore_ascii_case(b"content-length") {
            let n: u64 = std::str::from_utf8(value).ok()?.parse().ok()?;
            if length.is_some_and(|l| l != n) {
                return None;
            }
            length = Some(n);
        }
    }
    match (coded, length) {
        (true, Some(_)) => None,
        (true, None) if chunked => Some(Body::Chunked),
        (true, None) => None,
        (false, l) => Some(Body::Length(l.unwrap_or(0))),
    }
}

/// A connection's reading side with what was read and not used yet.
pub struct Reader<R> {
    inner: R,
    buf: Vec<u8>,
    /// When a byte last moved, either way (milliseconds since `base`).
    last: Arc<AtomicU64>,
    /// When a request was last passed on whole.
    sent: AtomicU64,
    base: tokio::time::Instant,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(inner: R) -> Reader<R> {
        Reader {
            inner,
            buf: Vec::new(),
            last: Arc::new(AtomicU64::new(0)),
            sent: AtomicU64::new(0),
            base: tokio::time::Instant::now(),
        }
    }

    /// More bytes into the buffer; 0 at the end.
    async fn fill(&mut self) -> std::io::Result<usize> {
        let mut chunk = [0u8; 8192];
        let n = self.inner.read(&mut chunk).await?;
        if n > 0 {
            self.buf.extend_from_slice(&chunk[..n]);
            self.last.store(since(self.base), Ordering::Relaxed);
        }
        Ok(n)
    }

    /// The next request's head, taken from the buffer; none when the
    /// connection ended first or the head is longer than [`MAX_HEAD`].
    ///
    /// # Errors
    /// The connection failed.
    pub async fn head(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(end) = head_end(&self.buf) {
                if end > MAX_HEAD {
                    return Ok(None);
                }
                return Ok(Some(self.buf.drain(..end).collect()));
            }
            if self.buf.len() > MAX_HEAD {
                return Ok(None);
            }
            if self.fill().await? == 0 {
                return Ok(None);
            }
        }
    }

    /// One line through its CRLF, at most `max` bytes; none at the end.
    async fn line(&mut self, max: usize) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(i) = self.buf.windows(2).position(|w| w == b"\r\n") {
                return Ok(Some(self.buf.drain(..i + 2).collect()));
            }
            if self.buf.len() > max || self.fill().await? == 0 {
                return Ok(None);
            }
        }
    }

    /// Passes `n` bytes on to `out`; false when the connection ended first.
    async fn pass<W: AsyncWrite + Unpin>(&mut self, mut n: u64, out: &mut W) -> std::io::Result<bool> {
        while n > 0 {
            if self.buf.is_empty() && self.fill().await? == 0 {
                return Ok(false);
            }
            let take = usize::try_from(n).unwrap_or(usize::MAX).min(self.buf.len());
            out.write_all(&self.buf[..take]).await?;
            self.buf.drain(..take);
            n -= take as u64;
        }
        Ok(true)
    }

    /// Passes a request's body on, framed as `body` says; false when it is
    /// not one (the connection then ends).
    async fn pass_body<W: AsyncWrite + Unpin>(&mut self, body: Body, out: &mut W) -> std::io::Result<bool> {
        match body {
            Body::Length(n) => self.pass(n, out).await,
            Body::Chunked => loop {
                let Some(line) = self.line(MAX_CHUNK_LINE).await? else {
                    return Ok(false);
                };
                let size = line[..line.len() - 2]
                    .split(|b| *b == b';')
                    .next()
                    .and_then(|s| std::str::from_utf8(s.trim_ascii()).ok())
                    .and_then(|s| u64::from_str_radix(s, 16).ok());
                let Some(size) = size else {
                    return Ok(false);
                };
                out.write_all(&line).await?;
                if size == 0 {
                    // Trailers, up to the empty line.
                    loop {
                        let Some(t) = self.line(MAX_CHUNK_LINE).await? else {
                            return Ok(false);
                        };
                        out.write_all(&t).await?;
                        if t == b"\r\n" {
                            return Ok(true);
                        }
                    }
                }
                if !self.pass(size + 2, out).await? {
                    return Ok(false);
                }
            },
        }
    }
}

/// How the requests of a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The connection ended.
    Done,
    /// No byte moved either way for [`IDLE`].
    Quiet,
    /// A request without the secret, or a WebSocket after the first request:
    /// the answer under way is let through, then `403`.
    Refused,
    /// A body whose framing is not one, or a head too long: closed.
    Broken,
}

/// Passes requests on to `out` after `first` (whose head showed the
/// secret): each head without the secret, each body as framed, until the
/// connection ends, goes quiet for [`IDLE`] (both ways, `last` the time of
/// the last byte), or a request fails.
pub async fn pass_requests<R, W>(
    reader: &mut Reader<R>,
    first: Vec<u8>,
    out: &mut W,
    secret: &StartSecret,
) -> std::io::Result<Ended>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut head = first;
    loop {
        let Some(body) = body_of(&head) else {
            return Ok(Ended::Broken);
        };
        out.write_all(&strip_secret(&head)).await?;
        if !reader.pass_body(body, out).await? {
            return Ok(Ended::Broken);
        }
        out.flush().await?;
        reader.sent.store(since(reader.base), Ordering::Relaxed);
        let (last, base) = (reader.last.clone(), reader.base);
        let next = tokio::select! {
            h = reader.head() => h?,
            () = quiet(last, base) => return Ok(Ended::Quiet),
        };
        let Some(next) = next else {
            return Ok(if reader.buf.is_empty() {
                Ended::Done
            } else {
                Ended::Broken
            });
        };
        if !shows_secret(&next, secret) || is_upgrade(&next) {
            return Ok(Ended::Refused);
        }
        head = next;
    }
}

/// Milliseconds since `base`.
fn since(base: tokio::time::Instant) -> u64 {
    u64::try_from(base.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Returns once no byte moved for [`IDLE`].
async fn quiet(last: Arc<AtomicU64>, base: tokio::time::Instant) {
    let idle = u64::try_from(IDLE.as_millis()).unwrap_or(u64::MAX);
    loop {
        let quiet = since(base).saturating_sub(last.load(Ordering::Relaxed));
        if quiet >= idle {
            return;
        }
        tokio::time::sleep(Duration::from_millis(idle - quiet)).await;
    }
}

/// What opens a link for a connection the proxy took: its connection inside,
/// and the place it holds among the library's links, or none.
pub trait Opener: Send + Sync + 'static {
    fn open(
        self: Arc<Self>,
    ) -> impl std::future::Future<Output = Option<(crate::LinkStream, tokio::sync::OwnedSemaphorePermit)>> + Send;
}

/// Serves the proxy on `listener` until the task is aborted; each
/// connection it took ends when `stop`'s sender is dropped.
pub async fn serve<O: Opener>(
    listener: TcpListener,
    secret: Arc<StartSecret>,
    opener: Arc<O>,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    let strangers = Arc::new(tokio::sync::Semaphore::new(STRANGERS));
    loop {
        let Ok((c, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        // Beyond the strangers held, closed at once.
        let Ok(place) = strangers.clone().try_acquire_owned() else {
            drop(c);
            continue;
        };
        let _ = c.set_nodelay(true);
        let (secret, opener, mut stop) = (secret.clone(), opener.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = one(c, place, &secret, opener) => {}
                _ = stop.changed() => {}
            }
        });
    }
}

async fn one<O: Opener>(
    c: TcpStream,
    place: tokio::sync::OwnedSemaphorePermit,
    secret: &StartSecret,
    opener: Arc<O>,
) {
    let (read, mut write) = c.into_split();
    let mut reader = Reader::new(read);
    // A stranger is closed unanswered: no head in time, or no secret.
    let first = match tokio::time::timeout(FIRST_HEAD_WAIT, reader.head()).await {
        Ok(Ok(Some(h))) => h,
        _ => return,
    };
    if !shows_secret(&first, secret) {
        return;
    }
    drop(place);
    // No link: closed unanswered, as when the home does not answer, and the app says so.
    let Some((link, _link_place)) = opener.open().await else {
        return;
    };
    let (mut from_home, mut to_home) = tokio::io::split(link);
    if is_upgrade(&first) {
        websocket(reader, write, from_home, to_home, first).await;
        return;
    }
    let last = reader.last.clone();
    let base = reader.base;
    let home_last = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(tokio::sync::Notify::new());
    // The home's answers, byte for byte, until the home ends or is told to stop.
    let mut answers = {
        let (home_last, stop) = (home_last.clone(), stop.clone());
        tokio::spawn(async move {
            let mut buf = [0u8; 16 * 1024];
            loop {
                tokio::select! {
                    r = from_home.read(&mut buf) => match r {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if write.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                            let now = since(base);
                            last.store(now, Ordering::Relaxed);
                            home_last.store(now, Ordering::Relaxed);
                        }
                    },
                    () = stop.notified() => break,
                }
            }
            write
        })
    };
    let _ends = Task(Some(answers.abort_handle()));
    let ended = tokio::select! {
        r = pass_requests(&mut reader, first, &mut to_home, secret) => r,
        // The home ended the connection: so does the proxy, after the answers.
        w = &mut answers => {
            if let Ok(mut w) = w {
                let _ = w.shutdown().await;
            }
            return;
        }
    };
    let tell = match ended {
        Ok(Ended::Refused) => true,
        Ok(Ended::Done) => false,
        // Quiet, or broken: nothing is under way that is let through.
        _ => return,
    };
    // The answer under way is let through: it has begun after the last
    // request was passed on, and the home has been quiet since (the half of
    // the connection to the home stays open, which a server may take for the
    // end of the request).
    let sent = reader.sent.load(Ordering::Relaxed);
    let until = tokio::time::Instant::now() + ANSWER_WAIT;
    while tokio::time::Instant::now() < until && !answers.is_finished() {
        let h = home_last.load(Ordering::Relaxed);
        if h >= sent && since(base).saturating_sub(h) >= ANSWERED_QUIET_MS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.notify_one();
    if let Ok(Ok(mut write)) = tokio::time::timeout(Duration::from_secs(1), &mut answers).await {
        if tell {
            let _ = write.write_all(FORBIDDEN).await;
        }
        let _ = write.shutdown().await;
    }
}

/// The home's answer is taken as whole once it has sent nothing for this long.
const ANSWERED_QUIET_MS: u64 = 300;

/// A task that ends when this is dropped.
struct Task(Option<tokio::task::AbortHandle>);

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            t.abort();
        }
    }
}

/// A WebSocket's opening: the request, the home's answer; after `101`, both
/// ways byte for byte; after any other answer, the rest of it and the end.
async fn websocket<R, W, H, T>(
    mut reader: Reader<R>,
    mut write: W,
    from_home: H,
    mut to_home: T,
    first: Vec<u8>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    H: AsyncRead + Unpin,
    T: AsyncWrite + Unpin,
{
    let Some(Body::Length(n)) = body_of(&first) else {
        return;
    };
    if to_home.write_all(&strip_secret(&first)).await.is_err()
        || !reader.pass(n, &mut to_home).await.unwrap_or(false)
        || to_home.flush().await.is_err()
    {
        return;
    }
    let mut home = Reader::new(from_home);
    let Ok(Ok(Some(answer))) = tokio::time::timeout(IDLE, home.head()).await else {
        return;
    };
    if write.write_all(&answer).await.is_err() {
        return;
    }
    let switched = answer.starts_with(b"HTTP/1.1 101");
    // What came with the answer.
    if write.write_all(&std::mem::take(&mut home.buf)).await.is_err() {
        return;
    }
    if !switched {
        // The rest of the answer, and no further request.
        let _ = tokio::time::timeout(ANSWER_WAIT, tokio::io::copy(&mut home.inner, &mut write)).await;
        let _ = write.shutdown().await;
        return;
    }
    if to_home.write_all(&std::mem::take(&mut reader.buf)).await.is_err() {
        return;
    }
    let up = tokio::io::copy(&mut reader.inner, &mut to_home);
    let down = tokio::io::copy(&mut home.inner, &mut write);
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}
