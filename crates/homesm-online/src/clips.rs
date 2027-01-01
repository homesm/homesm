//! Speech clips, served on this machine only (the module protocol's
//! "Speech clips"; `docs/modules/online.md`, "A voice from ElevenLabs").
//!
//! A clip a voice made is kept in memory and served at
//! `http://127.0.0.1:<port>/s/<token>.mp3`, the token 32 random characters
//! (160 bits), to the core, which passes it on to the home's speakers at an
//! address of its own. A clip is kept for [`KEPT_FOR`] after it was last
//! asked for, then let go on an exact timer; the same text in the same voice
//! asked again within that time is the same clip, and nothing is asked of
//! the service. At most [`HELD`] clips and [`HELD_BYTES`] in all are kept,
//! the oldest let go for a new one, each at most [`MAX_CLIP`]. The port is
//! opened, on the loopback address and a port the system picks, when the
//! first clip is kept. `GET` and `HEAD` are answered, with one byte range
//! (`Range: bytes=…`) when asked for, as speakers ask; [`CONNECTIONS`] at
//! once, one request per connection, a request head of 8 KiB, [`TIMEOUT`]
//! per connection.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode, header};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

/// The largest clip taken from the service.
pub const MAX_CLIP: usize = 2 * 1024 * 1024;
/// Clips kept at once.
pub const HELD: usize = 8;
/// The bytes of every clip kept, together.
pub const HELD_BYTES: usize = 6 * 1024 * 1024;
/// How long a clip is kept after it was last asked for.
pub const KEPT_FOR: Duration = Duration::from_secs(15 * 60);
/// Connections served at once.
pub const CONNECTIONS: usize = 4;
/// The time one connection may take, from its first byte to its last.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// Random characters in a clip's token (5 bits each).
const TOKEN: usize = 32;

/// Whether a body is an MP3 file: an ID3 tag or an MPEG audio frame first.
pub fn is_mp3(body: &[u8]) -> bool {
    body.starts_with(b"ID3") || (body.len() > 1 && body[0] == 0xFF && body[1] & 0xE0 == 0xE0)
}

