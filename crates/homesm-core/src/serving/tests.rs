//! A request's head within its time, on both of the core's listeners, the
//! home's own and the tunnel door: a head that stops after its first byte,
//! one that comes a byte at a time and is never whole, and a connection that
//! says nothing are closed at the deadline; a slow head whole in time is
//! answered, and so is each request of a kept-alive connection that comes
//! within the time after the previous answer; one byte of a next request and
//! nothing more is closed at the deadline after the previous answer; an event
//! connection is not held to it. The deadline here is [`WAIT`], in place of
//! [`HEAD_WAIT`], so that a test does not wait 30 s.
//!
//! A request's body that pauses too long, on both listeners: a body that
//! stops after a few bytes is given up at its deadline, answered
//! `408 body_stopped` and its connection closed, whether it came with a
//! length or in chunks, as JSON, as bytes or as an optional JSON body, and
//! an upload to restore a backup that stops leaves no file; a body that
//! comes a byte at a time or a chunk at a time, never pausing as long, is
//! read whole and answered; with `Expect: 100-continue` the `100` comes at
//! the first read and the body has its whole time after it. The body's time
//! runs only while the handler waits for it, from the moment it finds
//! nothing to read. The body's deadline here is [`BODY`], in place of
//! [`BODY_IDLE`], well short of the head's, so that a test tells the two
//! apart. The MCP endpoint answers a body that stops `408`, not as one too
//! large.
//!
//! What each connection gets from the loop: its information on every
//! request (at home or away by the address on the home's listener, the
//! tunnel's own count of failed sign-ins through the door), `TCP_NODELAY`,
//! and no line in the log when it ends idle. The tests of the times allow a
//! close up to [`LATE`] after its deadline, for a loaded machine.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use super::*;
use crate::access::{Key, Kind, Origin};
use crate::api::tests::{home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;
use crate::proxy::LINE_WAIT;

/// The deadline for a request's head in these tests.
const WAIT: Duration = Duration::from_secs(3);
/// The deadline for the next part of a request's body in these tests: a
/// close at it, even [`LATE`], comes before the head's.
const BODY: Duration = Duration::from_millis(800);

/// The times in these tests.
const WAITS: Waits = Waits {
    head: WAIT,
    body: BODY,
};

#[test]
fn the_times_are_thirty_seconds() {
    assert_eq!(HEAD_WAIT, Duration::from_secs(30));
    assert_eq!(BODY_IDLE, Duration::from_secs(30));
    let own = Waits::default();
    assert_eq!((own.head, own.body), (HEAD_WAIT, BODY_IDLE));
    // The tests tell the body's deadline from the head's.
    assert!(BODY + LATE < WAIT);
}

/// One of the core's two listeners.
#[derive(Clone, Copy, Debug)]
enum On {
    /// The home's own listener, from this machine.
    Home,
    /// The tunnel door.
    Door,
}

const BOTH: [On; 2] = [On::Home, On::Door];

/// Opens `on` for `core`, served as the core serves it but with the
/// deadlines [`WAITS`]: where it is, and the line a connection begins with
/// there.
async fn open(core: &Arc<Core>, on: On) -> (SocketAddr, &'static str) {
    match on {
        On::Home => {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = l.local_addr().unwrap();
            let l = crate::proxy::Listener::new(l).unwrap();
            let c = core.clone();
            tokio::spawn(async move { crate::serve_home_with(&c, l, crate::app(c.clone()), WAITS).await });
            (at, "")
        }
        On::Door => {
            let door = crate::tunnel_door::Door::open(&crate::tunnel_door::AT)
                .await
                .unwrap();
            // Served until the core stops: its `Serving` is not needed.
            let at = crate::tunnel_door::serve_with(core, door, crate::app(core.clone()), WAITS).at;
            (at, "PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n")
        }
    }
}

/// A connection to `at` that has sent `line`, then `rest`.
async fn connect(at: SocketAddr, line: &str, rest: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(at).await.unwrap();
    s.write_all(line.as_bytes()).await.unwrap();
    s.write_all(rest).await.unwrap();
    s
}

/// How long after `from` the server closed `s`, having sent nothing; none
/// when it was still open `within` after `from`.
async fn closed_after(s: &mut TcpStream, from: Instant, within: Duration) -> Option<Duration> {
    let mut b = [0u8; 256];
    match tokio::time::timeout_at(from + within, s.read(&mut b)).await {
        Ok(Ok(0)) | Ok(Err(_)) => Some(from.elapsed()),
        Ok(Ok(n)) => panic!("an answer came: {}", String::from_utf8_lossy(&b[..n])),
        Err(_) => None,
    }
}

/// How late after its deadline a close may come on a loaded machine and
/// still count as at the deadline, as cutoff's tests allow.
const LATE: Duration = Duration::from_secs(2);

/// How long a test watches for a close that is due at `deadline`: past
/// [`LATE`], so that a late close is seen and told apart from none.
fn watched(deadline: Duration) -> Duration {
    deadline + LATE + Duration::from_secs(1)
}

/// Whether `took`, as a client counts it on a connection, is the server's
/// `deadline`: not more than 300 ms before it, since the client starts
/// counting after its own write while the server's time may have started
/// as it took the connection or the bytes, and not more than [`LATE`] after.
fn near(took: Option<Duration>, deadline: Duration) -> bool {
    took.is_some_and(|t| t + Duration::from_millis(300) >= deadline && t <= deadline + LATE)
}

/// Whether a body's timer, which a test saw set for `idle` `took` ago, woke
/// in its time: never before it, since tokio's timers never fire early, and
/// not more than [`LATE`] after. A timer set again to fire at once fails it.
fn in_its_time(took: Duration, idle: Duration) -> bool {
    took >= idle && took <= idle + LATE
}

const ROBOTS: &str = "GET /robots.txt HTTP/1.1\r\nHost: 10.8.0.1\r\n\r\n";

/// The next answer on `s`, whole by its `Content-Length`; none when the
/// connection closed first or nothing came for 2 s.
async fn answer(s: &mut TcpStream) -> Option<String> {
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if got.len() >= end + 4 + length {
                return Some(String::from_utf8_lossy(&got).into_owned());
            }
        }
        match tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await {
            Ok(Ok(n)) if n > 0 => got.extend_from_slice(&b[..n]),
            _ => return None,
        }
    }
}

