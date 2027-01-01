//! The tunnel door: the PROXY line it requires, its limits, and what a
//! visitor through it gets at every place where "at home" or "away" makes a
//! difference (docs/contracts/api.md, "The home network only"): never the
//! home's network, failed attempts counted apart, no `Secure` cookie and no
//! crawler refusal; for the MCP server near from the tunnel's own network and
//! refused from a public address.

use std::net::IpAddr;

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::serve::Listener as _;
use serde_json::{Value as Json, json};
use tokio::io::AsyncWriteExt;

use super::*;
use crate::api::tests::{As, PASSWORD, call, home, person, session, taken_and_read};
use crate::mcp::Via;
use crate::model::{Right, Rights};

const VISITOR: &str = "10.8.0.2";

/// Whether the door closed `c` without a byte, within `within`.
async fn closed(c: &mut TcpStream, within: Duration) -> bool {
    let mut b = [0u8; 16];
    match tokio::time::timeout(within, c.read(&mut b)).await {
        Ok(Ok(0)) | Ok(Err(_)) => true,
        Ok(Ok(_)) | Err(_) => false,
    }
}

#[tokio::test]
async fn a_connection_names_its_visitor_or_is_closed() {
    let mut door = Door::new(TcpListener::bind("127.0.0.1:0").await.unwrap()).unwrap();
    let at = door.address();
    assert!(at.ip().is_loopback());
    // A line, then the request, every byte of it.
    let mut c = TcpStream::connect(at).await.unwrap();
    c.write_all(b"PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\nGET / HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let (mut s, Tunnel(from)) = door.accept().await;
    assert_eq!(from, "10.8.0.2:51000".parse().unwrap());
    let mut rest = [0u8; 4];
    s.read_exact(&mut rest).await.unwrap();
    assert_eq!(&rest, b"GET ");
    // An IPv6 line in three parts, its end split between two of them.
    let mut c2 = TcpStream::connect(at).await.unwrap();
    c2.write_all(b"PROX").await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    c2.write_all(b"Y TCP6 fd7a:115c:a1e0::5 fd7a:115c:a1e0::2 4 80\r")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    c2.write_all(b"\nGET").await.unwrap();
    let (mut s2, Tunnel(from2)) = door.accept().await;
    assert_eq!(from2, "[fd7a:115c:a1e0::5]:4".parse().unwrap());
    let mut rest = [0u8; 3];
    s2.read_exact(&mut rest).await.unwrap();
    assert_eq!(&rest, b"GET");
    // Without a valid line the connection is closed and never served.
    let long = [b'A'; 200];
    let bad: [&[u8]; 8] = [
        b"GET / HTTP/1.1\r\nHost: x\r\n\r\n",
        b"PROXY UNKNOWN\r\nGET / HTTP/1.1\r\n\r\n",
        b"PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\nGET / HTTP/1.1\r\n\r\n",
        b"PROXY TCP4 fd7a::5 10.8.0.1 1 80\r\n",
        b"PROXY TCP6 10.8.0.2 10.8.0.1 1 80\r\n",
        b"PROXY TCP4 10.8.0.2 10.8.0.1 51000 80 more\r\n",
        b"PROXY TCP4 10.8.0.2 10.8.0.1 99999 80\r\n",
        &long,
    ];
    for b in bad {
        let mut c = TcpStream::connect(at).await.unwrap();
        c.write_all(b).await.unwrap();
        assert!(
            closed(&mut c, Duration::from_secs(2)).await,
            "{:?}",
            String::from_utf8_lossy(b)
        );
    }
    // A line longer than the protocol's longest, with its end after it.
    let mut c3 = TcpStream::connect(at).await.unwrap();
    c3.write_all(format!("PROXY TCP4 10.8.0.2 10.8.0.1 51000 80{}\r\n", " ".repeat(80)).as_bytes())
        .await
        .unwrap();
    assert!(closed(&mut c3, Duration::from_secs(2)).await);
    // None of them reached the server: the next it takes is the next good one.
    let mut c4 = TcpStream::connect(at).await.unwrap();
    c4.write_all(b"PROXY TCP4 10.8.0.9 10.8.0.1 7 80\r\n")
        .await
        .unwrap();
    let (_s4, Tunnel(from4)) = door.accept().await;
    assert_eq!(from4, "10.8.0.9:7".parse().unwrap());
    drop((c, c2, c4, s, s2));
}

/// A binary PROXY line (version 2) is not one: closed. A valid line that
/// comes a byte at a time is taken; one that keeps trickling is closed when
/// [`LINE_WAIT`] is up for the whole line, not for each of its bytes.
#[tokio::test]
async fn a_line_is_read_whole_within_its_time() {
    let mut door = Door::new(TcpListener::bind("127.0.0.1:0").await.unwrap()).unwrap();
    let at = door.address();
    let mut v2 = TcpStream::connect(at).await.unwrap();
    v2.write_all(b"\r\n\r\n\0\r\nQUIT\n\x21\x11\0\x0c\x0a\x08\0\x02\x0a\x08\0\x01\xc7\x38\0\x50")
        .await
        .unwrap();
    assert!(closed(&mut v2, Duration::from_secs(2)).await);
    let mut slow = TcpStream::connect(at).await.unwrap();
    for b in b"PROXY TCP4 10.8.0.2 10.8.0.1 1 80\r\n" {
        slow.write_all(&[*b]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (_s, Tunnel(from)) = tokio::time::timeout(Duration::from_secs(2), door.accept())
        .await
        .unwrap();
    assert_eq!(from, "10.8.0.2:1".parse().unwrap());
    let mut trickle = TcpStream::connect(at).await.unwrap();
    let started = tokio::time::Instant::now();
    let mut shut = None;
    for b in b"PROXY TCP4 10.8.0.2 10.8.0.1 1 80                                     " {
        if trickle.write_all(&[*b]).await.is_err() || closed(&mut trickle, Duration::from_millis(400)).await {
            shut = Some(started.elapsed());
            break;
        }
    }
    let shut = shut.expect("a trickling line is closed");
    assert!(
        shut >= LINE_WAIT - Duration::from_millis(500) && shut <= LINE_WAIT + Duration::from_secs(1),
        "{shut:?}"
    );
}

/// The home listener's limits: [`WAITING`] connections wait for their line
/// at once and one more is closed at once; one that says nothing is closed
/// after [`LINE_WAIT`].
#[tokio::test]
async fn the_door_has_the_home_listeners_limits() {
    let door = Door::new(TcpListener::bind("127.0.0.1:0").await.unwrap()).unwrap();
    let at = door.address();
    let mut silent = Vec::new();
    for _ in 0..WAITING {
        silent.push(TcpStream::connect(at).await.unwrap());
    }
    // Every one of them is taken before the next comes.
    taken_and_read(at, WAITING).await;
    let started = tokio::time::Instant::now();
    let mut one_more = TcpStream::connect(at).await.unwrap();
    one_more
        .write_all(b"PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n")
        .await
        .unwrap();
    assert!(closed(&mut one_more, Duration::from_secs(2)).await);
    assert!(started.elapsed() < LINE_WAIT, "closed at once");
    // The silent ones are closed when their time is up, not before.
    assert!(!closed(&mut silent[0], Duration::from_millis(100)).await);
    assert!(closed(&mut silent[0], LINE_WAIT + Duration::from_secs(2)).await);
    assert!(started.elapsed() >= LINE_WAIT - Duration::from_millis(400));
    drop(door);
}

/// The mark: no address of the home's network, failed attempts under
/// `tunnel:<net>`, apart from the same address at home and through the
/// relay; the mark wins over an address, should a request carry both.
#[test]
fn a_request_through_the_door_has_no_address_of_the_home_network() {
    use crate::api::{attempts_address, peer_of};
    let visitor: SocketAddr = "192.168.1.20:40000".parse().unwrap();
    let mut through = axum::http::Extensions::new();
    through.insert(ConnectInfo(Tunnel(visitor)));
    assert_eq!(Tunnel::of(&through), Some(visitor));
    assert_eq!(peer_of(&through), None);
    assert_eq!(attempts_address(&through).to_string(), "tunnel:192.168.1.20");
    through.insert(ConnectInfo(visitor));
    assert_eq!(peer_of(&through), None);
    let mut direct = axum::http::Extensions::new();
    direct.insert(ConnectInfo(visitor));
    assert_eq!(Tunnel::of(&direct), None);
    assert_ne!(attempts_address(&direct), attempts_address(&through));
    let mut relayed = axum::http::Extensions::new();
    relayed.insert(crate::access::Relayed {
        remote: visitor,
        post_quantum: true,
    });
    assert_ne!(attempts_address(&relayed), attempts_address(&through));
    let v6: SocketAddr = "[fd7a:115c:a1e0::5]:80".parse().unwrap();
    let mut through6 = axum::http::Extensions::new();
    through6.insert(ConnectInfo(Tunnel(v6)));
    assert_eq!(peer_of(&through6), None);
    assert_eq!(
        attempts_address(&through6).to_string(),
        "tunnel:fd7a:115c:a1e0::/64"
    );
}

/// Through the door, by the table of places where it matters: a person
/// limited to the home network is refused at sign-in and for every session
/// and token, the session says away, a module's set-up is given no address,
/// a change is recorded for the person who made it, and failed sign-ins
/// count under the tunnel's own entry.
#[tokio::test]
async fn a_tunnel_arrival_is_never_at_home() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let leo = person(
        c,
        "leo",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Default::default()
        },
    )
    .await;
    let (sa, sl) = (session(c, &amy), session(c, &leo));
    let sign_in = |user: &'static str, password: &'static str, from: String| async move {
        call(
            c,
            As::Nobody,
            Some(&from),
            "POST",
            "/session/sign-in",
            Some(json!({ "user": user, "password": password })),
            &[],
        )
        .await
    };
    // The same private addresses straight on the home's listener are at home.
    for visitor in ["192.168.1.20", "10.8.0.2", "fd12:3456::5", "127.0.0.1"] {
        let r = sign_in("leo", PASSWORD, visitor.to_owned()).await;
        assert_eq!(r.status, StatusCode::OK, "{visitor}: {}", r.json);
    }
    for visitor in [
        "192.168.1.20",
        "10.8.0.2",
        "fd7a:115c:a1e0::5",
        "127.0.0.1",
        "100.64.0.9",
    ] {
        let from = format!("tunnel:{visitor}");
        // Sign-in, a session and a token of a person limited to the home's network.
        let r = sign_in("leo", PASSWORD, from.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::FORBIDDEN, "home_network_only"),
            "{from}"
        );
        let r = call(c, As::Cookie(&sl), Some(&from), "GET", "/session", None, &[]).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::FORBIDDEN, "home_network_only"),
            "{from}"
        );
        // Anyone else comes in, and is told that this is away.
        let r = sign_in("amy", PASSWORD, from.clone()).await;
        assert_eq!(r.status, StatusCode::OK, "{from}: {}", r.json);
        let r = call(c, As::Cookie(&sa), Some(&from), "GET", "/session", None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{from}: {}", r.json);
        assert_eq!(r.json["home_network"], json!(false), "{from}");
    }
    let r = call(
        c,
        As::Cookie(&sa),
        Some("192.168.1.20"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["home_network"], json!(true));
    // A change made through the door is the person's who made it.
    let r = call(
        c,
        As::Cookie(&sa),
        Some("tunnel:10.8.0.2"),
        "POST",
        "/places",
        Some(json!({ "name": "Attic", "type": "room", "parent": "p_home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("192.168.1.20"),
        "GET",
        "/changes",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        r.json.to_string().contains(&format!("\"by\":\"{amy}\"")),
        "{}",
        r.json
    );
    // Failed sign-ins through the door wait on their own: five made-up
    // names from one visitor hold that visitor, not the same address at home.
    for i in 0..5 {
        let r = call(
            c,
            As::Nobody,
            Some(&format!("tunnel:{VISITOR}")),
            "POST",
            "/session/sign-in",
            Some(json!({ "user": format!("guess{i}"), "password": "wrong" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = sign_in("amy", PASSWORD, format!("tunnel:{VISITOR}")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts")
    );
    let r = sign_in("amy", PASSWORD, VISITOR.to_owned()).await;
    assert_eq!(r.status, StatusCode::OK, "the same address at home: {}", r.json);
    // The other way round: failures at home do not hold the tunnel's visitor.
    let guess = |from: String, i: usize| async move {
        let r = call(
            c,
            As::Nobody,
            Some(&from),
            "POST",
            "/session/sign-in",
            Some(json!({ "user": format!("guess{i}"), "password": "wrong" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{from}");
    };
    for i in 0..5 {
        guess("10.8.0.7".to_owned(), i).await;
    }
    let r = sign_in("amy", PASSWORD, "10.8.0.7".to_owned()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let r = sign_in("amy", PASSWORD, "tunnel:10.8.0.7".to_owned()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Over IPv6 a tunnel's visitors are held by their /64, as at home.
    for i in 0..5 {
        guess("tunnel:2001:db8:1:2::5".to_owned(), i).await;
    }
    let r = sign_in("amy", PASSWORD, "tunnel:2001:db8:1:2::9".to_owned()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let r = sign_in("amy", PASSWORD, "tunnel:2001:db8:1:3::1".to_owned()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = sign_in("amy", PASSWORD, "2001:db8:1:2::9".to_owned()).await;
    assert_eq!(r.status, StatusCode::OK, "the same network at home: {}", r.json);
}

/// The AI connection: through the door a request is near when the address
/// the module named is of the tunnel's own network (private, link-local,
/// 100.64.0.0/10, unique-local IPv6), as on the home's listener. A token
/// made in Settings works, OAuth is not offered even while assistants may
/// connect from away, a person limited to the home network is refused, and
/// none of them is at home.
#[tokio::test]
async fn a_tunnel_arrival_of_the_tunnels_network_is_near_for_the_ai_connection() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let leo = person(
        c,
        "leo",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Default::default()
        },
    )
    .await;
    crate::mcp::oauth::set_away(c, true, Some(&amy)).await.unwrap();
    let mut assistants = Vec::new();
    for p in [&amy, &leo] {
        let r = call(
            c,
            As::Cookie(&session(c, p)),
            Some("192.168.1.20"),
            "POST",
            "/tokens/assistants",
            Some(json!({ "name": "Claude", "level": "see" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        assistants.push(r.json["secret"].as_str().unwrap().to_owned());
    }
    let bearer = |secret: &str| {
        let mut hs = HeaderMap::new();
        hs.insert(header::AUTHORIZATION, format!("Bearer {secret}").parse().unwrap());
        hs
    };
    let sa = session(c, &amy);
    for visitor in [
        "10.8.0.2",
        "100.64.0.3",
        "100.64.0.9",
        "fd7a:115c:a1e0::5",
        "fd00::7",
    ] {
        let ip: IpAddr = visitor.parse().unwrap();
        let mut ext = axum::http::Extensions::new();
        ext.insert(ConnectInfo(Tunnel(SocketAddr::new(ip, 4000))));
        let via = Via::of(&ext);
        assert_eq!(via, Via::Tunnel(ip));
        assert_eq!((via.peer(), via.sender(), via.near()), (None, Some(ip), true));
        // Never at home.
        assert_eq!(crate::api::peer_of(&ext), None, "{visitor}");
        let r = call(
            c,
            As::Cookie(&sa),
            Some(&format!("tunnel:{visitor}")),
            "GET",
            "/session",
            None,
            &[],
        )
        .await;
        assert_eq!(r.json["home_network"], json!(false), "{visitor}: {}", r.json);
        assert!(!crate::mcp::oauth::is_away(via), "{visitor}");
        assert!(
            !crate::mcp::oauth::open(c, via),
            "OAuth is not offered: {visitor}"
        );
        assert!(crate::mcp::refusal(via, &HeaderMap::new()).is_none(), "{visitor}");
        // A token made in Settings is served.
        let r = crate::mcp::handle(c, &bearer(&assistants[0]), bytes::Bytes::from_static(b"{}"), via).await;
        assert!(
            r.status() != StatusCode::FORBIDDEN && r.status() != StatusCode::UNAUTHORIZED,
            "{visitor}: {}",
            r.status()
        );
        // Its person limited to the home network is not.
        let r = crate::mcp::handle(c, &bearer(&assistants[1]), bytes::Bytes::from_static(b"{}"), via).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{visitor}");
        let b = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
        let j: Json = serde_json::from_slice(&b).unwrap();
        assert_eq!(j["error"]["data"]["code"], json!("home_network_only"), "{j}");
        // Without a token it is asked for one made in Settings, not for OAuth.
        let r = crate::mcp::handle(c, &HeaderMap::new(), bytes::Bytes::from_static(b"{}"), via).await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            r.headers().get(header::WWW_AUTHENTICATE),
            Some(&HeaderValue::from_static("Bearer realm=\"HomeSM\""))
        );
    }
    // Through the relay, by contrast, the same token is refused.
    let relay = Via::Relay("10.8.0.2".parse().unwrap());
    assert!(crate::mcp::oauth::is_away(relay));
    assert!(!relay.near());
}

/// A visitor through the door with a public address came from the internet
/// through the far end of the tunnel: from away for the AI connection. OAuth
/// is not offered through a door, so it is refused as a visitor from away is
/// while assistants may not connect from there, with or without a token made
/// in Settings, and the answer says nothing of the token or of OAuth. It is
/// not at home either.
#[tokio::test]
async fn a_tunnel_arrival_with_a_public_address_is_refused_by_the_ai_connection() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    crate::mcp::oauth::set_away(c, true, Some(&amy)).await.unwrap();
    let r = call(
        c,
        As::Cookie(&session(c, &amy)),
        Some("192.168.1.20"),
        "POST",
        "/tokens/assistants",
        Some(json!({ "name": "Claude", "level": "see" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    let serving = start(c, crate::app(c.clone()), &AT).await.unwrap();
    // A public address, and this machine's own, which no visitor through a
    // tunnel is, whatever line the module sends.
    for (visitor, line) in [
        ("203.0.113.9", "PROXY TCP4 203.0.113.9 10.8.0.1 51000 80\r\n"),
        ("127.0.0.1", "PROXY TCP4 127.0.0.1 127.0.0.1 51000 80\r\n"),
        ("::1", "PROXY TCP6 ::1 fd00::1 51000 80\r\n"),
        (
            "::ffff:127.0.0.1",
            "PROXY TCP6 ::ffff:127.0.0.1 fd00::1 51000 80\r\n",
        ),
    ] {
        let ip: IpAddr = visitor.parse::<IpAddr>().unwrap().to_canonical();
        let mut ext = axum::http::Extensions::new();
        ext.insert(ConnectInfo(Tunnel(SocketAddr::new(ip, 4000))));
        let via = Via::of(&ext);
        assert_eq!(via, Via::Tunnel(ip));
        assert_eq!(
            (via.peer(), via.sender(), via.near()),
            (None, Some(ip), false),
            "{visitor}"
        );
        assert_eq!(crate::api::peer_of(&ext), None);
        assert!(crate::mcp::oauth::is_away(via), "{visitor}");
        assert!(!crate::mcp::oauth::offered(via), "{visitor}");
        assert!(
            !crate::mcp::oauth::open(c, via),
            "OAuth is not offered through a door: {visitor}"
        );
        // Through the door as the core serves it.
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let mcp = |auth: String| {
            format!(
                "POST {} HTTP/1.1\r\nHost: 10.8.0.1\r\n{auth}Content-Type: application/json\r\n\
                 Accept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                crate::mcp::PATH,
                body.len()
            )
        };
        let with = ask(
            serving.at,
            line,
            &mcp(format!("Authorization: Bearer {secret}\r\n")),
        )
        .await
        .unwrap();
        let without = ask(serving.at, line, &mcp(String::new())).await.unwrap();
        for r in [&with, &without] {
            assert!(r.starts_with("HTTP/1.1 403"), "{visitor}: {r}");
            let lower = r.to_ascii_lowercase();
            assert!(!lower.contains("www-authenticate"), "{r}");
            assert!(
                !lower.contains("oauth") && !lower.contains("token") && !lower.contains("tools"),
                "{r}"
            );
            assert!(
                r.contains("the MCP server answers only this machine and the home network"),
                "{r}"
            );
        }
        // The answer to a valid token is the answer to none.
        let tail = |r: &str| r.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
        assert_eq!(tail(&with), tail(&without), "{visitor}");
    }
    // OAuth's addresses answer that there is none, as for the tunnel's own network.
    for visitor in ["203.0.113.9", "10.8.0.2"] {
        let r = ask(
            serving.at,
            &format!("PROXY TCP4 {visitor} 10.8.0.1 51000 80\r\n"),
            "GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: 10.8.0.1\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        assert!(r.starts_with("HTTP/1.1 404"), "{visitor}: {r}");
    }
    // Not at home.
    let r = call(
        c,
        As::Cookie(&session(c, &amy)),
        Some("tunnel:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["home_network"], json!(false), "{}", r.json);
    serving.stop().await;
}

/// One request over a connection through the door: what came back until
/// the connection closed or said nothing more for a second; none when
/// nothing came.
async fn ask(at: SocketAddr, line: &str, request: &str) -> Option<String> {
    let mut c = TcpStream::connect(at).await.unwrap();
    c.write_all(format!("{line}{request}").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let mut b = [0u8; 4096];
    while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(1), c.read(&mut b)).await {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[..n]);
    }
    (!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned())
}

/// The door as the core opens it: served by the core's own service, told
/// to tunnel modules, closed to a connection without a line; a session
/// started through it gets a cookie without `Secure` (the page is plain
/// HTTP inside an encrypted tunnel), a crawler is not refused there, and
/// the event connection refuses a person limited to the home network.
#[tokio::test]
async fn the_door_serves_the_core() {
    let h = home().await;
    let c = &h.core;
    person(c, "amy", Rights::administrator()).await;
    let leo = person(
        c,
        "leo",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Default::default()
        },
    )
    .await;
    let serving = start(c, crate::app(c.clone()), &AT).await.unwrap();
    let at = serving.at;
    assert_eq!(c.tunnel_door.get(), Some(&at));
    assert!(at.ip().is_loopback());
    let line = "PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n";
    let robots = "GET /robots.txt HTTP/1.1\r\nHost: 10.8.0.1\r\nConnection: close\r\n\r\n";
    assert_eq!(ask(at, "", robots).await, None, "no line, no answer");
    let r = ask(at, line, robots).await.unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert!(r.contains("Disallow: /"), "{r}");
    // A sign-in with a crawler's name: served, its cookie not `Secure`.
    let body = json!({ "user": "amy", "password": PASSWORD }).to_string();
    let r = ask(
        at,
        line,
        &format!(
            "POST /api/v1/session/sign-in HTTP/1.1\r\nHost: 10.8.0.1\r\nUser-Agent: Mozilla/5.0 (compatible; Googlebot/2.1)\r\n\
             X-Requested-With: test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await
    .unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    let cookie = r
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(cookie.contains("httponly"), "{cookie}");
    assert!(!cookie.split(';').any(|p| p.trim() == "secure"), "{cookie}");
    // The person limited to the home network: refused, the event connection too.
    let sl = session(c, &leo);
    let r = ask(
        at,
        line,
        &format!(
            "GET /api/v1/session HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={sl}\r\nX-Requested-With: test\r\nConnection: close\r\n\r\n",
            crate::api::COOKIE
        ),
    )
    .await
    .unwrap();
    assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    assert!(r.contains("home_network_only"), "{r}");
    let r = ask(
        at,
        line,
        &format!(
            "GET /ws/v1/events HTTP/1.1\r\nHost: 10.8.0.1\r\nCookie: {}={sl}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            crate::api::COOKIE
        ),
    )
    .await
    .unwrap();
    assert!(!r.starts_with("HTTP/1.1 101"), "{r}");
    assert!(r.contains("home_network_only"), "{r}");
    c.stop.notify_waiters();
}

/// A door that cannot be opened on `127.0.0.1` is opened on the next
/// address; one that cannot be opened at all does not stop the core: it
/// runs without it, and the tunnel modules are told of no door (host.rs
/// then refuses to start them).
#[tokio::test]
async fn a_door_that_cannot_be_opened_does_not_stop_the_core() {
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let busy = taken.local_addr().unwrap();
    let free: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let door = Door::open(&[busy, free]).await.unwrap();
    assert_ne!(door.address(), busy);
    assert!(door.address().ip().is_loopback());
    assert!(Door::open(&[busy]).await.is_err());
    assert!(Door::open(&[]).await.is_err());
    let h = home().await;
    assert!(
        start(&h.core, crate::app(h.core.clone()), &[busy])
            .await
            .is_none()
    );
    assert_eq!(h.core.tunnel_door.get(), None);
    drop(taken);
}

/// At the core's stop the door takes no new connection and ends an open
/// one when its request is answered, before the core goes on to stop its
/// modules and save its state: a request on its way is answered first, and
/// a visitor's connection that stays open (keep-alive) is not served after.
#[tokio::test]
async fn the_door_ends_its_connections_when_it_stops() {
    let h = home().await;
    let serving = start(&h.core, crate::app(h.core.clone()), &AT).await.unwrap();
    let at = serving.at;
    let robots = b"GET /robots.txt HTTP/1.1\r\nHost: 10.8.0.1\r\n\r\n";
    let mut c = TcpStream::connect(at).await.unwrap();
    c.write_all(b"PROXY TCP4 10.8.0.2 10.8.0.1 51000 80\r\n")
        .await
        .unwrap();
    c.write_all(robots).await.unwrap();
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    while !String::from_utf8_lossy(&got).contains("Disallow: /") {
        let n = tokio::time::timeout(Duration::from_secs(2), c.read(&mut b))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "closed before the answer");
        got.extend_from_slice(&b[..n]);
    }
    assert!(got.starts_with(b"HTTP/1.1 200"));
    // A sign-in on its way while the door stops: half of its body is there.
    person(&h.core, "amy", Rights::administrator()).await;
    let body = json!({ "user": "amy", "password": PASSWORD }).to_string();
    let (first, rest) = body.split_at(body.len() / 2);
    let mut s = TcpStream::connect(at).await.unwrap();
    s.write_all(
        format!(
            "PROXY TCP4 10.8.0.3 10.8.0.1 51000 80\r\nPOST /api/v1/session/sign-in HTTP/1.1\r\nHost: 10.8.0.1\r\n\
             X-Requested-With: test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{first}",
            body.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    // Until the door has taken both connections and the core has read all they sent.
    taken_and_read(at, 2).await;
    let stopping = tokio::spawn(serving.stop());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !stopping.is_finished(),
        "the door waits for the request on its way"
    );
    s.write_all(rest.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await {
        if n == 0 {
            break;
        }
        answer.extend_from_slice(&b[..n]);
    }
    assert!(
        answer.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    tokio::time::timeout(Duration::from_secs(5), stopping)
        .await
        .expect("the door's connections are done")
        .unwrap();
    // The connection kept open is not served any more, and nobody new is let in.
    let _ = c.write_all(robots).await;
    assert!(closed(&mut c, Duration::from_secs(2)).await);
    assert!(TcpStream::connect(at).await.is_err());
}
