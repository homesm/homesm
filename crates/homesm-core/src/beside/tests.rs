//! What runs beside HomeSM: off, nothing changes; on, a visitor a web server
//! on this machine passes on is who it says, and nobody else can say so.

use std::sync::Arc;

use axum::Router;
use axum::http::Extensions;
use axum::response::Response;
use axum::routing::any;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::api::tests::{Home, home, home_opened, person, session};
use crate::model::Rights;

/// Serves `core` at the home's listener with `app`: where it is.
async fn open<S>(core: &Arc<Core>, app: S) -> SocketAddr
where
    S: tower::Service<Request, Response = Response, Error = std::convert::Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let l = crate::proxy::Listener::new(l).unwrap();
    let c = core.clone();
    tokio::spawn(async move { crate::serve_home(&c, l, app).await });
    at
}

/// The answer to one request of these lines, sent after `line`.
async fn ask(at: SocketAddr, line: &str, head: &str, body: &str) -> String {
    let mut s = TcpStream::connect(at).await.unwrap();
    let sent = format!(
        "{line}{head}\r\nHost: home.example\r\nX-Requested-With: test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(sent.as_bytes()).await.unwrap();
    let mut got = String::new();
    s.read_to_string(&mut got).await.unwrap();
    got
}

fn body_of(answer: &str) -> Json {
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    serde_json::from_str(body).unwrap_or(Json::Null)
}

/// A route that says whom a request is taken for, by each way the core asks:
/// the connection's address, the count of failed sign-ins, the AI connection.
fn echo() -> Router {
    Router::new().fallback(any(async |ext: Extensions| {
        format!(
            "{:?} {:?} {:?}",
            crate::api::peer_of(&ext),
            crate::api::attempts_address(&ext),
            crate::mcp::Via::of(&ext).peer()
        )
    }))
}

/// What [`echo`] says of a visitor at `ip`.
fn taken_for(ip: &str) -> String {
    let ip: IpAddr = ip.parse().unwrap();
    format!(
        "{:?} {:?} {:?}",
        Some(ip),
        crate::access::Origin::direct(ip),
        Some(ip)
    )
}

fn turned_on(h: &Home, on: bool) {
    lock(&h.core.model).meta.behind_web_server = on;
}

const FROM_HERE: &str = "127.0.0.1";

#[tokio::test]
async fn off_no_header_names_a_visitor() {
    let h = home().await;
    let at = open(&h.core, echo()).await;
    for header in [
        "",
        "\r\nX-Forwarded-For: 203.0.113.9",
        "\r\nX-Forwarded-For: nonsense",
    ] {
        let got = ask(at, "", &format!("GET / HTTP/1.1{header}"), "").await;
        assert!(got.ends_with(&taken_for(FROM_HERE)), "{header:?}: {got}");
    }
}

#[tokio::test]
async fn on_the_last_address_is_the_visitor() {
    let h = home().await;
    turned_on(&h, true);
    let at = open(&h.core, echo()).await;
    for (header, who) in [
        // A program on this machine, which names nobody, is this machine still.
        ("", FROM_HERE),
        ("\r\nX-Forwarded-For: 203.0.113.9", "203.0.113.9"),
        ("\r\nx-forwarded-for: 192.168.1.20", "192.168.1.20"),
        // What comes before the last one is the visitor's own to write.
        ("\r\nX-Forwarded-For: 192.168.1.20, 203.0.113.9", "203.0.113.9"),
        (
            "\r\nX-Forwarded-For: 192.168.1.20\r\nX-Forwarded-For: 203.0.113.9",
            "203.0.113.9",
        ),
        ("\r\nX-Forwarded-For: 203.0.113.9:51234", "203.0.113.9"),
        ("\r\nX-Forwarded-For: 2001:db8::7", "2001:db8::7"),
        ("\r\nX-Forwarded-For: [2001:db8::7]:443", "2001:db8::7"),
        ("\r\nX-Forwarded-For: [2001:db8::7]", "2001:db8::7"),
        ("\r\nX-Forwarded-For: ::ffff:192.168.1.20", "192.168.1.20"),
        // Unreadable: nobody at home.
        ("\r\nX-Forwarded-For: unknown", "0.0.0.0"),
        ("\r\nX-Forwarded-For: 192.168.1.20, ", "0.0.0.0"),
        // No other header is read.
        (
            "\r\nX-Real-IP: 203.0.113.9\r\nForwarded: for=203.0.113.9",
            FROM_HERE,
        ),
    ] {
        let got = ask(at, "", &format!("GET / HTTP/1.1{header}"), "").await;
        assert!(got.ends_with(&taken_for(who)), "{header:?}: {got}");
    }
    assert!(!crate::access::is_home_network(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
}

/// From another machine the header is never read: the connection's address
/// stands, here as a PROXY line names it.
#[tokio::test]
async fn nobody_else_can_name_an_address() {
    let h = home().await;
    turned_on(&h, true);
    let at = open(&h.core, echo()).await;
    for from in ["192.168.1.66", "203.0.113.9", "100.64.0.5"] {
        let line = format!("PROXY TCP4 {from} 127.0.0.1 51000 80\r\n");
        let got = ask(at, &line, "GET / HTTP/1.1\r\nX-Forwarded-For: 192.168.1.20", "").await;
        assert!(got.ends_with(&taken_for(from)), "{from}: {got}");
    }
}

/// Two visitors on one connection that the web server keeps open are told apart.
#[tokio::test]
async fn each_request_has_its_own_visitor() {
    let h = home().await;
    turned_on(&h, true);
    let at = open(&h.core, echo()).await;
    let mut s = TcpStream::connect(at).await.unwrap();
    let mut got = String::new();
    for (who, end) in [
        ("192.168.1.20", "keep-alive"),
        ("203.0.113.9", "keep-alive"),
        ("192.168.1.21", "close"),
    ] {
        let sent =
            format!("GET / HTTP/1.1\r\nHost: a\r\nConnection: {end}\r\nX-Forwarded-For: {who}\r\n\r\n");
        s.write_all(sent.as_bytes()).await.unwrap();
    }
    s.read_to_string(&mut got).await.unwrap();
    let places: Vec<usize> = ["192.168.1.20", "203.0.113.9", "192.168.1.21"]
        .iter()
        .map(|who| {
            got.find(&taken_for(who))
                .unwrap_or_else(|| panic!("{who}: {got}"))
        })
        .collect();
    assert!(places.is_sorted(), "{got}");
}

/// The whole way: turned on in the settings, a person limited to the home's
/// network is refused from away and let in at home; off again, as before.
#[tokio::test]
async fn the_home_network_rule_goes_by_the_visitor() {
    let h = home().await;
    let admin = person(&h.core, "ada", Rights::administrator()).await;
    let kid = person(
        &h.core,
        "kim",
        Rights {
            home_network_only: true,
            ..Rights::default()
        },
    )
    .await;
    let cookie = |who: &str| format!("Cookie: {}={}", crate::api::COOKIE, session(&h.core, who));
    let (admin, kid) = (cookie(&admin), cookie(&kid));
    let at = open(&h.core, crate::app(h.core.clone())).await;
    let seen = async |who: &str, from: &str| {
        let got = ask(
            at,
            "",
            &format!("GET /api/v1/session HTTP/1.1\r\n{who}\r\nX-Forwarded-For: {from}"),
            "",
        )
        .await;
        (got[9..12].to_owned(), body_of(&got)["home_network"].clone())
    };
    let set = async |who: &str, body: Json| {
        let got = ask(
            at,
            "",
            &format!("PATCH /api/v1/system HTTP/1.1\r\n{who}\r\nContent-Type: application/json"),
            &body.to_string(),
        )
        .await;
        (got[9..12].to_owned(), body_of(&got))
    };
    assert_eq!(
        seen(&kid, "203.0.113.9").await,
        ("200".into(), json!(true)),
        "off, as before"
    );
    let (code, v) = set(&admin, json!({ "behind_web_server": true })).await;
    assert_eq!(
        (code.as_str(), &v["behind_web_server"]),
        ("200", &json!(true)),
        "{v}"
    );
    assert!(v.get("given_at_start").is_none(), "{v}");
    assert_eq!(seen(&kid, "203.0.113.9").await.0, "403");
    assert_eq!(seen(&kid, "192.168.1.20").await, ("200".into(), json!(true)));
    assert_eq!(seen(&admin, "203.0.113.9").await, ("200".into(), json!(false)));
    let (code, v) = set(&admin, json!({ "behind_web_server": false })).await;
    assert_eq!(
        (code.as_str(), &v["behind_web_server"]),
        ("200", &json!(false)),
        "{v}"
    );
    assert_eq!(seen(&kid, "203.0.113.9").await, ("200".into(), json!(true)));
}

/// The settings are the administrators' alone, kept, and taken away.
#[tokio::test]
async fn the_machines_page_is_its_administrators() {
    let h = home().await;
    let admin = person(&h.core, "ada", Rights::administrator()).await;
    let other = person(&h.core, "bo", Rights::default()).await;
    let cookie = |who: &str| format!("Cookie: {}={}", crate::api::COOKIE, session(&h.core, who));
    let (admin, other) = (cookie(&admin), cookie(&other));
    let at = open(&h.core, crate::app(h.core.clone())).await;
    let system =
        async |who: &str| body_of(&ask(at, "", &format!("GET /api/v1/system HTTP/1.1\r\n{who}"), "").await);
    let set = async |who: &str, body: Json| {
        let head = format!("PATCH /api/v1/system HTTP/1.1\r\n{who}\r\nContent-Type: application/json");
        let got = ask(at, "", &head, &body.to_string()).await;
        (got[9..12].to_owned(), body_of(&got))
    };
    let page = json!({ "name": "My NAS", "address": "5000" });
    assert!(system(&admin).await.get("own_page").is_none());
    let (code, v) = set(
        &admin,
        json!({ "own_page": { "name": " My  NAS ", "address": " 5000 " } }),
    )
    .await;
    assert_eq!((code.as_str(), &v["own_page"]), ("200", &page), "{v}");
    assert_eq!(system(&admin).await["own_page"], page);
    // Kept in the home's database, as the next start reads it.
    let kept: String = h
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT value FROM meta WHERE key = 'own_page'", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(OwnPage::kept(&kept).map(|p| json!(p)), Some(page));
    for stranger in [other.as_str(), "X-Nobody: 1"] {
        let v = system(stranger).await;
        for field in ["own_page", "behind_web_server", "given_at_start"] {
            assert!(v.get(field).is_none(), "{stranger}: {v}");
        }
    }
    assert_eq!(set(&other, json!({ "own_page": null })).await.0, "403");
    for bad in [
        json!("5000"),
        json!({ "name": "x" }),
        json!({ "name": "x", "address": "javascript:alert(1)" }),
    ] {
        assert_eq!(set(&admin, json!({ "own_page": bad })).await.0, "422", "{bad}");
    }
    let (code, v) = set(&admin, json!({ "own_page": null })).await;
    assert!(code == "200" && v.get("own_page").is_none(), "{v}");
}

/// Given at the start, both hold, and the settings cannot change them.
#[tokio::test]
async fn what_the_start_gives_stands() {
    let page = OwnPage::given("SMHUB OS=8088").unwrap();
    let h = home_opened(|cfg| {
        cfg.beside = Options {
            behind_web_server: true,
            own_page: Some(page.clone()),
        }
    })
    .await;
    let admin = person(&h.core, "ada", Rights::administrator()).await;
    let cookie = format!("Cookie: {}={}", crate::api::COOKIE, session(&h.core, &admin));
    let at = open(&h.core, crate::app(h.core.clone())).await;
    let v = body_of(&ask(at, "", &format!("GET /api/v1/system HTTP/1.1\r\n{cookie}"), "").await);
    assert_eq!(v["behind_web_server"], json!(true));
    assert_eq!(v["own_page"], json!({ "name": "SMHUB OS", "address": "8088" }));
    assert_eq!(v["given_at_start"], json!(["behind_web_server", "own_page"]));
    for body in [json!({ "behind_web_server": false }), json!({ "own_page": null })] {
        let head = format!("PATCH /api/v1/system HTTP/1.1\r\n{cookie}\r\nContent-Type: application/json");
        let got = ask(at, "", &head, &body.to_string()).await;
        assert!(got.starts_with("HTTP/1.1 409"), "{body}: {got}");
    }
    let head = format!("GET /api/v1/session HTTP/1.1\r\n{cookie}\r\nX-Forwarded-For: 203.0.113.9");
    let v = body_of(&ask(at, "", &head, "").await);
    assert_eq!(v["home_network"], json!(false));
    // Away, but not through the relay or a tunnel: this machine's ports are there.
    assert!(v.get("from_away").is_none(), "{v}");
}

#[test]
fn a_page_is_a_name_and_a_port_or_an_address() {
    for good in [
        "SMHUB OS=8088",
        "My NAS=http://nas.local:5000",
        "My NAS=https://nas.example.com/desktop/?a=b#c",
        "My NAS=http://192.168.1.5",
        "My NAS=http://[fd00::5]:5000/",
        "Сховище=65535",
    ] {
        let page = OwnPage::given(good).unwrap_or_else(|e| panic!("{good}: {e}"));
        assert_eq!(OwnPage::kept(&json!(page).to_string()), Some(page), "{good}");
    }
    for bad in [
        "8088",
        "=8088",
        " =8088",
        "x=",
        "x=0",
        "x=080",
        "x=65536",
        "x=+80",
        "x=nas.local",
        "x=javascript:alert(1)",
        "x=//nas.local",
        "x=ftp://nas.local",
        "x=http://",
        "x=http:///a",
        "x=http://:5000",
        "x=http://me:secret@nas.local",
        "x=http://nas.local/a b",
        "x=http://nas.local/\"",
        "a name that is longer than thirty=80",
    ] {
        assert!(OwnPage::given(bad).is_err(), "{bad}");
    }
    let long = format!("x=http://nas.local/{}", "a".repeat(MAX_ADDRESS));
    assert!(OwnPage::given(&long).is_err());
}