/// A listener serves [`MAX_CONNECTIONS`] at once: one more is answered when
/// a place is free, here at the deadline of the heads that hold them all,
/// and is not refused.
#[tokio::test]
async fn a_connection_beyond_the_limit_waits_for_a_place() {
    let h = home().await;
    let (at, line) = open(&h.core, On::Door).await;
    let from = Instant::now();
    let mut held = Vec::new();
    for _ in 0..MAX_CONNECTIONS - 1 {
        held.push(connect(at, line, b"G").await);
    }
    // One place is left, and is free again once its connection has ended.
    for _ in 0..2 {
        let mut s = connect(at, line, ROBOTS.as_bytes()).await;
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    }
    assert!(from.elapsed() < WAIT, "the places are still held");
    held.push(connect(at, line, b"G").await);
    let mut s = connect(at, line, ROBOTS.as_bytes()).await;
    let mut a = None;
    while a.is_none() && from.elapsed() < watched(WAIT) {
        a = answer(&mut s).await;
    }
    let a = a.unwrap_or_default();
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    assert!(
        from.elapsed() + Duration::from_millis(300) >= WAIT,
        "answered after {:?}, with every place taken",
        from.elapsed()
    );
}

/// A head past [`MAX_HEAD`] is refused as it passes it, not held until its
/// time is up.
#[tokio::test]
async fn a_head_too_large_is_refused_at_once() {
    let h = home().await;
    let (at, line) = open(&h.core, On::Home).await;
    let from = Instant::now();
    let head = format!("GET /robots.txt HTTP/1.1\r\nX-Pad: {}", "x".repeat(MAX_HEAD));
    let mut s = connect(at, line, head.as_bytes()).await;
    let (got, took) = ended_after(&mut s, from, watched(WAIT)).await;
    assert!(got.is_empty() || got.starts_with("HTTP/1.1 431"), "{got}");
    assert!(took.is_some_and(|t| t < WAIT / 2), "{took:?}");
    // One within it is answered.
    let pad = "x".repeat(MAX_HEAD / 2);
    let head = format!("GET /robots.txt HTTP/1.1\r\nHost: h\r\nX-Pad: {pad}\r\n\r\n");
    let mut s = connect(at, line, head.as_bytes()).await;
    let a = answer(&mut s).await.unwrap_or_default();
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
}

/// A body that stops is given up before any sign-in too, on both listeners:
/// signing in, the first run, joining a home, an invitation and a webhook.
#[tokio::test]
async fn a_body_that_stops_before_a_sign_in_is_given_up() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        for path in [
            "/session/sign-in",
            "/system/setup",
            "/homes/join",
            "/invitations/accept",
            "/webhooks/w_none",
        ] {
            let ask = format!(
                "POST /api/v1{path} HTTP/1.1
Host: 10.8.0.1
Content-Type: application/json
X-Requested-With: test
Content-Length: 40

{{\"us"
            );
            let mut s = connect(at, line, ask.as_bytes()).await;
            let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
            assert!(at_body_deadline(took), "{on:?} {path}: {took:?}");
            assert!(body_stopped(&got), "{on:?} {path}: {got}");
        }
    }
}

