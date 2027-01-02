//! The library against a real core, in this process: pairing through the
//! library's own calls, `/api/v1/session` through the proxy with and
//! without the start's secret, a WebSocket through the proxy, the file
//! surviving a restart, a wrong sealing key, a removed phone, the secret
//! moving forward with a lost answer and by itself after 24 hours, the
//! other address when the first fails, a code used twice. Then the pieces
//! alone: the file, the head of a request, the order of addresses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_core::core::{Config, Core};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::keep::{self, Kept, SealingKey};
use crate::proxy::{self, StartSecret};
use crate::route::{self, Target, Way};
use crate::{Link, PairStep, State};

// ------------------------------------------------------------ a real core

struct Home {
    core: Arc<Core>,
    /// The home's own listener (the browser's).
    at: SocketAddr,
    dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        self.core.quit.notify_waiters();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp(what: &str) -> PathBuf {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).unwrap();
    let name: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let d = std::env::temp_dir().join(format!("homesm-link-android-{what}-{name}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A core with its own listener and the link's listener on ports the
/// system picks, its first run made: the administrator's session cookie.
async fn home() -> (Home, String) {
    let dir = temp("home");
    let core = Core::open(Config {
        data_dir: dir.join("data"),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: Some("127.0.0.1:0".into()),
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    let routes = homesm_core::app(core.clone());
    homesm_core::app_link::start(&core, routes.clone()).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let listener = homesm_core::proxy::Listener::new(l).unwrap();
    let c = core.clone();
    tokio::spawn(async move {
        let _ = homesm_core::serve_home(&c, listener, routes).await;
    });
    let home = Home { core, at, dir };
    let setup = json!({
        "home_name": "Our home", "time_zone": "Europe/London", "language": "en",
        "person": { "name": "Amy", "user": "amy", "password": "a-long-test-password-1" },
    });
    let r = http(home.at, "POST", "/api/v1/system/setup", &[], Some(&setup)).await;
    assert!(r.status < 300, "setup: {} {}", r.status, r.body);
    let cookie = r
        .headers
        .iter()
        .filter(|(n, _)| n == "set-cookie")
        .find_map(|(_, v)| v.split(';').next().filter(|c| c.starts_with("homesm_session=")))
        .expect("the first run signs in")
        .to_owned();
    (home, cookie)
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn json(&self) -> Json {
        serde_json::from_str(&self.body).unwrap_or(Json::Null)
    }
}

/// One HTTP/1.1 request on a connection of its own; `None` when the
/// connection was closed without an answer.
async fn try_http(
    to: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Json>,
) -> Option<Answer> {
    let mut s = TcpStream::connect(to).await.ok()?;
    let body = body.map(Json::to_string).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Requested-With: test\r\nContent-Length: {}\r\n",
        to.port(),
        body.len()
    );
    if !body.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (n, v) in headers {
        req.push_str(&format!("{n}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    s.write_all(req.as_bytes()).await.ok()?;
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut got)).await;
    let end = proxy::head_end(&got)?;
    let head = String::from_utf8_lossy(&got[..end]).to_string();
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let mut rest = got[end..].to_vec();
    if headers
        .iter()
        .any(|(n, v)| n == "transfer-encoding" && v.eq_ignore_ascii_case("chunked"))
    {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(nl) = rest[at..].windows(2).position(|w| w == b"\r\n") {
            let size =
                usize::from_str_radix(std::str::from_utf8(&rest[at..at + nl]).ok()?.trim(), 16).ok()?;
            at += nl + 2;
            if size == 0 {
                break;
            }
            out.extend_from_slice(&rest[at..at + size]);
            at += size + 2;
        }
        rest = out;
    }
    Some(Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&rest).to_string(),
    })
}

async fn http(
    to: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Json>,
) -> Answer {
    try_http(to, method, path, headers, body)
        .await
        .unwrap_or_else(|| panic!("{method} {path}: no answer"))
}

/// Waits until `ready`, 20 s at most.
async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} did not happen");
}

/// Waits until the page shows the phone's six digits too: the phone has them
/// a moment before the home has the phone's name, and the person's answer
/// counts only from then on.
async fn on_the_page(home: &Home, cookie: &str) {
    for _ in 0..2000 {
        let page = http(home.at, "GET", "/api/v1/phones", &[("Cookie", cookie)], None).await;
        if page.json()["pairing"]["state"] == "connected" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the page did not show the phone");
}

fn key(b: u8) -> [u8; 32] {
    [b; 32]
}

/// Pairs `link` with the home as the session's person: the code from
/// Settings › Phones, the library's own pairing, the person's confirmation
/// once the page shows the same six digits.
async fn pair(home: &Home, cookie: &str, link: &Link) {
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing",
        &[("Cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    let code = r.json()["code"].as_str().unwrap().to_owned();
    // On the home network: its handle (any but 0 on Linux).
    link.network(1);
    link.pair(&code, "Amy's phone", "Pixel 9").unwrap();
    until("the six digits", || {
        matches!(link.status().pairing, PairStep::Compare(_))
    })
    .await;
    on_the_page(home, cookie).await;
    let PairStep::Compare(digits) = link.status().pairing else {
        unreachable!()
    };
    assert_eq!(digits.len(), 6);
    let page = http(home.at, "GET", "/api/v1/phones", &[("Cookie", cookie)], None).await;
    assert_eq!(
        page.json()["pairing"]["compare"],
        json!(digits),
        "the page shows the same digits"
    );
    // The phone does not take its pairing before the person confirms.
    assert_eq!(link.status().state, State::NotPaired);
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing/confirm",
        &[("Cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The home has answered; the phone keeps nothing before the person's tap on it.
    let mut answered = false;
    for _ in 0..200 {
        let page = http(home.at, "GET", "/api/v1/phones", &[("Cookie", cookie)], None).await;
        if page.json()["pairing"].is_null() {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(answered);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        matches!(link.status().pairing, PairStep::Compare(_)),
        "the digits stay"
    );
    assert_eq!(link.status().state, State::NotPaired);
    assert_eq!(link.generation(), None);
    assert!(link.confirm_pairing());
    assert_eq!(link.status().pairing, PairStep::Paired);
    assert_eq!(link.status().state, State::Connecting);
}

/// A request through the proxy that is closed unanswered, and the state after it.
async fn refused(port: u16, cookie: &str, link: &Link) -> State {
    assert!(
        through(port, "/api/v1/session", &[("Cookie", cookie)])
            .await
            .is_none()
    );
    link.status().state
}

/// A request through the proxy with `headers`.
async fn through(port: u16, path: &str, headers: &[(&str, &str)]) -> Option<Answer> {
    try_http(
        SocketAddr::from(([127, 0, 0, 1], port)),
        "GET",
        path,
        headers,
        None,
    )
    .await
}

fn cookie_of(secret: &str) -> String {
    format!("{}={secret}", proxy::COOKIE)
}

// ------------------------------------------------------------ the tests

#[tokio::test(flavor = "current_thread")]
async fn a_phone_pairs_and_its_proxy_lets_in_only_the_starts_secret() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let file = dir.join("link.sealed");
    let link = Link::start(&file, &key(7)).unwrap();
    assert_eq!(link.status().state, State::NotPaired);
    assert!(link.proxy(0).is_err(), "no proxy before a pairing");
    pair(&home, &cookie, &link).await;
    assert!(file.exists());
    // Nothing of the secret is in clear in the file.
    let sealed = std::fs::read(&file).unwrap();
    assert!(sealed.starts_with(keep::HEADER));
    assert!(!String::from_utf8_lossy(&sealed).contains("ph_"));

    let (port, secret) = link.proxy(0).unwrap();
    assert_eq!(
        link.proxy(0).unwrap(),
        (port, secret.clone()),
        "one proxy a start"
    );
    // Without the start's secret: closed without an answer, nothing reaches the home.
    let wrong = StartSecret::random().unwrap();
    let wrong = cookie_of(wrong.text());
    for h in [
        vec![],
        vec![("Cookie", wrong.as_str())],
        vec![("X-Homesm-Link", &secret[..42])],
        // A browser's own session cookie does not pass for it.
        vec![("Cookie", cookie.as_str())],
    ] {
        assert!(through(port, "/api/v1/session", &h).await.is_none());
    }
    // The cookie, among others, and the header: the phone's own request, as its person.
    let both = format!("theme=dark; {}; lang=en", cookie_of(&secret));
    for h in [("Cookie", both.as_str()), ("X-Homesm-Link", secret.as_str())] {
        let r = through(port, "/api/v1/session", &[h]).await.unwrap();
        assert_eq!(r.status, 200, "{}", r.body);
        let v = r.json();
        assert_eq!(v["linked"], json!(true));
        assert_eq!(v["person"]["name"], json!("Amy"));
        assert_eq!(v["home_network"], json!(true), "a link at home is at home");
    }
    assert_eq!(link.status().state, State::LinkedHome);
    // A larger answer, byte for byte.
    let r = through(port, "/api/v1/phones", &[("X-Homesm-Link", &secret)])
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["phones"].as_array().unwrap().len(), 1);
    // A phone pairs no phone, through the proxy as on any link.
    let r = try_http(
        SocketAddr::from(([127, 0, 0, 1], port)),
        "POST",
        "/api/v1/phones/pairing",
        &[("X-Homesm-Link", &secret)],
        None,
    )
    .await
    .unwrap();
    assert_eq!(r.status, 403);
    // A second pairing on a paired library is refused before it starts.
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let code = r.json()["code"].as_str().unwrap().to_owned();
    assert_eq!(link.pair(&code, "a", "b"), Err(crate::PairError::AlreadyPaired));
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_websocket_goes_through_the_proxy() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(1)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("ws://127.0.0.1:{port}/ws/v1/events"))
        .header("Host", format!("127.0.0.1:{port}"))
        .header("Cookie", cookie_of(&secret))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .unwrap();
    let (mut ws, answer) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
    assert_eq!(answer.status().as_u16(), 101);
    ws.send(tokio_tungstenite::tungstenite::Message::text(r#"{"op":"ping"}"#))
        .await
        .unwrap();
    let pong = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(m)) = ws.next().await {
            if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
                let v: Json = serde_json::from_str(t.as_str()).unwrap_or(Json::Null);
                if v["type"] == "pong" {
                    return true;
                }
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(pong, "the event connection answered through the proxy");
    // A WebSocket without the start's secret is closed unanswered like any request.
    assert!(
        through(
            port,
            "/ws/v1/events",
            &[("Upgrade", "websocket"), ("Connection", "Upgrade")],
        )
        .await
        .is_none()
    );
    drop(ws);
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn the_file_survives_a_restart_and_opens_with_its_key_alone() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let file = dir.join("link.sealed");
    let link = Link::start(&file, &key(3)).unwrap();
    pair(&home, &cookie, &link).await;
    let (first_port, first_secret) = link.proxy(0).unwrap();
    drop(link);
    let sealed = std::fs::read(&file).unwrap();

    // Another key: refused, and the file is left as it was.
    assert_eq!(
        Link::start(&file, &key(4)).err(),
        Some(crate::StartError::Unreadable)
    );
    assert_eq!(Link::start(&file, &[3u8; 16]).err(), Some(crate::StartError::Key));
    assert_eq!(std::fs::read(&file).unwrap(), sealed);

    // The same key: paired, a new start's secret, the same port asked for again.
    let link = Link::start(&file, &key(3)).unwrap();
    assert_eq!(link.status().state, State::Connecting);
    assert_eq!(link.generation(), Some((1, false)));
    let (port, secret) = link.proxy(first_port).unwrap();
    assert_eq!(
        port, first_port,
        "the same port again, so the page keeps its origin"
    );
    assert_ne!(secret, first_secret, "each start its own secret");
    assert!(
        through(port, "/api/v1/session", &[("Cookie", &cookie_of(&first_secret))])
            .await
            .is_none(),
        "the last start's secret is no good"
    );
    let r = through(port, "/api/v1/session", &[("Cookie", &cookie_of(&secret))])
        .await
        .unwrap();
    assert_eq!(r.status, 200);

    // Forgetting: the file goes, the proxy ends.
    link.forget().unwrap();
    assert!(!file.exists());
    assert_eq!(link.status().state, State::NotPaired);
    assert!(
        through(port, "/api/v1/session", &[("Cookie", &cookie_of(&secret))])
            .await
            .is_none()
    );
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_removed_phone_is_told_so() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(5)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    assert_eq!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .unwrap()
            .status,
        200
    );
    let phones = http(home.at, "GET", "/api/v1/phones", &[("Cookie", &cookie)], None).await;
    let id = phones.json()["phones"][0]["id"].as_str().unwrap().to_owned();
    let r = http(
        home.at,
        "DELETE",
        &format!("/api/v1/phones/{id}"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert!(r.status < 300, "{}", r.body);
    // Each request is closed unanswered. A round counts once in 2 minutes,
    // and three spread over 10 minutes say why; before that, no way.
    assert_eq!(
        refused(port, &c, &link).await,
        State::NoWay,
        "one refusal can be a limit of the moment"
    );
    for _ in 0..5 {
        assert_eq!(
            refused(port, &c, &link).await,
            State::NoWay,
            "rounds close together count once"
        );
    }
    link.later(crate::ROUND_EVERY_MS);
    assert_eq!(refused(port, &c, &link).await, State::NoWay);
    link.later(crate::ROUND_EVERY_MS);
    assert_eq!(
        refused(port, &c, &link).await,
        State::NoWay,
        "three rounds within 4 minutes are not enough"
    );
    link.later(crate::REFUSALS_OVER_MS);
    assert_eq!(refused(port, &c, &link).await, State::Removed);
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn the_secret_moves_forward_and_a_lost_answer_costs_nothing() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let file = dir.join("link.sealed");
    let link = Link::start(&file, &key(9)).unwrap();
    pair(&home, &cookie, &link).await;
    assert_eq!(link.generation(), Some((1, false)));

    // The answer is lost: the phone keeps both, written to its file.
    assert_eq!(link.advance_now(true).await, Ok(1));
    assert_eq!(link.generation(), Some((1, true)));
    drop(link);
    // Started again from the file, the next link tries the next secret
    // first; the home holds it, and the old one is forgotten.
    let link = Link::start(&file, &key(9)).unwrap();
    assert_eq!(link.generation(), Some((1, true)));
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    assert_eq!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .unwrap()
            .status,
        200
    );
    assert_eq!(link.generation(), Some((2, false)));
    // With the answer: generation 3, and links go on.
    assert_eq!(link.advance_now(false).await, Ok(3));
    assert_eq!(link.generation(), Some((3, false)));
    assert_eq!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .unwrap()
            .status,
        200
    );
    drop(link);
    let link = Link::start(&file, &key(9)).unwrap();
    assert_eq!(link.generation(), Some((3, false)), "kept as moved");

    // By itself, once the secret is 24 hours old: any link sets it off.
    link.age(crate::ADVANCE_AFTER_MS + 1000);
    link.check();
    until("the move forward by itself", || {
        link.generation() == Some((4, false))
    })
    .await;
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn the_other_address_is_tried_when_one_fails() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(2)).unwrap();
    pair(&home, &cookie, &link).await;
    let real = format!("127.0.0.1:{}", home.core.app_link.at_home().unwrap().port());
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        a.to_string()
    };
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    // On the home network: the home address first; it is dead, so the outside one.
    link.readdress(vec![dead.clone()], vec![real.clone()]);
    link.network(1);
    assert_eq!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .unwrap()
            .status,
        200
    );
    assert_eq!(link.status().state, State::LinkedOutside);
    // Away: the outside one first; dead, so the home one.
    link.readdress(vec![real.clone()], vec![dead.clone()]);
    link.network(0);
    assert_eq!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .unwrap()
            .status,
        200
    );
    assert_eq!(link.status().state, State::LinkedHome);
    // Neither answers: no way to the home, and the connection is closed.
    link.readdress(vec![dead.clone()], vec![dead]);
    assert!(
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .is_none()
    );
    assert_eq!(link.status().state, State::NoWay);
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_code_used_twice_and_a_refusal_are_said() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let first = Link::start(&dir.join("a"), &key(1)).unwrap();
    first.network(1);
    // The person refuses on the page.
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let code = r.json()["code"].as_str().unwrap().to_owned();
    first.pair(&code, "Amy's phone", "Pixel 9").unwrap();
    until("the six digits", || {
        matches!(first.status().pairing, PairStep::Compare(_))
    })
    .await;
    on_the_page(&home, &cookie).await;
    let r = http(
        home.at,
        "DELETE",
        "/api/v1/phones/pairing",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert!(r.status < 300, "{}", r.body);
    until("the refusal", || first.status().pairing == PairStep::Refused).await;
    assert_eq!(first.status().state, State::NotPaired);
    assert!(!dir.join("a").exists());

    // A code used once is closed to a second phone.
    pair(&home, &cookie, &first).await;
    let r = http(home.at, "GET", "/api/v1/phones", &[("Cookie", &cookie)], None).await;
    assert_eq!(r.json()["phones"].as_array().unwrap().len(), 1);
    let second = Link::start(&dir.join("b"), &key(1)).unwrap();
    second.network(1);
    second.pair(&code, "Bob's phone", "Pixel 8").unwrap();
    until("the code to be refused", || {
        !matches!(second.status().pairing, PairStep::Connecting)
    })
    .await;
    assert_eq!(second.status().pairing, PairStep::Used);
    // Not a code, a name a phone may not give.
    assert_eq!(second.pair("hello", "a", "b"), Err(crate::PairError::BadCode));
    assert_eq!(
        second.pair(&code, "Amy\u{200b}", "b"),
        Err(crate::PairError::BadName)
    );
    drop((first, second));
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------ the pieces

fn kept() -> Kept {
    Kept {
        phone: homesm_link::client::Phone {
            fingerprint: "a".repeat(43),
            id: "ph_abc".into(),
            generation: 4,
            secret: homesm_link::Secret::from_bytes([0x11; 32]),
            addresses: vec!["192.168.1.5:8443".into(), "home.example.net:443".into()],
            next: Some(homesm_link::Secret::from_bytes([0x22; 32])),
        },
        home: vec!["192.168.1.5:8443".into()],
        outside: vec!["home.example.net:443".into()],
        since_ms: 1_700_000_000_000,
        next_alt: Some(homesm_link::Secret::from_bytes([0x33; 32])),
        retry_ms: 1_700_000_100_000,
        backoff_ms: 7_200_000,
    }
}

#[test]
fn the_file_opens_with_its_key_alone_and_shows_nothing_in_clear() {
    let k = SealingKey::from_slice(&[7; 32]).unwrap();
    let sealed = keep::seal(&kept(), &k).unwrap();
    assert_eq!(keep::open(&sealed, &k).unwrap(), kept());
    // Two seals of the same: other nonces, other bytes.
    assert_ne!(keep::seal(&kept(), &k).unwrap(), sealed);
    let text = String::from_utf8_lossy(&sealed);
    assert!(!text.contains("ph_abc") && !text.contains("192.168") && !text.contains("ERERER"));
    let other = SealingKey::from_slice(&[8; 32]).unwrap();
    assert_eq!(keep::open(&sealed, &other), Err(keep::KeepError::Unreadable));
    // A changed byte anywhere, the header among them, is refused.
    for at in [0, keep::HEADER.len() + 3, sealed.len() - 1] {
        let mut bad = sealed.clone();
        bad[at] ^= 1;
        assert_eq!(
            keep::open(&bad, &k),
            Err(keep::KeepError::Unreadable),
            "byte {at}"
        );
    }
    assert_eq!(keep::open(&sealed[..20], &k), Err(keep::KeepError::Unreadable));
    assert!(SealingKey::from_slice(&[1; 31]).is_none());
    // On disk: written, read, removed.
    let dir = temp("file");
    let p = dir.join("f");
    assert_eq!(keep::read(&p, &k), Err(keep::KeepError::Missing));
    keep::write(&p, &kept(), &k).unwrap();
    assert_eq!(keep::read(&p, &k).unwrap(), kept());
    assert!(!dir.join("f.new").exists());
    keep::remove(&p).unwrap();
    assert_eq!(keep::read(&p, &k), Err(keep::KeepError::Missing));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_head_shows_the_secret_in_the_cookie_or_the_header_only() {
    let s = StartSecret::random().unwrap();
    let t = s.text().to_owned();
    assert_eq!(t.len(), 43);
    let head = |extra: &str| format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:5\r\n{extra}\r\n");
    assert!(proxy::shows_secret(
        head(&format!("Cookie: homesm_link={t}\r\n")).as_bytes(),
        &s
    ));
    assert!(proxy::shows_secret(
        head(&format!("cookie: a=1;homesm_link={t} ; b=2\r\n")).as_bytes(),
        &s
    ));
    assert!(proxy::shows_secret(
        head(&format!("X-HomeSM-Link:   {t}\r\n")).as_bytes(),
        &s
    ));
    assert!(!proxy::shows_secret(head("").as_bytes(), &s));
    assert!(!proxy::shows_secret(
        head(&format!("Cookie: xhomesm_link={t}\r\n")).as_bytes(),
        &s
    ));
    assert!(!proxy::shows_secret(
        head(&format!("Cookie: homesm_link={t}x\r\n")).as_bytes(),
        &s
    ));
    assert!(!proxy::shows_secret(
        head(&format!("X-Other: {t}\r\n")).as_bytes(),
        &s
    ));
    // In the request line or a body it is not shown.
    assert!(!proxy::shows_secret(
        format!("GET /?homesm_link={t} HTTP/1.1\r\n\r\n").as_bytes(),
        &s
    ));
    assert!(proxy::is_upgrade(head("Upgrade: WebSocket\r\n").as_bytes()));
    assert!(!proxy::is_upgrade(head("").as_bytes()));
    assert_eq!(proxy::head_end(b"GET / HTTP/1.1\r\n\r\nbody"), Some(18));
    assert_eq!(proxy::head_end(b"GET / HTTP/1.1\r\n"), None);
    assert_eq!(format!("{s:?}"), "StartSecret(..)");
}

#[tokio::test(flavor = "current_thread")]
async fn a_head_is_read_whole_and_not_beyond_its_limit() {
    let (a, mut b) = tokio::io::duplex(64 * 1024);
    b.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    b.write_all(b"\r\nGET /2 HTTP/1.1\r\n\r\n").await.unwrap();
    let mut r = proxy::Reader::new(a);
    assert_eq!(
        r.head().await.unwrap().unwrap(),
        b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"
    );
    assert_eq!(
        r.head().await.unwrap().unwrap(),
        b"GET /2 HTTP/1.1\r\n\r\n",
        "the next head, from what was read"
    );
    let (a, mut b) = tokio::io::duplex(64 * 1024);
    b.write_all(&vec![b'a'; proxy::MAX_HEAD + 10]).await.unwrap();
    assert!(proxy::Reader::new(a).head().await.unwrap().is_none());
}

#[test]
fn addresses_are_tried_in_order() {
    let home = vec!["192.168.1.5:8443".to_owned()];
    let outside = vec!["home.example.net:443".to_owned()];
    let t = |a: &str, way| Target {
        address: a.to_owned(),
        way,
    };
    assert_eq!(
        route::order(&home, &outside, Way::Home),
        vec![t(&home[0], Way::Home), t(&outside[0], Way::Outside)]
    );
    assert_eq!(
        route::order(&home, &outside, Way::Outside),
        vec![t(&outside[0], Way::Outside), t(&home[0], Way::Home)]
    );
    assert_eq!(
        route::order(&home, &[], Way::Outside),
        vec![t(&home[0], Way::Home)]
    );
    assert_eq!(route::first(None, 0), Way::Outside);
    assert_eq!(route::first(None, 42), Way::Home);
    assert_eq!(
        route::first(Some(Way::Outside), 42),
        Way::Outside,
        "what worked last"
    );
}

#[test]
fn a_secret_is_due_after_24_hours() {
    assert!(!crate::advance_due(1000, 1000 + crate::ADVANCE_AFTER_MS - 1));
    assert!(crate::advance_due(1000, 1000 + crate::ADVANCE_AFTER_MS));
    assert!(!crate::advance_due(5000, 1000), "a clock set back is not due");
}

#[test]
fn the_status_names_no_secret() {
    let s = crate::Status {
        state: State::LinkedOutside,
        outside: true,
        pairing: PairStep::Compare("012345".into()),
    };
    let v: Json = serde_json::from_str(&s.to_json()).unwrap();
    assert_eq!(
        v,
        json!({"state": "linked_outside", "paired": true, "outside": true, "pairing": "compare", "compare": "012345"})
    );
    let names: Vec<&str> = [
        State::NotPaired,
        State::Connecting,
        State::LinkedHome,
        State::LinkedOutside,
        State::Removed,
        State::Intercepted,
        State::NoWay,
    ]
    .iter()
    .map(|s| s.name())
    .collect();
    assert_eq!(
        names,
        [
            "not_paired",
            "connecting",
            "linked_home",
            "linked_outside",
            "refused_removed",
            "intercepted",
            "no_way"
        ]
    );
}

// ------------------------------------------------------------ the review's round

/// A code from the home's page, its addresses replaced by `a`.
fn with_addresses(code: &str, a: &str) -> String {
    format!("{}a={a}", &code[..code.find("a=").unwrap()])
}

async fn new_code(home: &Home, cookie: &str) -> String {
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing",
        &[("Cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.json()["code"].as_str().unwrap().to_owned()
}

#[test]
fn a_code_leads_only_to_the_home_network() {
    for a in [
        "192.168.1.5:8443",
        "10.0.0.2:1",
        "172.16.0.1:1",
        "172.31.255.1:1",
        "169.254.1.1:1",
        "[fd00::5]:8443",
        "[fe80::1]:8443",
    ] {
        assert!(crate::home_address(a, false), "{a}");
    }
    for a in [
        "127.0.0.1:8443",
        "[::1]:8443",
        "8.8.8.8:8443",
        "172.32.0.1:1",
        "100.64.0.1:1",
        "[2001:db8::1]:8443",
        "home.example.net:443",
        "smhub.local:8443",
        "192.168.1.5",
    ] {
        assert!(!crate::home_address(a, false), "{a}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn pairing_needs_the_home_network_and_the_persons_tap_on_the_phone() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let file = dir.join("link.sealed");
    let link = Link::start(&file, &key(6)).unwrap();
    let code = new_code(&home, &cookie).await;
    // No Wi-Fi and no cable: refused before anything.
    assert_eq!(
        link.pair(&code, "Amy's phone", "Pixel 9"),
        Err(crate::PairError::NoHomeNetwork)
    );
    link.network(1);
    // A code that leads anywhere else: refused before anything.
    for a in [
        "8.8.8.8:8443",
        "home.example.net:8443",
        "192.168.1.5:8443,8.8.8.8:443",
    ] {
        assert_eq!(
            link.pair(&with_addresses(&code, a), "Amy's phone", "Pixel 9"),
            Err(crate::PairError::NotHomeAddress),
            "{a}"
        );
    }
    assert_eq!(link.status().pairing, PairStep::Idle);

    // Tapped on the phone first: it waits for the page; the page confirms; paired.
    link.pair(&code, "Amy's phone", "Pixel 9").unwrap();
    until("the six digits", || {
        matches!(link.status().pairing, PairStep::Compare(_))
    })
    .await;
    on_the_page(&home, &cookie).await;
    assert!(link.confirm_pairing());
    assert_eq!(link.status().pairing, PairStep::Waiting);
    assert!(!file.exists());
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing/confirm",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, 200);
    until("the pairing", || link.status().pairing == PairStep::Paired).await;
    assert!(file.exists());
    assert!(!link.confirm_pairing(), "nothing waits for a tap now");
    link.forget().unwrap();

    // "These are not my numbers" after the home answered: nothing kept, nothing replaced.
    let code = new_code(&home, &cookie).await;
    link.pair(&code, "Amy's phone", "Pixel 9").unwrap();
    until("the six digits", || {
        matches!(link.status().pairing, PairStep::Compare(_))
    })
    .await;
    on_the_page(&home, &cookie).await;
    let r = http(
        home.at,
        "POST",
        "/api/v1/phones/pairing/confirm",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    link.reject_pairing();
    assert_eq!(link.status().pairing, PairStep::Rejected);
    assert_eq!(link.status().state, State::NotPaired);
    assert!(!file.exists());
    assert!(
        !link.confirm_pairing(),
        "a rejected pairing is not taken by a later tap"
    );
    assert!(!file.exists());

    // Before the home answered: the pairing's connection ends, and the home's pairing with it.
    let code = new_code(&home, &cookie).await;
    link.pair(&code, "Amy's phone", "Pixel 9").unwrap();
    until("the six digits", || {
        matches!(link.status().pairing, PairStep::Compare(_))
    })
    .await;
    on_the_page(&home, &cookie).await;
    link.reject_pairing();
    let mut ended = false;
    for _ in 0..200 {
        let page = http(home.at, "GET", "/api/v1/phones", &[("Cookie", &cookie)], None).await;
        if page.json()["pairing"].is_null() || page.json()["pairing"]["state"] != "connected" {
            ended = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ended);
    assert!(!file.exists());
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn another_certificate_is_never_a_reason_to_pair_again() {
    let (other, other_cookie) = home().await;
    let (home, cookie) = home().await;
    // The other home makes its own link key.
    let _ = new_code(&other, &other_cookie).await;
    let impostor = format!("127.0.0.1:{}", other.core.app_link.at_home().unwrap().port());
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(8)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    link.readdress(vec![impostor], vec![]);
    for _ in 0..4 {
        assert_eq!(refused(port, &c, &link).await, State::Intercepted);
        link.later(crate::REFUSALS_OVER_MS);
    }
    drop(link);
    drop((home, other));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn every_link_of_the_library_counts_against_one_limit() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(4)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    assert_eq!(crate::LINKS, 7, "below the home's 8 a phone");
    let held = link.hold_places(u32::try_from(crate::LINKS).unwrap()).unwrap();
    let c = cookie_of(&secret);
    let request = tokio::spawn(async move {
        through(port, "/api/v1/session", &[("Cookie", &c)])
            .await
            .map(|a| a.status)
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!request.is_finished(), "no place: the request waits");
    drop(held);
    assert_eq!(request.await.unwrap(), Some(200));
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_lost_answer_and_a_cut_first_try_do_not_stall_the_move() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(10)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    let ok = |a: Option<Answer>| a.map(|a| a.status) == Some(200);
    // The answer to a move is lost: the home holds 2, the phone 1 and the next.
    assert_eq!(link.advance_now(true).await, Ok(1));
    assert_eq!(link.generation(), Some((1, true)));
    // The next link's tries with the next secret are cut: it links with 1, keeps the next,
    // and asks a move on a link of 1, which the home answers 409.
    link.cut_next_tries(2);
    assert!(ok(through(port, "/api/v1/session", &[("Cookie", &c)]).await));
    until("the home's 409", || link.moves() == (true, 1)).await;
    assert_eq!(link.generation(), Some((1, true)), "the next secret is kept");
    // Waiting after the 409: no move asked, no link opened for it.
    link.cut_next_tries(1);
    assert!(ok(through(port, "/api/v1/session", &[("Cookie", &c)]).await));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(link.moves(), (true, 1));
    // An hour on: asked again, 409 again, and the wait doubles.
    link.later(keep::BACKOFF_FIRST_MS + 1000);
    link.cut_next_tries(2);
    assert!(ok(through(port, "/api/v1/session", &[("Cookie", &c)]).await));
    until("the second 409", || link.moves() == (true, 2)).await;
    link.later(keep::BACKOFF_FIRST_MS + 1000);
    assert!(link.moves().0, "two hours now");
    // A link not cut takes the next secret: generation 2, nothing pending.
    assert!(ok(through(port, "/api/v1/session", &[("Cookie", &c)]).await));
    assert_eq!(link.generation(), Some((2, false)));
    assert!(ok(through(port, "/api/v1/session", &[("Cookie", &c)]).await));
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_next_secret_the_home_never_wrote_is_settled_by_a_move() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(11)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let c = cookie_of(&secret);
    // As when the home stopped before it wrote a move whose answer was lost.
    link.invent_next();
    assert_eq!(link.generation(), Some((1, true)));
    let r = through(port, "/api/v1/session", &[("Cookie", &c)]).await.unwrap();
    assert_eq!(r.status, 200, "the next is refused; the current secret links");
    // The move on a link of 1 is the home's answer: 200, so the invented next goes.
    until("the move", || link.generation() == Some((2, false))).await;
    assert_eq!(link.moves(), (false, 1));
    let r = through(port, "/api/v1/session", &[("Cookie", &c)]).await.unwrap();
    assert_eq!(r.status, 200);
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

/// Bytes sent on one connection to the proxy, and all it answered.
async fn raw(port: u16, parts: &[&[u8]]) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    for (n, p) in parts.iter().enumerate() {
        if n > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let _ = s.write_all(p).await;
    }
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(15), s.read_to_end(&mut got)).await;
    String::from_utf8_lossy(&got).to_string()
}

#[tokio::test(flavor = "current_thread")]
async fn the_proxy_checks_every_request_of_a_connection() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(12)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    let get = |with: bool, close: bool| {
        format!(
            "GET /api/v1/session HTTP/1.1\r\nHost: 127.0.0.1\r\n{}{}\r\n",
            if with {
                format!("X-Homesm-Link: {secret}\r\n")
            } else {
                String::new()
            },
            if close { "Connection: close\r\n" } else { "" }
        )
    };
    let statuses = |text: &str| text.matches("HTTP/1.1 ").count();
    // Two requests in one packet: two answers.
    let both = format!("{}{}", get(true, false), get(true, true));
    let a = raw(port, &[both.as_bytes()]).await;
    assert_eq!(statuses(&a), 2, "{a}");
    assert_eq!(a.matches("\"linked\":true").count(), 2);
    // A second request without the secret on an open connection: the first is answered, then 403.
    let a = raw(port, &[get(true, false).as_bytes(), get(false, false).as_bytes()]).await;
    assert_eq!(statuses(&a), 2, "{a}");
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    assert!(a.contains("HTTP/1.1 403 Forbidden"), "{a}");
    assert_eq!(a.matches("\"linked\":true").count(), 1);
    // In one packet too.
    let a = raw(
        port,
        &[format!("{}{}", get(true, false), get(false, false)).as_bytes()],
    )
    .await;
    assert_eq!(a.matches("\"linked\":true").count(), 1, "{a}");
    assert!(a.ends_with("Forbidden\n"), "{a}");
    // A chunked body followed by a request: the body is passed whole, then the next request
    // (a request line hidden in the body is not one).
    let chunked = format!(
        "POST /api/v1/qr HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Homesm-Link: {secret}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n8\r\n{{\"text\":\r\n11\r\n\"GET / HTTP/1.1\"}}\r\n0\r\n\r\n{}",
        get(true, true)
    );
    let a = raw(port, &[chunked.as_bytes()]).await;
    assert_eq!(statuses(&a), 2, "{a}");
    assert!(
        a.starts_with("HTTP/1.1 200") && a.contains("<svg"),
        "the body reached the home whole: {a}"
    );
    assert_eq!(a.matches("\"linked\":true").count(), 1, "{a}");
    // A body framed two ways at once ends the connection.
    let smuggled = format!(
        "POST /api/v1/health HTTP/1.1\r\nHost: x\r\nX-Homesm-Link: {secret}\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n{}",
        get(false, true)
    );
    let a = raw(port, &[smuggled.as_bytes()]).await;
    assert_eq!(statuses(&a), 0, "{a}");
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn strangers_are_few_quick_and_unanswered() {
    let (home, cookie) = home().await;
    let dir = temp("phone");
    let link = Link::start(&dir.join("link.sealed"), &key(13)).unwrap();
    pair(&home, &cookie, &link).await;
    let (port, secret) = link.proxy(0).unwrap();
    // 32 connections that say nothing are held; the 33rd is closed at once, unanswered.
    let mut held = Vec::new();
    for _ in 0..proxy::STRANGERS {
        held.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut extra = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut got = Vec::new();
    let n = tokio::time::timeout(Duration::from_secs(1), extra.read_to_end(&mut got)).await;
    assert!(matches!(n, Ok(Ok(0)) | Ok(Err(_))), "closed at once");
    // Within 2 s each is closed, without a byte.
    let started = std::time::Instant::now();
    for mut s in held {
        let mut got = Vec::new();
        let r = tokio::time::timeout(Duration::from_secs(4), s.read_to_end(&mut got)).await;
        assert!(r.is_ok() && got.is_empty());
    }
    assert!(started.elapsed() < Duration::from_secs(4));
    // A request without the secret: no answer, nothing to tell a paired phone by.
    let a = raw(port, &[b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"]).await;
    assert_eq!(a, "");
    // And the phone's own requests go on.
    let r = through(port, "/api/v1/session", &[("Cookie", &cookie_of(&secret))])
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    drop(link);
    drop(home);
    let _ = std::fs::remove_dir_all(dir);
}

/// Passes the requests a client writes, as the proxy does, and gives what
/// reached the home and how it ended.
async fn passed(sent: &[u8], secret: &StartSecret) -> (String, proxy::Ended) {
    let (mut client, server) = tokio::io::duplex(1 << 20);
    client.write_all(sent).await.unwrap();
    drop(client);
    let mut reader = proxy::Reader::new(server);
    let first = reader.head().await.unwrap().unwrap();
    let mut out = Vec::new();
    let ended = proxy::pass_requests(&mut reader, first, &mut out, secret)
        .await
        .unwrap();
    (String::from_utf8(out).unwrap(), ended)
}

#[tokio::test(flavor = "current_thread")]
async fn each_request_is_passed_on_without_the_secret_as_framed() {
    let s = StartSecret::random().unwrap();
    let t = s.text().to_owned();
    // The cookie and the header go; the other cookies stay; a Content-Length body passes whole.
    let one = format!(
        "POST /a HTTP/1.1\r\nHost: x\r\nCookie: a=1; homesm_link={t}; b=2\r\nX-Homesm-Link: {t}\r\nContent-Length: 4\r\n\r\nGET "
    );
    let two = format!("GET /b HTTP/1.1\r\nCookie: homesm_link={t}\r\n\r\n");
    let (out, ended) = passed(format!("{one}{two}").as_bytes(), &s).await;
    assert_eq!(
        out,
        "POST /a HTTP/1.1\r\nHost: x\r\nCookie: a=1; b=2\r\nContent-Length: 4\r\n\r\nGET GET /b HTTP/1.1\r\n\r\n"
    );
    assert!(!out.contains(&t));
    assert_eq!(ended, proxy::Ended::Done);
    // A chunked body with a request line inside it, then a request without the secret: refused there.
    let chunked = format!(
        "POST /c HTTP/1.1\r\nX-Homesm-Link: {t}\r\nTransfer-Encoding: chunked\r\n\r\n13;x=1\r\nGET /d HTTP/1.1\r\n\r\n\r\n0\r\nTrailer: 1\r\n\r\nGET /e HTTP/1.1\r\n\r\n"
    );
    let (out, ended) = passed(chunked.as_bytes(), &s).await;
    assert!(out.ends_with("0\r\nTrailer: 1\r\n\r\n"), "{out}");
    assert!(!out.contains("/e"));
    assert_eq!(ended, proxy::Ended::Refused);
    // A WebSocket after the first request is refused; so is a second head without the secret.
    let upgrade = format!(
        "GET /f HTTP/1.1\r\nX-Homesm-Link: {t}\r\n\r\nGET /ws HTTP/1.1\r\nX-Homesm-Link: {t}\r\nUpgrade: websocket\r\n\r\n"
    );
    let (out, ended) = passed(upgrade.as_bytes(), &s).await;
    assert!(!out.contains("/ws"));
    assert_eq!(ended, proxy::Ended::Refused);
    // Framing that cannot be trusted ends it.
    for bad in [
        "Content-Length: 4\r\nTransfer-Encoding: chunked",
        "Content-Length: 4\r\nContent-Length: 5",
        "Transfer-Encoding: gzip",
        "Content-Length: -1",
    ] {
        let (out, ended) = passed(
            format!("POST /g HTTP/1.1\r\nX-Homesm-Link: {t}\r\n{bad}\r\n\r\n").as_bytes(),
            &s,
        )
        .await;
        assert_eq!(ended, proxy::Ended::Broken, "{bad}");
        assert_eq!(out, "", "{bad}");
    }
    // A body cut short is no request.
    let (_, ended) = passed(
        format!("POST /h HTTP/1.1\r\nX-Homesm-Link: {t}\r\nContent-Length: 9\r\n\r\nab").as_bytes(),
        &s,
    )
    .await;
    assert_eq!(ended, proxy::Ended::Broken);
}

#[test]
fn the_files_header_is_authenticated() {
    use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let k = [7u8; 32];
    let plain = serde_json::to_vec(&json!({
        "fingerprint": "a".repeat(43), "id": "ph_abc", "generation": 1,
        "secret": homesm_link::Secret::from_bytes([1; 32]).to_b64(),
        "home": ["192.168.1.5:8443"], "outside": [], "since_ms": 1,
    }))
    .unwrap();
    // Sealed without the header as its associated data, then the header put before it.
    let mut buf = plain.clone();
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &k).unwrap())
        .seal_in_place_append_tag(Nonce::assume_unique_for_key([9; 12]), Aad::empty(), &mut buf)
        .unwrap();
    let mut file = keep::HEADER.to_vec();
    file.extend_from_slice(&[9; 12]);
    file.extend_from_slice(&buf);
    let key = SealingKey::from_slice(&k).unwrap();
    assert_eq!(keep::open(&file, &key), Err(keep::KeepError::Unreadable));
    // The same plaintext sealed as the file is: read.
    assert!(keep::open(&keep::seal_plain(&plain, &key).unwrap(), &key).is_ok());
}

#[test]
fn a_field_the_file_does_not_have_is_refused() {
    let key = SealingKey::from_slice(&[7; 32]).unwrap();
    let mut v = json!({
        "fingerprint": "a".repeat(43), "id": "ph_abc", "generation": 1,
        "secret": homesm_link::Secret::from_bytes([1; 32]).to_b64(),
        "home": ["192.168.1.5:8443"], "outside": [], "since_ms": 1,
    });
    assert!(
        keep::open(
            &keep::seal_plain(&serde_json::to_vec(&v).unwrap(), &key).unwrap(),
            &key
        )
        .is_ok()
    );
    v["admin"] = json!(true);
    let sealed = keep::seal_plain(&serde_json::to_vec(&v).unwrap(), &key).unwrap();
    assert_eq!(keep::open(&sealed, &key), Err(keep::KeepError::Unreadable));
}

#[test]
fn a_file_past_its_size_is_not_read() {
    let key = SealingKey::from_slice(&[7; 32]).unwrap();
    let mut text = serde_json::to_vec(&json!({
        "fingerprint": "a".repeat(43), "id": "ph_abc", "generation": 1,
        "secret": homesm_link::Secret::from_bytes([1; 32]).to_b64(),
        "home": ["192.168.1.5:8443"], "outside": [], "since_ms": 1,
    }))
    .unwrap();
    text.extend(std::iter::repeat_n(
        b' ',
        usize::try_from(keep::MAX_FILE).unwrap(),
    ));
    let sealed = keep::seal_plain(&text, &key).unwrap();
    assert!(keep::open(&sealed, &key).is_ok(), "a whole, sealed file");
    let dir = temp("big");
    let p = dir.join("f");
    std::fs::write(&p, &sealed).unwrap();
    assert_eq!(
        keep::read(&p, &key),
        Err(keep::KeepError::Unreadable),
        "too large to read"
    );
    let _ = std::fs::remove_dir_all(dir);
}
