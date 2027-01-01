//! The simulated cameras' still pictures: a `camera.snapshot` keeps one, a
//! file of the module's data folder that the home file names for the light
//! and the season or the fixed JPEG [`STILL`], and serves it on this machine as the module
//! protocol's "Pictures" says (`http://127.0.0.1:<port>/p/<token>.jpg`,
//! the token 32 random characters, 160 bits), so that a program given the
//! address through the core, or the core itself for Chat, fetches a real
//! picture. At most [`HELD`] at once, the oldest let go for a new one; each
//! for [`KEPT_FOR`], then let go on an exact timer. The port is opened, on
//! the loopback address and a port the system picks, at the first picture.
//! [`CONNECTIONS`] at once, one `GET` each, a request head of
//! [`MAX_HEAD`] read within [`HEAD_TIME`], the answer written within
//! [`WRITE_TIME`]; a `DELETE` lets a held picture go at once, anything else
//! but a `GET` of one answers 404.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

/// Pictures kept at once, as the camera module keeps: a rule asks for one
/// picture at a time, and four cover the few asked for together.
pub const HELD: usize = 4;
/// How long a picture is served (the module protocol's 10 minutes).
pub const KEPT_FOR: Duration = Duration::from_secs(10 * 60);
/// Connections served at once: one program fetches each picture once.
pub const CONNECTIONS: usize = 4;
/// The longest request head read: a `GET` line and a few headers.
pub const MAX_HEAD: usize = 8 * 1024;
/// The time a connection has to send its request head.
pub const HEAD_TIME: Duration = Duration::from_secs(5);
/// The time the answer has to be written.
pub const WRITE_TIME: Duration = Duration::from_secs(30);
/// Random characters in a picture's token (5 bits each).
const TOKEN: usize = 32;

/// The picture a simulated camera or doorbell takes that has no file: a
/// plain mid-grey 160 × 120 baseline JPEG of 215 bytes, written by hand marker by
/// marker, with no metadata of any kind (no JFIF, Exif or other APPn
/// segment, no comment). One grey component; a quantisation table of ones;
/// a DC and an AC Huffman table of one code each (`0`, for "no difference"
/// and for "end of block"); then 300 blocks (20 × 15) of two zero bits
/// each, 75 zero bytes, so every block is the value 128. Checked with
/// Pillow 13 (libjpeg-turbo): it opens as a JPEG, mode L, 160 × 120, every
/// pixel 128, no info.
#[rustfmt::skip]
pub const STILL: [u8; 215] = [
    // SOI
    0xFF, 0xD8,
    // DQT: 67 bytes, 8-bit table 0, 64 ones
    0xFF, 0xDB, 0x00, 0x43, 0x00,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    // SOF0: 8-bit, 120 high, 160 wide, one component (id 1, 1 × 1, table 0)
    0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x78, 0x00, 0xA0, 0x01, 0x01, 0x11, 0x00,
    // DHT: DC table 0, one code of length 1, symbol 0
    0xFF, 0xC4, 0x00, 0x14, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
    // DHT: AC table 0, one code of length 1, symbol 0 (end of block)
    0xFF, 0xC4, 0x00, 0x14, 0x10,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
    // SOS: one component (1, tables 0 and 0), spectral 0..63, no approximation
    0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00,
    // 300 blocks × 2 bits: 75 zero bytes
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    // EOI
    0xFF, 0xD9,
];

/// Whether a home file may name `path` as a picture: a JPEG below the
/// module's data folder, with plain names on the way.
pub fn check_path(path: &str) -> Result<(), String> {
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    if path.len() > 200 || !path.ends_with(".jpg") || !path.split('/').all(plain) {
        return Err(format!(
            "picture {path:?}: a path like cameras/front.jpg below the data folder"
        ));
    }
    Ok(())
}