/// A head that stops after its first byte is closed at the deadline,
/// without an answer, and so is one that comes a byte at a time and is never
/// whole: the time is the whole head's, not each byte's.
#[tokio::test]
async fn a_head_not_whole_in_time_is_closed_at_the_deadline() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut one = connect(at, line, b"G").await;
        let took = closed_after(&mut one, Instant::now(), watched(WAIT)).await;
        assert!(near(took, WAIT), "{on:?}, one byte: {took:?}");
        let mut trickle = connect(at, line, b"").await;
        let from = Instant::now();
        let mut shut = None;
        let head = format!(
            "GET /robots.txt HTTP/1.1\r\nHost: 10.8.0.1\r\nX-Slow: {}",
            "a".repeat(60)
        );
        for b in head.as_bytes() {
            if trickle.write_all(&[*b]).await.is_err()
                || closed_after(&mut trickle, Instant::now(), Duration::from_millis(150))
                    .await
                    .is_some()
            {
                shut = Some(from.elapsed());
                break;
            }
        }
        assert!(near(shut, WAIT), "{on:?}, a byte at a time: {shut:?}");
    }
}

/// A connection that says nothing is closed as well: through the door at
/// the deadline after its PROXY line; on the home's listener, from this
/// machine, at the deadline after the wait for a PROXY line (proxy.rs).
#[tokio::test]
async fn a_connection_that_says_nothing_is_closed() {
    let h = home().await;
    for (on, deadline) in [(On::Home, LINE_WAIT + WAIT), (On::Door, WAIT)] {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, b"").await;
        let took = closed_after(&mut s, Instant::now(), watched(deadline)).await;
        assert!(near(took, deadline), "{on:?}: {took:?}");
    }
}

/// A head that comes slowly, in parts over most of the time, but is whole
/// within it, is answered.
#[tokio::test]
async fn a_slow_head_whole_in_time_is_answered() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, b"").await;
        let from = Instant::now();
        for part in ROBOTS.as_bytes().chunks(ROBOTS.len().div_ceil(8)) {
            s.write_all(part).await.unwrap();
            tokio::time::sleep(WAIT * 3 / 4 / 8).await;
        }
        assert!(from.elapsed() < WAIT, "{on:?}: {:?}", from.elapsed());
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(
            a.starts_with("HTTP/1.1 200") && a.contains("Disallow: /"),
            "{on:?}: {a}"
        );
    }
}

/// A kept-alive connection has the time again after each answer: each
/// request that comes within it is answered, the last when the connection
/// is older than the time.
#[tokio::test]
async fn each_request_of_a_kept_alive_connection_has_the_time() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let opened = Instant::now();
        let mut s = connect(at, line, ROBOTS.as_bytes()).await;
        for n in 0..3 {
            if n > 0 {
                tokio::time::sleep(WAIT * 3 / 5).await;
                s.write_all(ROBOTS.as_bytes()).await.unwrap();
            }
            let a = answer(&mut s).await.unwrap_or_default();
            assert!(a.starts_with("HTTP/1.1 200"), "{on:?}, request {n}: {a}");
        }
        assert!(opened.elapsed() > WAIT, "{on:?}: {:?}", opened.elapsed());
    }
}

/// On a kept-alive connection the time begins at the previous answer: one
/// byte of a next request and nothing more is closed at the deadline after
/// that answer, not after the byte.
#[tokio::test]
async fn one_byte_of_a_next_request_is_closed_at_the_deadline() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, ROBOTS.as_bytes()).await;
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        let answered = Instant::now();
        tokio::time::sleep(WAIT * 3 / 5).await;
        s.write_all(b"G").await.unwrap();
        let took = closed_after(&mut s, answered, watched(WAIT)).await;
        assert!(near(took, WAIT), "{on:?}: {took:?}");
    }
}

/// An event connection, once upgraded, is held to neither time: it is
/// still served well after both deadlines.
#[tokio::test]
async fn an_event_connection_is_not_held_to_the_time() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let upgrade = format!(
        "GET /ws/v1/events HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        crate::api::COOKIE
    );
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, upgrade.as_bytes()).await;
        let mut b = [0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut b))
            .await
            .unwrap()
            .unwrap();
        let head = String::from_utf8_lossy(&b[..n]).into_owned();
        assert!(head.starts_with("HTTP/1.1 101"), "{on:?}: {head}");
        tokio::time::sleep(WAIT * 3 / 2).await;
        // The page's ping, in a masked text frame.
        let ping = br#"{"op":"ping"}"#;
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let mut frame = vec![0x81, 0x80 | ping.len() as u8];
        frame.extend_from_slice(&mask);
        frame.extend(ping.iter().enumerate().map(|(i, c)| c ^ mask[i % 4]));
        s.write_all(&frame).await.unwrap();
        let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut b))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 2 && b[0] == 0x81, "{on:?}, a text frame: {:?}", &b[..n]);
        let text = String::from_utf8_lossy(&b[2..n]).into_owned();
        assert!(text.contains("\"pong\""), "{on:?}: {text}");
    }
}

