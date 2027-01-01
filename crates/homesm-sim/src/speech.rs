//! The simulated voice's clips: silence as long as the text would take to
//! say, served on this machine as the online module serves its clips
//! (`http://127.0.0.1:<port>/s/<token>.mp3`), so that a real speaker given
//! one through the core plays something. At most [`HELD`] clips, each for
//! [`KEPT_FOR`]; [`CONNECTIONS`] at once, one request each, a request head
//! of 8 KiB read within 5 s. A clip is made of silent MPEG-1 layer III
//! frames (mono, 44.1 kHz, 64 kbit/s), 208 bytes each.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// Clips kept at once; the oldest goes for a new one.
pub const HELD: usize = 4;
pub const KEPT_FOR: Duration = Duration::from_secs(10 * 60);
pub const CONNECTIONS: usize = 4;
/// Seconds of speech a character takes, and the longest clip.
const PER_CHAR: f64 = 0.07;
const LONGEST: f64 = 70.0;
/// One frame of 1,152 samples at 44.1 kHz.
const FRAME_S: f64 = 1152.0 / 44100.0;
const FRAME: usize = 208;
const HEADER: [u8; 4] = [0xFF, 0xFB, 0x50, 0xC4];

#[derive(Default)]
struct Inner {
    port: Option<u16>,
    /// Token, frames, until when.
    held: VecDeque<(String, usize, Instant)>,
}

#[derive(Clone, Default)]
pub struct Clips(Arc<Mutex<Inner>>);

impl Clips {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A clip for a text: its address and how long it plays, in seconds.
    pub fn keep(&self, text: &str) -> Result<(String, f64), String> {
        let seconds = (text.chars().count() as f64 * PER_CHAR).clamp(1.0, LONGEST);
        let frames = (seconds / FRAME_S).ceil() as usize;
        let port = self.port()?;
        let token = homesm_base::ids::random(32);
        let now = Instant::now();
        let mut i = self.inner();
        i.held.retain(|(_, _, until)| *until > now);
        while i.held.len() >= HELD {
            i.held.pop_front();
        }
        i.held.push_back((token.clone(), frames, now + KEPT_FOR));
        let duration = (frames as f64 * FRAME_S * 10.0).round() / 10.0;
        Ok((format!("http://127.0.0.1:{port}/s/{token}.mp3"), duration))
    }

    fn frames(&self, token: &str) -> Option<usize> {
        let now = Instant::now();
        self.inner()
            .held
            .iter()
            .find(|(t, _, until)| t == token && *until > now)
            .map(|(_, f, _)| *f)
    }

    fn port(&self) -> Result<u16, String> {
        let mut i = self.inner();
        if let Some(p) = i.port {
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
        tokio::spawn(serve(l, self.clone()));
        i.port = Some(p);
        Ok(p)
    }
}

/// `n` silent frames.
fn silence(n: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(n * FRAME);
    for _ in 0..n {
        v.extend_from_slice(&HEADER);
        v.resize(v.len() + FRAME - HEADER.len(), 0);
    }
    v
}

async fn serve(listener: TcpListener, clips: Clips) {
    let permits = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let Ok((mut s, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let clips = clips.clone();
        tokio::spawn(async move {
            let mut head = Vec::new();
            let mut b = [0u8; 1024];
            let read = tokio::time::timeout(Duration::from_secs(5), async {
                while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8 * 1024 {
                    match s.read(&mut b).await {
                        Ok(0) | Err(_) => return false,
                        Ok(n) => head.extend_from_slice(&b[..n]),
                    }
                }
                true
            })
            .await;
            if read == Ok(true) {
                let line = String::from_utf8_lossy(&head)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let mut words = line.split(' ');
                let method = words.next().unwrap_or_default();
                let frames = words
                    .next()
                    .and_then(|p| p.strip_prefix("/s/")?.strip_suffix(".mp3"))
                    .and_then(|t| clips.frames(t))
                    .filter(|_| method == "GET" || method == "HEAD");
                let out = match frames {
                    Some(n) => {
                        let body = silence(n);
                        let mut out = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        if method == "GET" {
                            out.extend(body);
                        }
                        out
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                    }
                };
                let _ = tokio::time::timeout(Duration::from_secs(30), s.write_all(&out)).await;
            }
            drop(permit);
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn a_clip_of_silence_as_long_as_the_text() {
        let c = Clips::default();
        let (a, d) = c.keep(&"x".repeat(50)).unwrap();
        assert!(a.starts_with("http://127.0.0.1:") && a.ends_with(".mp3"), "{a}");
        assert_eq!(d, 3.5);
        let rest = a.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
        let body = &out[out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..];
        assert_eq!(body.len() % FRAME, 0);
        assert_eq!(&body[..4], &HEADER);
        // 64 kbit/s: the bytes say the same length.
        assert!(((body.len() * 8) as f64 / 64_000.0 - d).abs() < 0.1);
        for _ in 0..HELD {
            c.keep("y").unwrap();
        }
        assert!(
            c.frames(path.trim_start_matches("s/").trim_end_matches(".mp3"))
                .is_none(),
            "the oldest went"
        );
    }
}
