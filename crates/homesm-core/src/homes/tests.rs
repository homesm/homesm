//! Links, codes, rights and refusals, through the API as the program serves
//! it: the Multihome switch and who sees what without it; codes (an
//! administrator's, shown once, one use, a lifetime, wrong ones counted per
//! address and for all together); a link's token (kept as a hash, its
//! rights narrowed, its allow-list, refused for a person limited to the
//! home's network); the links granted and cutting one, which closes its
//! event connection at once.

use std::net::SocketAddr;

use axum::routing::get;
use futures_util::StreamExt;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::api::tests::{As, PASSWORD, call, home, person, session, token};

#[test]
fn a_link_reads_and_controls_and_changes_nothing_else() {
    let may = |m: Method, p: &str| link_may(&m, p);
    assert!(may(Method::GET, "/devices"));
    assert!(may(Method::GET, "/api/v1/session"));
    assert!(may(Method::GET, "/system/summary"));
    assert!(may(Method::POST, "/devices/d_1/command"));
    assert!(may(Method::POST, "/places/p_1/command"));
    assert!(may(Method::POST, "/automation/routines/r1/run"));
    assert!(may(Method::POST, "/automation/scenes/s1/run"));
    assert!(may(Method::PATCH, "/lists/d_l/items/i_1"));
    assert!(may(Method::POST, "/lists/d_l/undo"));
    assert!(!may(Method::PATCH, "/lists/d_l"));
    assert!(may(Method::DELETE, "/homes/granted/t_abcdefgh"));
    assert!(may(Method::PUT, "/people/u_amy/screen"));
    for (m, p) in [
        (Method::GET, "/tokens"),
        (Method::GET, "/changes"),
        (Method::GET, "/homes"),
        (Method::GET, "/homes/granted"),
        (Method::GET, "/system/backups"),
        (Method::GET, "/system/backups/b1"),
        (Method::GET, "/people/u_amy/second-step"),
        (Method::POST, "/tokens"),
        (Method::POST, "/tokens/assistants"),
        (Method::POST, "/homes/codes"),
        (Method::POST, "/homes"),
        (Method::POST, "/session/sign-out"),
        (Method::POST, "/automation/rules/r1/run"),
        (Method::POST, "/automation/rules"),
        (Method::PUT, "/automation/rules/r1"),
        (Method::PATCH, "/devices/d_1"),
        (Method::PATCH, "/system"),
        (Method::PATCH, "/people/u_x"),
        (Method::PUT, "/people/u_x/multihome"),
        (Method::DELETE, "/devices/d_1"),
        (Method::DELETE, "/tokens/t_1"),
        (Method::POST, "/system/backups"),
        (Method::POST, "/changes/c_1/undo"),
        (Method::POST, "/modules/sim/pairing"),
    ] {
        assert!(!may(m.clone(), p), "{m} {p}");
    }
}

#[test]
fn a_links_rights_are_narrowed() {
    let mut r = Rights::administrator();
    r.places.insert("p_hall".into(), Right::Configure);
    r.devices.insert("d_1".into(), Right::See);
    let n = narrowed(&r);
    assert_eq!(n.home, Right::Control);
    assert_eq!(n.places["p_hall"], Right::Control);
    assert_eq!(n.devices["d_1"], Right::See);
    assert!(n.protected_kinds && !n.is_admin());
    let mut guest = Rights::default();
    guest.places.insert("p_hall".into(), Right::See);
    assert_eq!(narrowed(&guest), guest, "a link never has more than its person");
}