/// The biggest picture taken from a file: what the core takes of a camera.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// The picture in `path` below the module's data folder. Says what is wrong
/// with it.
pub fn read(dir: &std::path::Path, path: &str) -> Result<Vec<u8>, String> {
    check_path(path)?;
    let file = dir.join(path);
    let size = std::fs::metadata(&file)
        .map_err(|e| format!("picture {path}: {e}"))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("picture {path}: {size} bytes are more than {MAX_BYTES}"));
    }
    let bytes = std::fs::read(&file).map_err(|e| format!("picture {path}: {e}"))?;
    if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err(format!("picture {path}: it is not a JPEG"));
    }
    Ok(bytes)
}

struct Held {
    token: String,
    /// The picture.
    bytes: Arc<[u8]>,
    /// The timer that lets it go.
    timer: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    port: Option<u16>,
    held: VecDeque<Held>,
}

/// The pictures the module serves. Cheap to clone.
#[derive(Clone, Default)]
pub struct Stills(Arc<Mutex<Inner>>);

impl Stills {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keeps a picture and answers its address; the first opens the port.
    pub fn keep(&self, bytes: Vec<u8>) -> Result<String, String> {
        let port = self.port()?;
        let token = homesm_base::ids::random(TOKEN);
        let me = self.clone();
        let t = token.clone();
        // The instant is taken now, not when the timer's task first runs.
        let until = tokio::time::Instant::now() + KEPT_FOR;
        let timer = tokio::spawn(async move {
            tokio::time::sleep_until(until).await;
            me.inner().held.retain(|h| h.token != t);
        });
        let mut i = self.inner();
        while i.held.len() >= HELD {
            if let Some(old) = i.held.pop_front() {
                old.timer.abort();
            }
        }
        i.held.push_back(Held {
            token: token.clone(),
            bytes: bytes.into(),
            timer,
        });
        Ok(format!("http://127.0.0.1:{port}/p/{token}.jpg"))
    }

    fn held(&self, token: &str) -> Option<Arc<[u8]>> {
        self.inner()
            .held
            .iter()
            .find(|h| h.token == token)
            .map(|h| h.bytes.clone())
    }

    #[cfg(test)]
    fn holds(&self, token: &str) -> bool {
        self.held(token).is_some()
    }

    /// Pictures kept now.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner().held.len()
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
            .map_err(|e| format!("the port for pictures cannot be opened: {e}"))?;
        let p = l
            .local_addr()
            .map_err(|e| format!("the port for pictures cannot be read: {e}"))?
            .port();
        let l = TcpListener::from_std(l).map_err(|e| format!("the port for pictures cannot be used: {e}"))?;
        tracing::info!("pictures are served on 127.0.0.1:{p}");
        tokio::spawn(serve(l, self.clone()));
        i.port = Some(p);
        Ok(p)
    }
}

impl Stills {
    /// Lets the picture a `DELETE` names go; whether it was one held.
    fn let_go(&self, line: &str) -> bool {
        let Some(token) = line
            .strip_prefix("DELETE /p/")
            .and_then(|l| l.split(' ').next()?.strip_suffix(".jpg"))
        else {
            return false;
        };
        let mut i = self.inner();
        let n = i.held.len();
        i.held.retain(|h| {
            if h.token == token {
                h.timer.abort();
            }
            h.token != token
        });
        i.held.len() < n
    }
}

/// The answer to a request line: the picture for a `GET` of a held one.
fn answer(line: &str, stills: &Stills) -> Vec<u8> {
    if stills.let_go(line) {
        return b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec();
    }
    let mut words = line.split(' ');
    let method = words.next().unwrap_or_default();
    let found = words
        .next()
        .filter(|_| method == "GET")
        .and_then(|p| p.strip_prefix("/p/")?.strip_suffix(".jpg"))
        .and_then(|t| stills.held(t));
    let Some(picture) = found else {
        return b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    };
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        picture.len()
    )
    .into_bytes();
    out.extend_from_slice(&picture);
    out
}