/// How long an MP3 file plays, in seconds, from the bit rate of its first
/// frame (the service's clips have one bit rate throughout); `fallback_kbps`
/// when no frame can be read.
pub fn duration(mp3: &[u8], fallback_kbps: u32) -> f64 {
    // An ID3v2 tag first: ten bytes and its size, in seven bits a byte.
    let mut at = 0usize;
    if mp3.starts_with(b"ID3") && mp3.len() >= 10 {
        let size = mp3[6..10]
            .iter()
            .fold(0usize, |s, b| (s << 7) | usize::from(b & 0x7F));
        at = 10 + size + if mp3[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let kbps = mp3
        .get(at..at + 4)
        .and_then(|h| frame_kbps([h[0], h[1], h[2], h[3]]))
        .unwrap_or(fallback_kbps)
        .max(8);
    let audio = mp3.len().saturating_sub(at.min(mp3.len()));
    let s = (audio as f64 * 8.0) / (f64::from(kbps) * 1000.0);
    (s * 10.0).round() / 10.0
}

/// The bit rate of an MPEG audio frame header, layer III (MPEG-1, 2 and 2.5).
fn frame_kbps(h: [u8; 4]) -> Option<u32> {
    if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (h[1] >> 3) & 0b11; // 3: MPEG-1, 2: MPEG-2, 0: MPEG-2.5
    let layer = (h[1] >> 1) & 0b11; // 1: layer III
    let index = usize::from(h[2] >> 4);
    if layer != 1 || version == 1 || index == 0 || index == 15 {
        return None;
    }
    const V1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    Some(if version == 3 { V1[index] } else { V2[index] })
}

struct Held {
    /// What it was made of: the voice and the text.
    key: String,
    token: String,
    mp3: Bytes,
    duration: f64,
    /// The timer that lets it go.
    timer: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    held: Mutex<VecDeque<Held>>,
    /// The port the clips are served on, once it is open.
    port: Mutex<Option<u16>>,
}

/// A clip kept: its address on this machine and how long it plays.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub address: String,
    pub duration: f64,
    pub bytes: usize,
}

/// The clips the module serves. Cheap to clone.
#[derive(Clone, Default)]
pub struct Clips(Arc<Inner>);

impl Clips {
    fn held(&self) -> std::sync::MutexGuard<'_, VecDeque<Held>> {
        self.0.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The clip made of `key` when one is kept: its time starts again.
    pub fn find(&self, key: &str) -> Option<Kept> {
        let port = (*self.0.port.lock().unwrap_or_else(|p| p.into_inner()))?;
        let mut held = self.held();
        let i = held.iter().position(|h| h.key == key)?;
        let mut h = held.remove(i)?;
        h.timer.abort();
        h.timer = self.timer(&h.token);
        let kept = Kept {
            address: address(port, &h.token),
            duration: h.duration,
            bytes: h.mp3.len(),
        };
        held.push_back(h);
        Some(kept)
    }

    /// Keeps a clip made of `key` and answers its address; the first opens
    /// the port.
    pub fn keep(&self, key: &str, mp3: Bytes, duration: f64) -> Result<Kept, String> {
        if !is_mp3(&mp3) {
            return Err("the answer is no MP3 file".into());
        }
        if mp3.len() > MAX_CLIP {
            return Err(format!("the clip is larger than {} MiB", MAX_CLIP >> 20));
        }
        let port = self.port()?;
        let token = homesm_base::ids::random(TOKEN);
        let timer = self.timer(&token);
        let mut held = self.held();
        held.retain(|h| {
            let same = h.key == key;
            if same {
                h.timer.abort();
            }
            !same
        });
        while held.len() >= HELD
            || (!held.is_empty() && held.iter().map(|h| h.mp3.len()).sum::<usize>() + mp3.len() > HELD_BYTES)
        {
            if let Some(old) = held.pop_front() {
                old.timer.abort();
            }
        }
        let kept = Kept {
            address: address(port, &token),
            duration,
            bytes: mp3.len(),
        };
        held.push_back(Held {
            key: key.to_owned(),
            token,
            mp3,
            duration,
            timer,
        });
        Ok(kept)
    }

    fn timer(&self, token: &str) -> JoinHandle<()> {
        let me = self.clone();
        let t = token.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(KEPT_FOR).await;
            me.held().retain(|h| h.token != t);
        })
    }

    /// The clip of a token.
    fn get(&self, token: &str) -> Option<Bytes> {
        self.held()
            .iter()
            .find(|h| h.token == token)
            .map(|h| h.mp3.clone())
    }

    /// Clips kept now.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.held().len()
    }

    /// Their bytes together.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.held().iter().map(|h| h.mp3.len()).sum()
    }

    /// The port, opened at the first call.
    fn port(&self) -> Result<u16, String> {
        let mut port = self.0.port.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(p) = *port {
            return Ok(p);
        }
        let l = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .and_then(|l| {
                l.set_nonblocking(true)?;
                Ok(l)
            })
            .map_err(|e| format!("the port for speech clips cannot be opened: {e}"))?;
        let p = l
            .local_addr()
            .map_err(|e| format!("the port for speech clips cannot be read: {e}"))?
            .port();
        let l =
            TcpListener::from_std(l).map_err(|e| format!("the port for speech clips cannot be used: {e}"))?;
        tracing::info!("speech clips are served on 127.0.0.1:{p}");
        tokio::spawn(serve(l, self.clone()));
        *port = Some(p);
        Ok(p)
    }
}

fn address(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/s/{token}.mp3")
}

async fn serve(listener: TcpListener, clips: Clips) {
    let permits = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                tracing::debug!("speech clips: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let clips = clips.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let clips = clips.clone();
                async move { Ok::<_, Infallible>(answer(&req, &clips)) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(8 * 1024)
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(TIMEOUT, conn).await;
            drop(permit);
        });
    }
}