/// What the server sent on `s` until it closed it, and how long after
/// `from` it closed it; none when it was still open `within` after `from`.
async fn ended_after(s: &mut TcpStream, from: Instant, within: Duration) -> (String, Option<Duration>) {
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    let closed = loop {
        match tokio::time::timeout_at(from + within, s.read(&mut b)).await {
            Ok(Ok(0)) | Ok(Err(_)) => break Some(from.elapsed()),
            Ok(Ok(n)) => got.extend_from_slice(&b[..n]),
            Err(_) => break None,
        }
    };
    (String::from_utf8_lossy(&got).into_owned(), closed)
}

/// The head of a request that sets the home's name, as the person whose
/// session is `cookie` asks it, with a body of `length` bytes to follow.
fn rename(cookie: &str, length: usize) -> String {
    format!(
        "PATCH /api/v1/system HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\
         Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n",
        crate::api::COOKIE
    )
}

/// Whether a close `took` after the last part of a body is the body's
/// deadline: [`near`] it, and before the head's, which it is not.
fn at_body_deadline(took: Option<Duration>) -> bool {
    near(took, BODY) && took.is_some_and(|t| t < WAIT)
}

/// Whether `got` is the API's answer to a body that stopped arriving.
fn body_stopped(got: &str) -> bool {
    got.starts_with("HTTP/1.1 408")
        && json_of(got)["error"]["code"] == "body_stopped"
        && got.contains("the request's body stopped arriving")
}

/// A body that stops after a few bytes is given up at the body's deadline
/// after its last byte, not the head's: the request is answered
/// `408 body_stopped`, nothing of it is done, and the connection is closed.
#[tokio::test]
async fn a_body_that_stops_is_given_up_at_the_deadline() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, rename(&cookie, 40).as_bytes()).await;
        s.write_all(br#"{"na"#).await.unwrap();
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(body_stopped(&got), "{on:?}: {got}");
        assert_eq!(lock(&h.core.model).meta.name, "Our home", "{on:?}");
    }
}

/// Every other way the API reads a body answers one that stops as well:
/// as bytes (a person's picture) and as an optional JSON body (running an
/// automation), as the JSON body above.
#[tokio::test]
async fn every_way_of_reading_a_body_answers_one_that_stops() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let (at, line) = open(&h.core, On::Home).await;
    for (head, part) in [
        (
            format!(
                "PUT /api/v1/people/{nia}/picture HTTP/1.1
Content-Type: image/webp
"
            ),
            &b"RIFF"[..],
        ),
        (
            "POST /api/v1/automation/rules/r_none/run HTTP/1.1
Content-Type: application/json
"
            .to_owned(),
            &b"{\"dr"[..],
        ),
    ] {
        let ask = format!(
            "{head}Host: 10.8.0.1
Cookie: {}={cookie}
X-Requested-With: test
Content-Length: 40

",
            crate::api::COOKIE
        );
        let mut s = connect(at, line, ask.as_bytes()).await;
        s.write_all(part).await.unwrap();
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{head}: {took:?}");
        assert!(body_stopped(&got), "{head}: {got}");
    }
}

/// A picture of chat, a form the core reads as a stream into its files
/// (chat/pictures.rs), answers a body that stops as every other body does,
/// on both listeners: `408 body_stopped` at the body's deadline, not after
/// waiting for the rest of it, with nothing of it left in the home's
/// pictures and its place among the uploads taken at once given back.
#[tokio::test]
async fn a_chat_picture_whose_body_stops_is_answered_body_stopped() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let on = crate::api::tests::call(
        &h.core,
        crate::api::tests::As::Cookie(&cookie),
        Some("127.0.0.1"),
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert!(on.status.is_success(), "{}", on.json);
    let jpeg = crate::chat::scan::tests::jpeg;
    let (boundary, whole) =
        crate::chat::form::tests::body(&[("picture", &jpeg(10, 10, None)), ("small", &jpeg(5, 5, None))]);
    let head = format!(
        "POST /api/v1/chat/pictures HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\
         Content-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\n\r\n",
        crate::api::COOKIE,
        whole.len()
    );
    let pictures = crate::chat::pictures::folder(&h.core.cfg.data_dir, "p_home").unwrap();
    let left = || std::fs::read_dir(&pictures).map(|d| d.count()).unwrap_or(0);
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, head.as_bytes()).await;
        s.write_all(&whole[..whole.len() / 2]).await.unwrap();
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(body_stopped(&got), "{on:?}: {got}");
        assert_eq!(left(), 0, "{on:?}: no file of it is left");
        assert_eq!(
            h.core.chat_readers.pictures.uploads_free(),
            crate::chat::pictures::UPLOADS,
            "{on:?}"
        );
    }
}

