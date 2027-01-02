//! The core's stop on both listeners: a request that finishes within
//! [`STOP_WAIT`] is answered; one whose headers or body never finish is cut
//! off at [`STOP_WAIT`] and the stop goes on; an event connection ends at the
//! stop itself, with a close frame that says the server is going away.

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::*;
use crate::api::tests::{PASSWORD, home, person, session, taken_and_read};
use crate::core::Core;
use crate::model::Rights;

/// The home's own listener, served as the core serves it, on a port the
/// system picks.
async fn home_listener(core: &Arc<Core>) -> (SocketAddr, JoinHandle<Result<(), String>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let l = crate::proxy::Listener::new(l).unwrap();
    let c = core.clone();
    (
        at,
        tokio::spawn(async move { crate::serve_home(&c, l, crate::app(c.clone())).await }),
    )
}

/// A connection that begins with `first` (a PROXY line through the door,
/// nothing on the home's listener) and then says `rest`.
async fn open(at: SocketAddr, first: &str, rest: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(at).await.unwrap();
    s.write_all(first.as_bytes()).await.unwrap();
    s.write_all(rest).await.unwrap();
    s
}

/// A request whose body never comes whole, and one whose headers never end.
fn stalled() -> [&'static [u8]; 2] {
    [
        b"POST /api/v1/session/sign-in HTTP/1.1\r\nHost: 10.8.0.1\r\nX-Requested-With: test\r\n\
          Content-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"user\":",
        b"GET /robots.txt HTTP/1.1\r\nHost: 10",
    ]
}

/// A sign-in whose body is half there, and the half to come.
fn half_sign_in() -> (String, String) {
    let body = json!({ "user": "amy", "password": PASSWORD }).to_string();
    let (first, rest) = body.split_at(body.len() / 2);
    (
        format!(
            "POST /api/v1/session/sign-in HTTP/1.1\r\nHost: 10.8.0.1\r\nX-Requested-With: test\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{first}",
            body.len()
        ),
        rest.to_owned(),
    )
}

/// What came back until the connection closed, or nothing came for `quiet`.
async fn read_all(s: &mut TcpStream, quiet: Duration) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        match tokio::time::timeout(quiet, s.read(&mut b)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return (out, true),
            Ok(Ok(n)) => out.extend_from_slice(&b[..n]),
            Err(_) => return (out, false),
        }
    }
}

/// Whether `took` is the deadline: not before it, and not long after.
fn at_the_deadline(took: Duration) -> bool {
    took >= STOP_WAIT - Duration::from_millis(500) && took <= STOP_WAIT + Duration::from_secs(2)
}

#[tokio::test]
async fn the_home_listener_cuts_off_a_request_that_does_not_finish() {
    let h = home().await;
    person(&h.core, "amy", Rights::administrator()).await;
    let (at, served) = home_listener(&h.core).await;
    let (head, rest) = half_sign_in();
    let mut finishing = open(at, "", head.as_bytes()).await;
    let mut stuck = Vec::new();
    for r in stalled() {
        stuck.push(open(at, "", r).await);
    }
    // The listener has taken the three and read what each sent.
    taken_and_read(at, 1 + stuck.len()).await;
    let asked = tokio::time::Instant::now();
    h.core.quit.notify_one();
    // A request that finishes in time is still answered.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !served.is_finished(),
        "the listener waits for the request on its way"
    );
    finishing.write_all(rest.as_bytes()).await.unwrap();
    let (answer, _) = read_all(&mut finishing, Duration::from_secs(2)).await;
    assert!(
        answer.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    // The others are cut off at the deadline, and the stop goes on.
    tokio::time::timeout(STOP_WAIT + Duration::from_secs(3), served)
        .await
        .expect("the home listener's stop ends at the deadline")
        .unwrap()
        .unwrap();
    assert!(at_the_deadline(asked.elapsed()), "{:?}", asked.elapsed());
    for mut s in stuck {
        let (got, closed) = read_all(&mut s, Duration::from_secs(1)).await;
        assert!(closed, "cut off");
        assert!(
            !got.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&got)
        );
    }
}

#[tokio::test]
async fn the_tunnel_door_cuts_off_a_request_that_does_not_finish() {
    let h = home().await;
    let serving = crate::tunnel_door::start(&h.core, crate::app(h.core.clone()), &crate::tunnel_door::AT)
        .await
        .unwrap();
    let at = serving.at;
    let line = "PROXY TCP4 10.8.0.3 10.8.0.1 51000 80\r\n";
    let mut stuck = Vec::new();
    for r in stalled() {
        stuck.push(open(at, line, r).await);
    }
    // The door has taken both and the server read what each sent.
    taken_and_read(at, stuck.len()).await;
    // The core's stop is asked; the core then waits for the door.
    let asked = tokio::time::Instant::now();
    h.core.stop.notify_waiters();
    tokio::time::timeout(STOP_WAIT + Duration::from_secs(3), serving.stop())
        .await
        .expect("the door's stop ends at the deadline");
    assert!(at_the_deadline(asked.elapsed()), "{:?}", asked.elapsed());
    for mut s in stuck {
        let (_, closed) = read_all(&mut s, Duration::from_secs(1)).await;
        assert!(closed, "cut off");
    }
}

/// Opens an event connection of `cookie` on `at`, after `first`.
async fn events(at: SocketAddr, first: &str, cookie: &str) -> TcpStream {
    let mut s = open(
        at,
        first,
        format!(
            "GET /ws/v1/events HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={cookie}\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            crate::api::COOKIE
        )
        .as_bytes(),
    )
    .await;
    let mut b = [0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut b))
        .await
        .unwrap()
        .unwrap();
    let head = String::from_utf8_lossy(&b[..n]).into_owned();
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    s
}

/// The connection's next frame is a close frame with the code 1001 (going
/// away), and the connection then ends.
async fn going_away(s: &mut TcpStream) {
    let (got, closed) = read_all(s, Duration::from_secs(3)).await;
    assert!(got.len() >= 4, "a close frame: {got:?}");
    assert_eq!(got[0], 0x88, "a close frame: {got:?}");
    assert_eq!(u16::from_be_bytes([got[2], got[3]]), 1001, "going away: {got:?}");
    assert!(closed, "the connection ends");
}

#[tokio::test]
async fn an_event_connection_ends_at_the_stop_on_the_home_listener() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let cookie = session(&h.core, &amy);
    let (at, served) = home_listener(&h.core).await;
    let mut s = events(at, "", &cookie).await;
    let asked = tokio::time::Instant::now();
    h.core.quit.notify_one();
    going_away(&mut s).await;
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    tokio::time::timeout(STOP_WAIT + Duration::from_secs(3), served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn an_event_connection_ends_at_the_stop_through_the_door() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let cookie = session(&h.core, &amy);
    let serving = crate::tunnel_door::start(&h.core, crate::app(h.core.clone()), &crate::tunnel_door::AT)
        .await
        .unwrap();
    let mut s = events(serving.at, "PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n", &cookie).await;
    let asked = tokio::time::Instant::now();
    h.core.stop.notify_waiters();
    going_away(&mut s).await;
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    tokio::time::timeout(STOP_WAIT + Duration::from_secs(3), serving.stop())
        .await
        .unwrap();
}