#[tokio::test(flavor = "current_thread")]
async fn without_multihome_nothing_of_it_shows() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(c, As::Cookie(&s), None, "GET", "/session", None, &[]).await;
    assert!(r.json.get("multihome").is_none(), "{}", r.json);
    let r = call(c, As::Cookie(&s), None, "GET", "/homes", None, &[]).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "multihome_off"));
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}/multihome"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json, json!({ "on": false, "licensed": true }));
    // A tool's token cannot turn it on, nor anyone for somebody else.
    let tool = token(c, &amy, "tool", Rights::administrator());
    let r = call(
        c,
        As::Bearer(&tool),
        None,
        "PUT",
        &format!("/people/{amy}/multihome"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let bob = person(
        c,
        "bob",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{bob}/multihome"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "each person for themselves");
    // Amy turns it on: her Homes page has this home; Bob still sees nothing.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{amy}/multihome"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.json["on"], true);
    let r = call(c, As::Cookie(&s), None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["multihome"], true);
    let r = call(c, As::Cookie(&s), None, "GET", "/homes", None, &[]).await;
    assert_eq!(r.json["homes"].as_array().map(Vec::len), Some(1), "{}", r.json);
    assert_eq!(r.json["homes"][0]["id"], "here");
    let bs = session(c, &bob);
    let r = call(c, As::Cookie(&bs), None, "GET", "/session", None, &[]).await;
    assert!(r.json.get("multihome").is_none());
    let r = call(c, As::Cookie(&bs), None, "GET", "/homes", None, &[]).await;
    assert_eq!(r.code(), "multihome_off");
    // Turned off again, it is gone for Amy too; nothing was linked, so nothing ran.
    call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{amy}/multihome"),
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    let r = call(c, As::Cookie(&s), None, "GET", "/homes", None, &[]).await;
    assert_eq!(r.code(), "multihome_off");
    assert!(
        !lock(&c.host.mods)[MODULE].enabled,
        "the module of other homes stays off without links"
    );
}

/// Adding a home sends a request to an address the asker gives, so it is
/// refused from away and to a person whose rights hold only at some hours,
/// before anything is sent; at home, the same request goes out.
#[tokio::test]
async fn a_home_is_added_at_home_and_not_by_a_guest() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let guest = person(
        c,
        "guest",
        Rights {
            home: Right::Control,
            valid: Some(crate::hours::Validity {
                from: Some("2020-01-01".into()),
                until: Some("2099-01-01".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await;
    c.homes.lock().on.extend([amy.clone(), guest.clone()]);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = l.local_addr().unwrap().to_string();
    let add = |s: String, from: Option<&'static str>| {
        let (c, body) = (c.clone(), json!({ "address": address, "code": "7kq2-m9xd-4hvb" }));
        async move { call(&c, As::Cookie(&s), from, "POST", "/homes", Some(body), &[]).await }
    };
    for from in ["relay:203.0.113.7", "tunnel:10.8.0.2", "tunnel:192.168.1.30"] {
        let r = add(session(c, &amy), Some(from)).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{from}"
        );
        assert!(r.text.contains("added at home"), "{from}: {}", r.text);
    }
    let r = add(session(c, &guest), Some("192.168.1.30")).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"));
    assert!(r.text.contains("hours"), "{}", r.text);
    let none = tokio::time::timeout(std::time::Duration::from_millis(50), l.accept()).await;
    assert!(none.is_err(), "nothing was sent to the address");
    // At home the address is asked; what listens there closes at once.
    let ask = add(session(c, &amy), Some("192.168.1.30"));
    let (r, asked) = tokio::join!(ask, async { l.accept().await.map(drop).is_ok() });
    assert!(asked);
    assert_eq!(r.code(), "home_unreachable", "{}", r.json);
}

/// What a linked home answers is passed on with a policy that lets it run
/// nothing: a page of its own, opened at this home's address, is no page of
/// this home's.
#[tokio::test]
async fn a_linked_homes_answer_runs_nothing_as_a_page_of_this_home() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let page = |kind: &'static str| {
        get(move || async move { ([("content-type", kind)], "<svg><script>alert(1)</script></svg>") })
    };
    let other = Router::new()
        .route("/api/v1/session", page("text/html"))
        .route("/api/v1/people", page("image/svg+xml"))
        .route("/api/v1/devices", get(|| async { axum::Json(json!([])) }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, other).await;
    });
    {
        let mut hs = c.homes.lock();
        hs.on.insert(amy.clone());
        hs.links.insert(
            "l_flat".into(),
            Link {
                id: "l_flat".into(),
                person: amy.clone(),
                address: format!("http://{there}"),
                name: "Flat".into(),
                home: "h_flat".into(),
                remote: "t_flat".into(),
                added: 0,
                last_reached: None,
                reached_written: None,
                token: "made-up".into(),
                state: LinkState::Online,
                detail: None,
                summary: None,
            },
        );
    }
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(c.clone());
    for (path, kind) in [
        ("session", "text/html"),
        ("people", "image/svg+xml"),
        ("devices", "application/json"),
    ] {
        let req = axum::http::Request::builder()
            .uri(format!("/api/v1/homes/l_flat/api/{path}"))
            .header("cookie", format!("{}={}", crate::api::COOKIE, session(c, &amy)))
            .body(axum::body::Body::empty())
            .unwrap();
        let r = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        assert_eq!(r.headers()["content-type"], kind);
        assert_eq!(
            r.headers()["content-security-policy"],
            "default-src 'none'; sandbox",
            "{path}"
        );
    }
}

/// Redeems a code as another core does, from `from`.
async fn redeem(c: &Arc<Core>, code: &str, from: &str) -> crate::api::tests::Answer {
    let body = json!({ "code": code, "home": { "id": "h_otherhome1", "name": "Amy's flat" } });
    call(c, As::Nobody, Some(from), "POST", "/homes/join", Some(body), &[]).await
}

#[tokio::test(flavor = "current_thread")]
async fn codes_are_an_administrators_shown_once_and_good_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(
        c,
        "bob",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let s = session(c, &amy);
    let bs = session(c, &bob);
    let r = call(
        c,
        As::Cookie(&bs),
        None,
        "POST",
        "/homes/codes",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "an administrator's");
    let tool = token(c, &amy, "tool", Rights::administrator());
    let r = call(
        c,
        As::Bearer(&tool),
        None,
        "POST",
        "/homes/codes",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "from a signed-in browser");
    // A code for Bob.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/homes/codes",
        Some(json!({ "person": bob })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let code = r.json["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 14, "{code}");
    assert!(
        !format!(
            "{:?}",
            c.homes.lock().codes.iter().map(|x| &x.hash).collect::<Vec<_>>()
        )
        .contains(&code)
    );
    // This very home is refused.
    let own = c.homes.lock().home_id.clone();
    let r = call(
        c,
        As::Nobody,
        Some("192.168.1.9"),
        "POST",
        "/homes/join",
        Some(json!({ "code": code, "home": { "id": own, "name": "x" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Redeemed: a link as Bob, its token kept as a hash.
    let r = redeem(c, &code.to_uppercase().replace('-', " "), "192.168.1.9").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["person"], "bob");
    let secret = r.json["token"].as_str().unwrap().to_owned();
    let t = lock(&c.tokens)
        .values()
        .find(|t| t.kind == KIND)
        .cloned()
        .unwrap();
    assert_eq!((t.person.as_str(), t.name.as_str()), (bob.as_str(), "Amy's flat"));
    assert_eq!(t.hash, access::hash_secret(&secret));
    assert!(!lock(&c.tokens).contains_key(&secret));
    let stored: String =
        c.db.call(|d| {
            d.home
                .query_row("SELECT hash FROM token WHERE kind = 'home_link'", [], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(stored, t.hash, "the secret is never stored");
    // Good once.
    let r = redeem(c, &code, "192.168.1.9").await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/code"))
    );
    // And only within its lifetime.
    let r = call(c, As::Cookie(&s), None, "POST", "/homes/codes", None, &[]).await;
    let late = r.json["code"].as_str().unwrap().to_owned();
    assert_eq!(
        r.json["person"],
        amy.as_str(),
        "the administrator's own without a person"
    );
    for x in c.homes.lock().codes.iter_mut() {
        x.expires = now_ms() - 1;
    }
    let r = redeem(c, &late, "192.168.1.10").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "too old");
    // Nobody limited to the home's network gets one.
    let carol = person(
        c,
        "carol",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Default::default()
        },
    )
    .await;
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/homes/codes",
        Some(json!({ "person": carol })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_codes_are_limited_per_address_and_for_all() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/homes/codes",
        Some(json!({})),
        &[],
    )
    .await;
    let code = r.json["code"].as_str().unwrap().to_owned();
    for i in 0..5 {
        let r = redeem(c, "zzzz-zzzz-zzz0", "203.0.113.5").await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "try {i}");
    }
    let r = redeem(c, &code, "203.0.113.5").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
        "even the right code waits"
    );
    // Guesses from many addresses count together too.
    let r = redeem(c, &code, "203.0.113.6").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    lock(&c.attempts).succeeded(&join_keys(access::Origin::direct("203.0.113.6".parse().unwrap())));
    let r = redeem(c, &code, "203.0.113.6").await;
    assert_eq!(
        r.status,
        StatusCode::CREATED,
        "after the wait, from another address: {}",
        r.json
    );
}

/// A link to this home as another core holds it, for `person`: its secret.
async fn linked(c: &Arc<Core>, person: &str) -> String {
    let admin = lock(&c.model)
        .people
        .values()
        .find(|p| p.rights.is_admin())
        .map(|p| p.id.clone())
        .unwrap();
    let s = session(c, &admin);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/homes/codes",
        Some(json!({ "person": person })),
        &[],
    )
    .await;
    let code = r.json["code"].as_str().unwrap().to_owned();
    let r = redeem(c, &code, "192.168.1.9").await;
    r.json["token"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn a_link_sees_and_controls_as_its_person_and_nothing_more() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let link = linked(c, &amy).await;
    let at = Some("192.168.1.9");
    let r = call(c, As::Bearer(&link), at, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["rights"]["home"], "control", "{}", r.json);
    assert_eq!(r.json["link"], "Amy's flat");
    assert!(r.json.get("multihome").is_none());
    let r = call(c, As::Bearer(&link), at, "GET", "/system/summary", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["name"], "Our home");
    let r = call(c, As::Bearer(&link), at, "GET", "/devices", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    for (m, p, b) in [
        ("PATCH", "/system", Some(json!({ "name": "Mine" }))),
        ("GET", "/tokens", None),
        (
            "POST",
            "/tokens",
            Some(json!({ "name": "x", "rights": { "home": "see" } })),
        ),
        ("POST", "/homes/codes", Some(json!({}))),
        ("GET", "/homes/granted", None),
        (
            "POST",
            "/places",
            Some(json!({ "name": "Attic", "type": "room" })),
        ),
        ("GET", "/system/backups", None),
    ] {
        let r = call(c, As::Bearer(&link), at, m, p, b, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}: {}", r.json);
    }
    // Its person's rights there follow as they change: none, and it sees nothing.
    lock(&c.model).people.get_mut(&amy).unwrap().rights = Rights::default();
    let r = call(c, As::Bearer(&link), at, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["rights"]["home"], "none");
    // A person limited to the home's network: refused, whatever the address.
    lock(&c.model).people.get_mut(&amy).unwrap().rights = Rights {
        home: Right::Control,
        home_network_only: true,
        ..Default::default()
    };
    let r = call(c, As::Bearer(&link), at, "GET", "/devices", None, &[]).await;
    assert_eq!(r.code(), "home_network_only");
}

/// An event connection to a core served on a port of its own, with a bearer token.
async fn events_as(c: &Arc<Core>, bearer: &str) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/ws/v1/events", get(crate::ws::events))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await.unwrap().0
}

#[tokio::test(flavor = "current_thread")]
async fn cutting_a_link_ends_it_at_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(
        c,
        "bob",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let for_amy = linked(c, &amy).await;
    let for_bob = linked(c, &bob).await;
    let s = session(c, &amy);
    let bs = session(c, &bob);
    // An administrator sees every link; Bob his own.
    let r = call(c, As::Cookie(&s), None, "GET", "/homes/granted", None, &[]).await;
    assert_eq!(r.json.as_array().map(Vec::len), Some(2), "{}", r.json);
    let r = call(c, As::Cookie(&bs), None, "GET", "/homes/granted", None, &[]).await;
    let list = r.json.as_array().unwrap().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0]["person"].as_str(), list[0]["person_name"].as_str()),
        (Some(bob.as_str()), Some("bob"))
    );
    let bobs = list[0]["id"].as_str().unwrap().to_owned();
    let anas = lock(&c.tokens)
        .values()
        .find(|t| t.kind == KIND && t.person == amy)
        .map(|t| t.id.clone())
        .unwrap();
    // A link may withdraw itself, and no other.
    let r = call(
        c,
        As::Bearer(&for_bob),
        Some("192.168.1.9"),
        "DELETE",
        &format!("/homes/granted/{anas}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = call(
        c,
        As::Cookie(&bs),
        None,
        "DELETE",
        &format!("/homes/granted/{anas}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "Bob cuts only his own");
    // Amy's link has an event connection open; the administrator cuts it.
    let mut ws = events_as(c, &for_amy).await;
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "DELETE",
        &format!("/homes/granted/{anas}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let closed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut refused = false;
        while let Some(Ok(m)) = ws.next().await {
            match m {
                WsMessage::Text(t) => refused |= t.as_str().contains("\"refused\""),
                WsMessage::Close(_) => return refused,
                _ => {}
            }
        }
        refused
    })
    .await;
    assert_eq!(closed, Ok(true), "told and closed at once");
    let r = call(
        c,
        As::Bearer(&for_amy),
        Some("192.168.1.9"),
        "GET",
        "/devices",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "its next request is refused");
    // Bob's link withdraws itself.
    let r = call(
        c,
        As::Bearer(&for_bob),
        Some("192.168.1.9"),
        "DELETE",
        &format!("/homes/granted/{bobs}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!lock(&c.tokens).values().any(|t| t.kind == KIND));
    let _ = PASSWORD;
}

#[tokio::test(flavor = "current_thread")]
async fn the_summary_counts_what_the_person_may_see() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(c, As::Cookie(&s), None, "GET", "/system/summary", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json["devices"], 0,
        "the machine itself is not counted: {}",
        r.json
    );
    assert_eq!(r.json["attention"], json!([]));
    c.homes.active();
    let r = call(c, As::Cookie(&s), None, "GET", "/system/summary", None, &[]).await;
    assert!(r.json["last_active"].is_string(), "{}", r.json);
}

#[tokio::test]
async fn a_linked_homes_event_connection_ends_at_the_stop() {
    use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let cookie = session(c, &amy);
    // The other home: an event connection that stays open until it is closed.
    let (told, mut ended) = tokio::sync::mpsc::channel::<bool>(1);
    let other = Router::new().route(
        "/ws/v1/events",
        get(move |ws: WebSocketUpgrade| {
            let told = told.clone();
            async move {
                ws.on_upgrade(move |mut s| async move {
                    let mut closed = false;
                    while let Some(Ok(m)) = s.recv().await {
                        if matches!(m, AxMessage::Close(_)) {
                            closed = true;
                            break;
                        }
                    }
                    let _ = told.send(closed).await;
                })
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, other).await;
    });
    {
        let mut hs = c.homes.lock();
        hs.on.insert(amy.clone());
        hs.links.insert(
            "l_flat".into(),
            Link {
                id: "l_flat".into(),
                person: amy.clone(),
                address: format!("http://{there}"),
                name: "Flat".into(),
                home: "h_flat".into(),
                remote: "t_flat".into(),
                added: 0,
                last_reached: None,
                reached_written: None,
                token: "made-up".into(),
                state: LinkState::Online,
                detail: None,
                summary: None,
            },
        );
    }
    // This home's own listener, served as the core serves it.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let l = crate::proxy::Listener::new(l).unwrap();
    let c2 = c.clone();
    let served = tokio::spawn(async move { crate::serve_home(&c2, l, crate::app(c2.clone())).await });
    let mut req = format!("ws://{at}/api/v1/homes/l_flat/events")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "cookie",
        format!("{}={cookie}", crate::api::COOKIE).parse().unwrap(),
    );
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    let mut ws = tokio_tungstenite::client_async(req, stream).await.unwrap().0;
    let asked = tokio::time::Instant::now();
    c.quit.notify_one();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(Ok(m)) = ws.next().await {
            if let WsMessage::Close(f) = m {
                return f;
            }
        }
        None
    })
    .await
    .expect("closed at the stop");
    let frame = frame.expect("a close frame");
    assert_eq!(frame.code, CloseCode::Away, "going away: {frame:?}");
    assert_eq!(frame.reason.as_str(), "HomeSM stops");
    assert!(
        asked.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        asked.elapsed()
    );
    // The other home's connection is closed too.
    let closed = tokio::time::timeout(std::time::Duration::from_secs(3), ended.recv()).await;
    assert_eq!(closed, Ok(Some(true)), "the other home is told");
    tokio::time::timeout(
        crate::cutoff::STOP_WAIT + std::time::Duration::from_secs(3),
        served,
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
}

/// A linked home's event connection reads the browser's frames with the
/// event connection's own read buffer (`ws::READ_BUFFER`, 4 KiB, not
/// tungstenite's 128 KiB): a frame many times its size is read whole in
/// several reads, passed on whole, and the other home's answer comes back.
#[tokio::test]
async fn a_linked_homes_event_connection_passes_a_frame_many_times_its_read_buffer_whole() {
    use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
    use futures_util::SinkExt;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let cookie = session(c, &amy);
    // The other home: answers each text frame with its length.
    let other = Router::new().route(
        "/ws/v1/events",
        get(|ws: WebSocketUpgrade| async move {
            ws.max_message_size(super::proxy::FRAME)
                .on_upgrade(|mut s| async move {
                    while let Some(Ok(m)) = s.recv().await {
                        if let AxMessage::Text(t) = m {
                            let back = json!({ "type": "pong", "bytes": t.as_str().len() });
                            if s.send(AxMessage::Text(back.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                    }
                })
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, other).await;
    });
    {
        let mut hs = c.homes.lock();
        hs.on.insert(amy.clone());
        hs.links.insert(
            "l_flat".into(),
            Link {
                id: "l_flat".into(),
                person: amy.clone(),
                address: format!("http://{there}"),
                name: "Flat".into(),
                home: "h_flat".into(),
                remote: "t_flat".into(),
                added: 0,
                last_reached: None,
                reached_written: None,
                token: "made-up".into(),
                state: LinkState::Online,
                detail: None,
                summary: None,
            },
        );
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let l = crate::proxy::Listener::new(l).unwrap();
    let c2 = c.clone();
    tokio::spawn(async move { crate::serve_home(&c2, l, crate::app(c2.clone())).await });
    let mut req = format!("ws://{at}/api/v1/homes/l_flat/events")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "cookie",
        format!("{}={cookie}", crate::api::COOKIE).parse().unwrap(),
    );
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    let mut ws = tokio_tungstenite::client_async(req, stream).await.unwrap().0;
    for bytes in [16 * crate::ws::READ_BUFFER, crate::ws::READ_BUFFER + 1, 100] {
        let text = "x".repeat(bytes);
        ws.send(WsMessage::Text(text.into())).await.unwrap();
        let back = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(Ok(WsMessage::Text(t))) = ws.next().await {
                    return serde_json::from_str::<serde_json::Value>(t.as_str()).unwrap();
                }
            }
        })
        .await
        .expect("an answer through the link");
        assert_eq!(back, json!({ "type": "pong", "bytes": bytes }), "{bytes} B");
    }
}

/// A browser that reads nothing on a linked home's event connection while
/// the other home's frames come (a phone gone from the Wi-Fi while its
/// page held a busy topic): a frame this core cannot write to it within the
/// event connection's write time (`ws::PONG_WAIT`) ends the passed-on connection, and the
/// other home's connection with it, so that it holds neither, nor one of
/// the link's event connections. Without that bound the write would wait as
/// long as TCP holds the connection.
#[tokio::test]
async fn a_linked_homes_event_connection_whose_browser_reads_nothing_is_ended_within_the_write_time() {
    use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
    const ROOM: u32 = 4096;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let cookie = session(c, &amy);
    // The other home: pushes frames of 16 KiB, many times what the
    // browser's connection holds, then waits for its connection to end.
    let (told, mut ended) = tokio::sync::mpsc::channel::<()>(1);
    let other = Router::new().route(
        "/ws/v1/events",
        get(move |ws: WebSocketUpgrade| {
            let told = told.clone();
            async move {
                ws.on_upgrade(move |mut s| async move {
                    let pad = "x".repeat(16 * 1024);
                    for _ in 0..8 {
                        let f = AxMessage::Text(json!({ "type": "changed", "pad": pad }).to_string().into());
                        if s.send(f).await.is_err() {
                            break;
                        }
                    }
                    while let Some(Ok(m)) = s.recv().await {
                        if matches!(m, AxMessage::Close(_)) {
                            break;
                        }
                    }
                    let _ = told.send(()).await;
                })
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, other).await;
    });
    {
        let mut hs = c.homes.lock();
        hs.on.insert(amy.clone());
        hs.links.insert(
            "l_flat".into(),
            Link {
                id: "l_flat".into(),
                person: amy.clone(),
                address: format!("http://{there}"),
                name: "Flat".into(),
                home: "h_flat".into(),
                remote: "t_flat".into(),
                added: 0,
                last_reached: None,
                reached_written: None,
                token: "made-up".into(),
                state: LinkState::Online,
                detail: None,
                summary: None,
            },
        );
    }
    // This home's own listener, whose connections hold little of what
    // they send.
    let server = tokio::net::TcpSocket::new_v4().unwrap();
    server.set_send_buffer_size(ROOM).unwrap();
    server.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let l = server.listen(16).unwrap();
    let at = l.local_addr().unwrap();
    let l = crate::proxy::Listener::new(l).unwrap();
    let c2 = c.clone();
    tokio::spawn(async move { crate::serve_home(&c2, l, crate::app(c2.clone())).await });
    let mut req = format!("ws://{at}/api/v1/homes/l_flat/events")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "cookie",
        format!("{}={cookie}", crate::api::COOKIE).parse().unwrap(),
    );
    let client = tokio::net::TcpSocket::new_v4().unwrap();
    client.set_recv_buffer_size(ROOM).unwrap();
    let stream = client.connect(at).await.unwrap();
    // From now on the browser reads nothing.
    let ws = tokio_tungstenite::client_async(req, stream).await.unwrap().0;
    let started = tokio::time::Instant::now();
    let gone = tokio::time::timeout(crate::ws::TEST_PING * 10, ended.recv()).await;
    assert_eq!(gone, Ok(Some(())), "the other home's connection is ended");
    assert!(
        started.elapsed() < crate::ws::TEST_PING * 5,
        "{:?}",
        started.elapsed()
    );
    drop(ws);
}