/// A message of chat, written or edited, is read whole up to its own
/// 64 KiB before it is parsed (chat/body.rs, `Door`), and answers a body
/// that stops as every other body does, on both listeners: `408
/// body_stopped` at the body's deadline, never `invalid` as a message past
/// its sizes. The same request sent whole reaches the handler, which
/// refuses it on its own grounds (no such conversation).
#[tokio::test]
async fn a_chat_message_whose_body_stops_is_answered_body_stopped() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let on = crate::api::tests::call(
        &h.core,
        crate::api::tests::As::Cookie(&cookie),
        Some("127.0.0.1"),
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert!(on.status.is_success(), "{}", on.json);
    let written = json!({ "client_id": "0123456789abcdef0123456789abcdef",
        "parts": [{ "kind": "text", "text": "Lights off at ten" }] })
    .to_string();
    let edited =
        json!({ "wording": 1, "parts": [{ "kind": "text", "text": "Lights off at eleven" }] }).to_string();
    for (line_of, body) in [
        ("POST /api/v1/chat/conversations/cv_none/messages", &written),
        (
            "PATCH /api/v1/chat/conversations/cv_none/messages/m_none",
            &edited,
        ),
    ] {
        let head = format!(
            "{line_of} HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            crate::api::COOKIE,
            body.len()
        );
        for on in BOTH {
            let (at, line) = open(&h.core, on).await;
            let mut s = connect(at, line, head.as_bytes()).await;
            s.write_all(&body.as_bytes()[..body.len() / 2]).await.unwrap();
            let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
            assert!(at_body_deadline(took), "{line_of}, {on:?}: {took:?}");
            assert!(body_stopped(&got), "{line_of}, {on:?}: {got}");
            let mut s = connect(at, line, head.as_bytes()).await;
            s.write_all(body.as_bytes()).await.unwrap();
            let got = answer(&mut s).await.unwrap_or_default();
            assert!(
                got.starts_with("HTTP/1.1 404")
                    && ["not_member", "not_found"]
                        .contains(&json_of(&got)["error"]["code"].as_str().unwrap_or("")),
                "{line_of}, {on:?}: {got}"
            );
        }
    }
}

/// A body that comes a byte at a time, each well within the body's
/// deadline, is read whole and answered, though the whole takes longer than
/// the two deadlines together.
#[tokio::test]
async fn a_body_that_keeps_coming_is_read_whole() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    for (n, on) in BOTH.into_iter().enumerate() {
        let name = format!("Slow body number {n}");
        let body = format!(r#"{{"name":"{name}"}}"#);
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, rename(&cookie, body.len()).as_bytes()).await;
        let from = Instant::now();
        for b in body.as_bytes() {
            tokio::time::sleep(BODY / 4).await;
            s.write_all(&[*b]).await.unwrap();
        }
        assert!(from.elapsed() > WAIT + BODY, "{on:?}: {:?}", from.elapsed());
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        assert_eq!(lock(&h.core.model).meta.name, name, "{on:?}");
    }
}

/// An upload to restore a backup that stops is given up at the body's
/// deadline, like any body, and leaves no file among the backups: what came
/// is in a file while the upload goes on, and the file is gone when the
/// connection is closed.
#[tokio::test]
async fn an_upload_that_stops_leaves_no_file() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let dir = crate::backup::backups_dir(&h.core.cfg.data_dir);
    let uploads = || {
        std::fs::read_dir(&dir)
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().starts_with(".upload-"))
                    .count()
            })
            .unwrap_or(0)
    };
    let upload = format!(
        "POST /api/v1/system/restore HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\
         Content-Type: application/x-tar\r\nContent-Length: 10240\r\n\r\npart of a tar",
        crate::api::COOKIE
    );
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, upload.as_bytes()).await;
        let from = Instant::now();
        tokio::time::sleep(BODY / 2).await;
        assert_eq!(uploads(), 1, "{on:?}: the upload's file while it goes on");
        let (got, took) = ended_after(&mut s, from, watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(body_stopped(&got), "{on:?}: {got}");
        assert_eq!(uploads(), 0, "{on:?}: no file is left");
    }
}