async fn serve(listener: TcpListener, stills: Stills) {
    let permits = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let mut s = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                // A failed accept (too many open files) is retried after a pause.
                tracing::debug!("pictures: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let stills = stills.clone();
        tokio::spawn(async move {
            let mut head = Vec::new();
            let mut b = [0u8; 1024];
            let read = tokio::time::timeout(HEAD_TIME, async {
                while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_HEAD {
                    // Never more than MAX_HEAD in all.
                    let room = (MAX_HEAD - head.len()).min(b.len());
                    match s.read(&mut b[..room]).await {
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
                let out = answer(&line, &stills);
                let _ = tokio::time::timeout(WRITE_TIME, s.write_all(&out)).await;
            }
            drop(permit);
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    async fn fetch(address: &str, method: &str) -> Vec<u8> {
        let rest = address.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        s.write_all(format!("{method} /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        out
    }

    fn split(answer: &[u8]) -> (String, &[u8]) {
        let at = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&answer[..at]).to_ascii_lowercase(),
            &answer[at + 4..],
        )
    }

    /// Reads a baseline JPEG marker by marker and decodes its entropy-coded
    /// data with its own one-code tables: the size, and whether it carries
    /// any metadata segment.
    fn read_jpeg(j: &[u8]) -> (u16, u16) {
        assert_eq!(&j[..2], &[0xFF, 0xD8], "starts with SOI");
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9], "ends with EOI");
        let mut at = 2;
        let mut size = None;
        let mut tables = 0;
        loop {
            assert_eq!(j[at], 0xFF, "a marker at {at}");
            let marker = j[at + 1];
            assert!(
                !(0xE0..=0xEF).contains(&marker) && marker != 0xFE,
                "no APPn segment and no comment: {marker:#04X}"
            );
            let len = usize::from(u16::from_be_bytes([j[at + 2], j[at + 3]]));
            let seg = &j[at + 4..at + 2 + len];
            match marker {
                0xDB => assert_eq!(seg.len(), 65, "one 8-bit table"),
                0xC0 => {
                    assert_eq!(seg[0], 8, "8-bit samples");
                    assert_eq!(seg[5], 1, "one component");
                    size = Some((
                        u16::from_be_bytes([seg[3], seg[4]]),
                        u16::from_be_bytes([seg[1], seg[2]]),
                    ));
                }
                0xC4 => {
                    // One code of length 1: the code `0`.
                    assert_eq!(seg[1], 1);
                    assert!(seg[2..17].iter().all(|n| *n == 0));
                    assert_eq!(seg[17], 0, "the symbol 0");
                    tables += 1;
                }
                0xDA => {
                    at += 2 + len;
                    break;
                }
                m => panic!("an unexpected marker {m:#04X}"),
            }
            at += 2 + len;
        }
        assert_eq!(tables, 2, "a DC and an AC table");
        let (w, h) = size.expect("a frame");
        let data = &j[at..j.len() - 2];
        // Each block: DC difference 0 (`0`), then end of block (`0`).
        let blocks = usize::from(w / 8) * usize::from(h / 8);
        assert_eq!(data.len() * 8, blocks * 2, "every block decoded, no bit over");
        assert!(data.iter().all(|b| *b == 0));
        (w, h)
    }

    #[test]
    fn the_still_is_a_small_jpeg_without_metadata() {
        assert!(STILL.len() <= 4 * 1024);
        assert!(STILL.starts_with(&[0xFF, 0xD8, 0xFF]), "as is_jpeg checks");
        assert_eq!(read_jpeg(&STILL), (160, 120));
    }

    #[tokio::test]
    async fn a_still_is_served_at_its_address_and_nothing_else_is() {
        let s = Stills::default();
        let a = s.keep(STILL.to_vec()).unwrap();
        assert!(a.starts_with("http://127.0.0.1:") && a.ends_with(".jpg"), "{a}");
        let token = a.rsplit('/').next().unwrap().trim_end_matches(".jpg");
        assert_eq!(token.len(), TOKEN);
        assert!(a.contains(&format!("/p/{token}.jpg")));
        let got = fetch(&a, "GET").await;
        let (head, body) = split(&got);
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(head.contains("content-type: image/jpeg"), "{head}");
        assert!(head.contains("cache-control: no-store"), "{head}");
        assert!(
            head.contains(&format!("content-length: {}", STILL.len())),
            "{head}"
        );
        assert_eq!(body, STILL);
        assert_eq!(read_jpeg(body), (160, 120));
        // The same port for the next picture, a token of its own.
        let b = s.keep(STILL.to_vec()).unwrap();
        assert_eq!(a.split('/').nth(2), b.split('/').nth(2));
        assert_ne!(a, b);
        for (address, method) in [
            (a.replace(token, &"a".repeat(TOKEN)), "GET"),
            (a.clone(), "POST"),
            (a.clone(), "HEAD"),
            (a.replace("/p/", "/s/"), "GET"),
            (a.replace(".jpg", ".png"), "GET"),
        ] {
            let got = fetch(&address, method).await;
            assert!(split(&got).0.starts_with("http/1.1 404"), "{method} {address}");
        }
    }

    #[tokio::test]
    async fn a_picture_comes_from_a_file_within_its_limits() {
        let dir = std::env::temp_dir().join(format!("homesm-sim-stills-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(dir.join("cameras")).unwrap();
        let mut picture = STILL.to_vec();
        picture.extend([0; 90_000]);
        std::fs::write(dir.join("cameras/front.jpg"), &picture).unwrap();
        std::fs::write(dir.join("cameras/text.jpg"), "no picture").unwrap();
        let big = std::fs::File::create(dir.join("cameras/big.jpg")).unwrap();
        big.set_len(MAX_BYTES + 1).unwrap();
        assert!(read(&dir, "cameras/text.jpg").unwrap_err().contains("not a JPEG"));
        assert!(read(&dir, "cameras/big.jpg").unwrap_err().contains("more than"));
        assert!(read(&dir, "cameras/none.jpg").is_err());
        for path in [
            "../front.jpg",
            "/etc/front.jpg",
            "cameras/.hidden.jpg",
            "cameras/front.png",
            "a b.jpg",
            "c:\\x.jpg",
        ] {
            assert!(check_path(path).is_err(), "{path}");
        }
        let s = Stills::default();
        let a = s.keep(read(&dir, "cameras/front.jpg").unwrap()).unwrap();
        let got = fetch(&a, "GET").await;
        let (head, body) = split(&got);
        assert!(
            head.contains(&format!("content-length: {}", picture.len())),
            "{head}"
        );
        assert_eq!(body, picture);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_picture_let_go_is_no_longer_held() {
        let s = Stills::default();
        let a = s.keep(STILL.to_vec()).unwrap();
        let b = s.keep(STILL.to_vec()).unwrap();
        for (address, says) in [
            (a.replace(".jpg", ".png"), "404"),
            (a.clone(), "204"),
            (a.clone(), "404"),
        ] {
            let got = fetch(&address, "DELETE").await;
            assert!(
                split(&got).0.starts_with(&format!("http/1.1 {says}")),
                "{address}"
            );
        }
        assert_eq!(s.len(), 1);
        assert!(split(&fetch(&b, "GET").await).0.starts_with("http/1.1 200"));
    }

    #[tokio::test]
    async fn at_most_four_connections_are_served_at_once() {
        let s = Stills::default();
        let a = s.keep(STILL.to_vec()).unwrap();
        let host = a.strip_prefix("http://").unwrap().split_once('/').unwrap().0;
        // Connections that send nothing hold every place.
        let mut idle = Vec::new();
        for _ in 0..CONNECTIONS {
            idle.push(tokio::net::TcpStream::connect(host).await.unwrap());
        }
        let next = tokio::spawn({
            let a = a.clone();
            async move { fetch(&a, "GET").await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!next.is_finished(), "the next one waits for a place");
        // One closes, well before its head time is up: the next is served.
        drop(idle.pop());
        let got = tokio::time::timeout(Duration::from_secs(3), next)
            .await
            .unwrap()
            .unwrap();
        assert!(split(&got).0.starts_with("http/1.1 200"));
    }

    // The clock stands still and moves on only when nothing else can run.
    #[tokio::test(start_paused = true)]
    async fn a_connection_that_sends_no_head_is_closed_at_its_head_time() {
        let s = Stills::default();
        let port = s.port().unwrap();
        let mut c = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let from = tokio::time::Instant::now();
        let mut out = Vec::new();
        c.read_to_end(&mut out).await.unwrap();
        assert!(out.is_empty(), "no answer");
        let took = from.elapsed();
        assert!(
            took >= HEAD_TIME && took < HEAD_TIME + Duration::from_secs(1),
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn a_head_is_read_to_its_limit_and_answered_then() {
        let s = Stills::default();
        let a = s.keep(STILL.to_vec()).unwrap();
        let (host, path) = a.strip_prefix("http://").unwrap().split_once('/').unwrap();
        // A head that fills the limit and never ends.
        let mut head = format!("GET /{path} HTTP/1.1\r\nX-Long: ").into_bytes();
        head.resize(MAX_HEAD, b'a');
        let mut c = tokio::net::TcpStream::connect(host).await.unwrap();
        c.write_all(&head).await.unwrap();
        let mut out = Vec::new();
        tokio::time::timeout(HEAD_TIME / 2, c.read_to_end(&mut out))
            .await
            .expect("answered without waiting for the head's end")
            .unwrap();
        let (h, body) = split(&out);
        assert!(h.starts_with("http/1.1 200"), "{h}");
        assert_eq!(body, STILL);
    }

    fn token(address: &str) -> &str {
        address.rsplit('/').next().unwrap().trim_end_matches(".jpg")
    }

    #[tokio::test]
    async fn the_oldest_goes_for_a_new_one_and_is_no_longer_served() {
        let s = Stills::default();
        let first = s.keep(STILL.to_vec()).unwrap();
        for _ in 0..HELD {
            s.keep(STILL.to_vec()).unwrap();
        }
        assert_eq!(s.len(), HELD);
        assert!(!s.holds(token(&first)));
        let got = fetch(&first, "GET").await;
        assert!(split(&got).0.starts_with("http/1.1 404"), "the oldest went");
    }

    // The clock stands still from the start, so that no timer runs on the
    // clock of the machine; no request is made, which would let it run on.
    #[tokio::test(start_paused = true)]
    async fn at_most_four_are_kept_and_each_for_ten_minutes() {
        let s = Stills::default();
        let first = s.keep(STILL.to_vec()).unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        let rest: Vec<String> = (1..HELD).map(|_| s.keep(STILL.to_vec()).unwrap()).collect();
        assert_eq!(s.len(), HELD);
        // The first goes at ten minutes, exactly; the others a minute later.
        tokio::time::advance(KEPT_FOR - Duration::from_secs(60) - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(s.holds(token(&first)), "still served just before ten minutes");
        tokio::time::advance(Duration::from_millis(1)).await;
        for _ in 0..10 {
            if !s.holds(token(&first)) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!s.holds(token(&first)), "let go at ten minutes");
        assert_eq!(s.len(), HELD - 1);
        assert!(rest.iter().all(|a| s.holds(token(a))));
        tokio::time::advance(Duration::from_secs(60) - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(s.len(), HELD - 1, "the others still served");
        tokio::time::advance(Duration::from_millis(1)).await;
        for _ in 0..10 {
            if s.len() == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(s.len(), 0, "each let go at its own ten minutes");
    }
}