/// One byte range of a body of `len` bytes, as `Range: bytes=…` asks:
/// `a-b`, `a-` or `-n`. `None` for a range that is not one of these, or
/// does not fit.
pub fn byte_range(range: &str, len: usize) -> Option<(usize, usize)> {
    let spec = range.trim().strip_prefix("bytes=")?.trim();
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (first, last) = if a.is_empty() {
        let n: usize = b.parse().ok().filter(|n| *n > 0)?;
        (len.saturating_sub(n), len - 1)
    } else {
        let first: usize = a.parse().ok()?;
        let last = if b.is_empty() {
            len - 1
        } else {
            b.parse::<usize>().ok()?.min(len - 1)
        };
        (first, last)
    };
    (first <= last && first < len).then_some((first, last))
}

fn answer(req: &Request<Incoming>, clips: &Clips) -> Response<Full<Bytes>> {
    let head = req.method() == hyper::Method::HEAD;
    let found = (req.method() == hyper::Method::GET || head)
        .then(|| req.uri().path().strip_prefix("/s/")?.strip_suffix(".mp3"))
        .flatten()
        .and_then(|t| clips.get(t));
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
    let mut r = match found {
        Some(mp3) => {
            let len = mp3.len();
            let (status, body, content_range) = match range {
                None => (StatusCode::OK, mp3, None),
                Some(spec) => match byte_range(spec, len) {
                    Some((a, b)) => (
                        StatusCode::PARTIAL_CONTENT,
                        mp3.slice(a..=b),
                        Some(format!("bytes {a}-{b}/{len}")),
                    ),
                    None => (
                        StatusCode::RANGE_NOT_SATISFIABLE,
                        Bytes::new(),
                        Some(format!("bytes */{len}")),
                    ),
                },
            };
            let length = body.len();
            let mut r = Response::new(Full::new(if head { Bytes::new() } else { body }));
            *r.status_mut() = status;
            let h = r.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("audio/mpeg"),
            );
            h.insert(header::ACCEPT_RANGES, header::HeaderValue::from_static("bytes"));
            h.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            if let Ok(v) = header::HeaderValue::from_str(&length.to_string()) {
                h.insert(header::CONTENT_LENGTH, v);
            }
            if let Some(cr) = content_range.and_then(|c| header::HeaderValue::from_str(&c).ok()) {
                h.insert(header::CONTENT_RANGE, cr);
            }
            r
        }
        None => {
            let mut r = Response::new(Full::new(Bytes::new()));
            *r.status_mut() = StatusCode::NOT_FOUND;
            r
        }
    };
    r.headers_mut()
        .insert(header::CONNECTION, header::HeaderValue::from_static("close"));
    r
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// MPEG-1 layer III frames at 64 kbit/s and 44.1 kHz: `n` bytes of them.
    pub fn mp3(n: usize) -> Bytes {
        let mut v = vec![0xFF, 0xFB, 0x50, 0xC4];
        v.resize(n, 0);
        Bytes::from(v)
    }

    async fn fetch(address: &str, method: &str, extra: &str) -> String {
        let rest = address.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        s.write_all(format!("{method} /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn mp3_files_and_their_length() {
        assert!(is_mp3(b"ID3\x04\x00"));
        assert!(is_mp3(&[0xFF, 0xFB, 0x50]));
        assert!(!is_mp3(b"{\"detail\":"));
        // 64 kbit/s: 8,000 bytes a second.
        assert_eq!(duration(&mp3(20_000), 128), 2.5);
        // An ID3 tag of 100 bytes before the frames is not audio.
        let mut tagged = b"ID3\x04\x00\x00\x00\x00\x00\x64".to_vec();
        tagged.resize(110, 0);
        tagged.extend_from_slice(&mp3(16_000));
        assert_eq!(duration(&tagged, 128), 2.0);
        // 128 kbit/s (index 9).
        let mut v = vec![0xFF, 0xFB, 0x90, 0x64];
        v.resize(32_000, 0);
        assert_eq!(duration(&v, 64), 2.0);
        // No frame to read: the fallback.
        assert_eq!(duration(b"ID3\x04\x00\x00\x00\x00\x00\x00", 64), 0.0);
        assert_eq!(frame_kbps([0xFF, 0xF3, 0x80, 0x00]), Some(64), "MPEG-2");
        assert_eq!(frame_kbps([0xFF, 0xFD, 0x50, 0x00]), None, "layer II");
    }

    #[test]
    fn ranges_as_speakers_ask() {
        assert_eq!(byte_range("bytes=0-", 100), Some((0, 99)));
        assert_eq!(byte_range("bytes=10-19", 100), Some((10, 19)));
        assert_eq!(byte_range("bytes=90-200", 100), Some((90, 99)));
        assert_eq!(byte_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(byte_range("bytes=100-", 100), None);
        assert_eq!(byte_range("bytes=5-1", 100), None);
        assert_eq!(byte_range("bytes=0-1,5-6", 100), None);
        assert_eq!(byte_range("items=0-1", 100), None);
    }

    #[tokio::test]
    async fn a_clip_is_served_whole_in_part_and_once_for_the_same_text() {
        let c = Clips::default();
        assert!(
            c.keep("v|x", Bytes::from_static(b"<html>"), 1.0).is_err(),
            "no MP3"
        );
        assert!(c.keep("v|x", mp3(MAX_CLIP + 1), 1.0).is_err(), "too large");
        let k = c.keep("v|hello", mp3(1000), 0.1).unwrap();
        assert!(
            k.address.starts_with("http://127.0.0.1:") && k.address.ends_with(".mp3"),
            "{k:?}"
        );
        let token = k.address.rsplit('/').next().unwrap().trim_end_matches(".mp3");
        assert_eq!(token.len(), TOKEN);
        let got = fetch(&k.address, "GET", "").await;
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        let low = got.to_ascii_lowercase();
        assert!(low.contains("content-type: audio/mpeg"), "{got}");
        assert!(low.contains("content-length: 1000"), "{got}");
        assert!(low.contains("accept-ranges: bytes"), "{got}");
        let part = fetch(&k.address, "GET", "Range: bytes=0-99\r\n").await;
        assert!(part.starts_with("HTTP/1.1 206"), "{part}");
        assert!(
            part.to_ascii_lowercase()
                .contains("content-range: bytes 0-99/1000"),
            "{part}"
        );
        assert!(
            part.to_ascii_lowercase().contains("content-length: 100"),
            "{part}"
        );
        let head = fetch(&k.address, "HEAD", "").await;
        assert!(
            head.starts_with("HTTP/1.1 200") && head.to_ascii_lowercase().contains("content-length: 1000"),
            "{head}"
        );
        let bad = fetch(&k.address, "GET", "Range: bytes=2000-\r\n").await;
        assert!(bad.starts_with("HTTP/1.1 416"), "{bad}");
        let other = k.address.replace(token, &"a".repeat(TOKEN));
        assert!(fetch(&other, "GET", "").await.starts_with("HTTP/1.1 404"));
        // The same text in the same voice: the same clip.
        assert_eq!(c.find("v|hello"), Some(k.clone()));
        assert_eq!(c.find("w|hello"), None);
    }

    #[tokio::test]
    async fn at_most_eight_are_kept_and_each_for_fifteen_minutes() {
        let c = Clips::default();
        let first = c.keep("0", mp3(10), 0.0).unwrap();
        for i in 1..=HELD {
            c.keep(&i.to_string(), mp3(10), 0.0).unwrap();
        }
        assert_eq!(c.len(), HELD);
        assert!(
            fetch(&first.address, "GET", "").await.starts_with("HTTP/1.1 404"),
            "the oldest went"
        );
        // The bytes together are bounded too.
        let big = HELD_BYTES / 4 + 1;
        let first_big = c.keep("big0", mp3(big), 0.0).unwrap();
        for i in 1..4 {
            c.keep(&format!("big{i}"), mp3(big), 0.0).unwrap();
        }
        assert!(c.bytes() <= HELD_BYTES, "{}", c.bytes());
        assert_eq!(c.len(), 3, "the small ones and the first big one went");
        assert!(
            fetch(&first_big.address, "GET", "")
                .await
                .starts_with("HTTP/1.1 404")
        );
        tokio::time::pause();
        tokio::time::advance(KEPT_FOR + Duration::from_secs(1)).await;
        for _ in 0..10 {
            if c.len() == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(c.len(), 0, "let go after fifteen minutes");
    }
}