/// What comes on `s` until a whole head of an answer is there; what came
/// when nothing more came for 2 s.
async fn head_of_answer(s: &mut TcpStream) -> String {
    let mut got = Vec::new();
    let mut b = [0u8; 1024];
    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
        match tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await {
            Ok(Ok(n)) if n > 0 => got.extend_from_slice(&b[..n]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

/// With `Expect: 100-continue` the server sends its `100` when the handler
/// first reads the body, and the body's time starts there: a body sent most
/// of the time after the `100` is read and answered; nothing sent after it
/// is given up at the body's deadline, `408 body_stopped`.
#[tokio::test]
async fn an_expected_body_has_its_time_after_the_100() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let expect = |length: usize| {
        rename(&cookie, length).replace("Content-Length:", "Expect: 100-continue\r\nContent-Length:")
    };
    for (n, on) in BOTH.into_iter().enumerate() {
        let name = format!("Expected {n}");
        let body = format!(r#"{{"name":"{name}"}}"#);
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, expect(body.len()).as_bytes()).await;
        let continued = head_of_answer(&mut s).await;
        assert!(continued.starts_with("HTTP/1.1 100"), "{on:?}: {continued}");
        tokio::time::sleep(BODY * 2 / 3).await;
        s.write_all(body.as_bytes()).await.unwrap();
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        assert_eq!(lock(&h.core.model).meta.name, name, "{on:?}");
        let mut s = connect(at, line, expect(30).as_bytes()).await;
        let continued = head_of_answer(&mut s).await;
        assert!(continued.starts_with("HTTP/1.1 100"), "{on:?}: {continued}");
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(body_stopped(&got), "{on:?}: {got}");
    }
}

/// A chunked body, on both listeners: one that stops after a chunk is given
/// up at the body's deadline, `408 body_stopped`; one that comes a chunk at
/// a time, its last chunk most of the time after the one before, is read
/// whole and answered.
#[tokio::test]
async fn a_chunked_body_that_stops_or_comes_slowly() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let head = format!(
        "PATCH /api/v1/system HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\
         Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
        crate::api::COOKIE
    );
    for (n, on) in BOTH.into_iter().enumerate() {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, head.as_bytes()).await;
        s.write_all(b"4\r\n{\"na\r\n").await.unwrap();
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(body_stopped(&got), "{on:?}: {got}");
        let name = format!("Chunk {n}");
        let body = format!(r#"{{"name":"{name}"}}"#);
        let mut s = connect(at, line, head.as_bytes()).await;
        for b in body.as_bytes() {
            tokio::time::sleep(BODY / 4).await;
            s.write_all(format!("1\r\n{}\r\n", *b as char).as_bytes())
                .await
                .unwrap();
        }
        tokio::time::sleep(BODY * 2 / 3).await;
        s.write_all(b"0\r\n\r\n").await.unwrap();
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        assert_eq!(lock(&h.core.model).meta.name, name, "{on:?}");
    }
}

/// A data part of a body made in a test.
fn part(text: &'static str) -> Result<hyper::body::Frame<bytes::Bytes>, Infallible> {
    Ok(hyper::body::Frame::data(bytes::Bytes::from_static(
        text.as_bytes(),
    )))
}

/// The body's time runs only while the handler waits for it: a handler
/// busy for longer than the time is not cut off, whether the next part
/// came meanwhile or comes only after it reads again, half the time later,
/// since the time counts from that read. When nothing more comes, the body
/// is given up at the time after the read ([`Stopped`]); one that ends
/// after that ends.
#[tokio::test]
async fn the_body_time_runs_only_while_the_handler_waits() {
    use http_body_util::{BodyExt, StreamBody};
    let idle = Duration::from_millis(400);
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let parts = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
    let mut body = Paced::new(StreamBody::new(Box::pin(parts)), idle);
    tx.send(part("one")).await.unwrap();
    assert!(body.frame().await.unwrap().is_ok());
    let t = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(idle * 2).await;
        t.send(part("two")).await.unwrap();
    });
    tokio::time::sleep(idle * 3).await;
    assert!(
        body.frame().await.unwrap().is_ok(),
        "busy, the part came meanwhile"
    );
    let t = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(idle * 3 + idle / 2).await;
        t.send(part("three")).await.unwrap();
    });
    tokio::time::sleep(idle * 3).await;
    let r = body.frame().await.unwrap();
    assert!(r.is_ok(), "the time counts from the read: {:?}", r.err());
    let read = Instant::now();
    let e = body.frame().await.unwrap().unwrap_err();
    assert!(stopped(&*e).is_some(), "{e}");
    assert!(in_its_time(read.elapsed(), idle), "{:?}", read.elapsed());
    drop(tx);
    assert!(body.frame().await.is_none());
}

/// A waker that counts how often it is woken.
struct Woken(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A body's one timer wakes nobody for nothing: once a part came, a handler
/// busy for longer than the time is not woken by it; when the handler waits
/// again, the timer runs again, the whole time from then: it wakes the
/// handler no sooner than the time after that wait began, and gives the
/// body up then.
#[tokio::test]
async fn a_body_timer_wakes_nobody_for_nothing() {
    use http_body_util::StreamBody;
    let idle = Duration::from_millis(300);
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let parts = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
    let mut body = Paced::new(StreamBody::new(Box::pin(parts)), idle);
    let woken = Arc::new(Woken(std::sync::atomic::AtomicUsize::new(0)));
    let waker = std::task::Waker::from(woken.clone());
    let mut cx = Context::from_waker(&waker);
    let count = || woken.0.load(std::sync::atomic::Ordering::SeqCst);
    let mut poll = |cx: &mut Context<'_>| hyper::body::Body::poll_frame(Pin::new(&mut body), cx);
    assert!(poll(&mut cx).is_pending(), "the handler waits");
    tx.send(part("one")).await.unwrap();
    assert!(matches!(poll(&mut cx), Poll::Ready(Some(Ok(_)))));
    let after = count();
    tokio::time::sleep(idle * 3).await;
    assert_eq!(count(), after, "the busy handler is not woken");
    let waits = Instant::now();
    assert!(poll(&mut cx).is_pending(), "the handler waits again");
    let woke = tokio::time::timeout(watched(idle), async {
        while count() == after {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        woke.is_ok() && in_its_time(waits.elapsed(), idle),
        "{:?}",
        waits.elapsed()
    );
    assert!(matches!(poll(&mut cx), Poll::Ready(Some(Err(_)))), "given up");
}

/// The head of a message to the MCP endpoint, with a body of `length` bytes
/// to follow.
fn to_mcp(length: usize) -> String {
    format!(
        "POST {} HTTP/1.1\r\nHost: 10.8.0.1\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {length}\r\n\r\n",
        crate::mcp::PATH
    )
}

/// The MCP endpoint, on both listeners: a body that stops is answered as
/// one that stopped arriving (408) at the body's deadline, not as one too
/// large; one over 64 KiB is answered as too large (413).
#[tokio::test]
async fn an_mcp_body_that_stops_is_not_too_large() {
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut s = connect(at, line, format!("{}{{\"jsonrpc\"", to_mcp(100)).as_bytes()).await;
        let (got, took) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(at_body_deadline(took), "{on:?}: {took:?}");
        assert!(
            got.starts_with("HTTP/1.1 408")
                && json_of(&got)["error"]["code"] == 408
                && got.contains("the request's body stopped arriving"),
            "{on:?}: {got}"
        );
        let big = crate::mcp::MAX_BODY + 1;
        let mut s = connect(at, line, format!("{}{}", to_mcp(big), " ".repeat(big)).as_bytes()).await;
        let (got, _) = ended_after(&mut s, Instant::now(), watched(BODY)).await;
        assert!(
            got.starts_with("HTTP/1.1 413") && got.contains("at most 64 KiB"),
            "{on:?}: {got}"
        );
    }
}

/// The body of `answer`, read as JSON.
fn json_of(answer: &str) -> Json {
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    serde_json::from_str(body).unwrap_or(Json::Null)
}

/// Each request on the home's listener carries its connection's address: a
/// connection from this machine is at home, and so is a PROXY line from
/// this machine naming an address of the home's network, while one naming
/// Tailscale's range is away.
#[tokio::test]
async fn a_request_on_the_home_listener_carries_its_address() {
    let h = home().await;
    let nia = person(&h.core, "nia", Rights::administrator()).await;
    let cookie = session(&h.core, &nia);
    let ask = format!(
        "GET /api/v1/session HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nX-Requested-With: test\r\n\r\n",
        crate::api::COOKIE
    );
    let (at, _) = open(&h.core, On::Home).await;
    for (line, at_home) in [
        ("", true),
        ("PROXY TCP4 100.64.0.5 127.0.0.1 51000 80\r\n", false),
        ("PROXY TCP4 192.168.1.5 127.0.0.1 51000 80\r\n", true),
    ] {
        let mut s = connect(at, line, ask.as_bytes()).await;
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{line:?}: {a}");
        assert_eq!(json_of(&a)["home_network"], json!(at_home), "{line:?}: {a}");
    }
}

/// Each request through the door carries the mark: failed sign-ins are
/// counted under the tunnel's own entry for the visitor the PROXY line
/// named, not under that address at home or under no address at all.
#[tokio::test]
async fn a_request_through_the_door_carries_the_mark() {
    let h = home().await;
    let (at, line) = open(&h.core, On::Door).await;
    let body = json!({ "user": "nobody", "password": "wrong" }).to_string();
    let sign_in = format!(
        "POST /api/v1/session/sign-in HTTP/1.1\r\nHost: 10.8.0.1\r\nX-Requested-With: test\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    // Five, after which a network waits (access.rs).
    for _ in 0..5 {
        let mut s = connect(at, line, sign_in.as_bytes()).await;
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 401"), "{a}");
    }
    let visitor = "10.8.0.2".parse().unwrap();
    let waits = |origin: Origin| lock(&h.core.attempts).wait_s(&[Key::From(Kind::SignIn, origin)], now_ms());
    assert!(waits(Origin::tunnel(visitor)).is_some(), "under tunnel:10.8.0.2");
    assert_eq!(waits(Origin::direct(visitor)), None, "not under 10.8.0.2 at home");
    assert_eq!(waits(Origin::Internal), None, "not under no address");
}

/// A listener that hands on what `inner` takes and keeps a copy of each
/// connection's socket, so that a test reads the options the server set on
/// it.
#[cfg(unix)]
struct Keeping<L> {
    inner: L,
    kept: tokio::sync::mpsc::UnboundedSender<std::net::TcpStream>,
}

#[cfg(unix)]
impl<L> axum::serve::Listener for Keeping<L>
where
    L: axum::serve::Listener<Io = crate::cutoff::Cut<TcpStream>>,
{
    type Io = crate::cutoff::Cut<TcpStream>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = self.inner.accept().await;
        let copy = std::os::fd::AsFd::as_fd(io.get_ref())
            .try_clone_to_owned()
            .unwrap();
        self.kept.send(std::net::TcpStream::from(copy)).unwrap();
        (io, addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// Every connection of both listeners, as the core serves them (each
/// cut off at its stop's deadline), sends at once: `TCP_NODELAY` is on on the
/// socket the server took, while the client's own socket keeps the
/// system's default.
#[cfg(unix)]
#[tokio::test]
async fn every_connection_sends_at_once() {
    let h = home().await;
    for on in BOTH {
        let (tx, mut kept) = tokio::sync::mpsc::unbounded_channel();
        let cut = crate::cutoff::Cutoff::default();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let app = crate::app(h.core.clone());
        let line = match on {
            On::Home => {
                let inner = cut.listener(crate::proxy::Listener::new(l).unwrap());
                let l = Keeping { inner, kept: tx };
                tokio::spawn(serve(l, app, WAITS, std::future::pending()));
                ""
            }
            On::Door => {
                let inner = cut.listener(crate::tunnel_door::Door::new(l).unwrap());
                let l = Keeping { inner, kept: tx };
                tokio::spawn(serve(l, app, WAITS, std::future::pending()));
                "PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n"
            }
        };
        let mut s = connect(at, line, ROBOTS.as_bytes()).await;
        let a = answer(&mut s).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        let taken = kept.recv().await.unwrap();
        assert!(taken.nodelay().unwrap(), "{on:?}: the server's socket");
        assert!(!s.nodelay().unwrap(), "{on:?}: the client's socket");
    }
}

/// What is logged on the thread of a test, by its message.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Logged {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut m = Message(String::new());
        event.record(&mut m);
        lock(&self.0).push(m.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// A kept-alive connection that ends idle, when the time for its next head
/// is up, leaves no line in the log; bytes that are no request still leave
/// theirs, at debug level, on both listeners.
#[tokio::test]
async fn an_idle_connections_end_is_not_logged() {
    // A second listener to the log is held: with one alone, `tracing` asks
    // only the thread that comes to a line first whether it is heard, and a
    // test beside this one would answer no for all.
    let _second = tracing::Dispatch::new(Logged::default());
    let logged = Logged::default();
    let _on = tracing::subscriber::set_default(logged.clone());
    let h = home().await;
    for on in BOTH {
        let (at, line) = open(&h.core, on).await;
        let mut idle = connect(at, line, ROBOTS.as_bytes()).await;
        let a = answer(&mut idle).await.unwrap_or_default();
        assert!(a.starts_with("HTTP/1.1 200"), "{on:?}: {a}");
        let took = closed_after(&mut idle, Instant::now(), watched(WAIT)).await;
        assert!(near(took, WAIT), "{on:?}: {took:?}");
        let mut junk = connect(at, line, b"\x01\x02\x03 / HTTP/1.1\r\n\r\n").await;
        let (got, closed) = ended_after(&mut junk, Instant::now(), watched(Duration::ZERO)).await;
        assert!(
            got.starts_with("HTTP/1.1 400") && closed.is_some(),
            "{on:?}: {got}"
        );
    }
    // The connections' tasks log their end after they closed their sockets.
    let ends = || -> Vec<String> {
        lock(&logged.0)
            .iter()
            .filter(|m| m.starts_with("a connection ended"))
            .cloned()
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while ends().len() < 2 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let ended = ends();
    assert_eq!(
        ended.len(),
        2,
        "the bytes that are no request, on each listener: {ended:?}"
    );
    assert!(!ended.iter().any(|m| m.contains("timeout")), "{ended:?}");
}
