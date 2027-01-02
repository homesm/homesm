//! The app's link in a core, at home: pairing a phone with its code and the
//! person's confirmation, its links fetching the API as the phone, the
//! secret moving forward with an answer lost, and every refusal the link
//! makes: a wrong secret, a removed phone, a generation the home no longer
//! holds, a code used twice, a code after its five minutes, too many failed
//! attempts in a minute, a handshake not finished in time, pairing asked
//! for from outside. The same link through the stand-in relay is tested
//! with Remote Link (remote_link/tests.rs, `the_apps_link_through_the_relay`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::http::{Request as HttpRequest, StatusCode};
use homesm_base::tz::TimeZone;
use homesm_link::client::{self, Phone, Session};
use homesm_link::code::Code;
use homesm_link::inside::{Hello, Preface};
use http_body_util::BodyExt;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::api::COOKIE;
use crate::api::tests::{person, session, token};
use crate::core::Config;
use crate::model::Rights;

pub(crate) struct Home {
    pub(crate) core: Arc<Core>,
    dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A core that is set up, with the link's listener on a port the system
/// picks, and its link started.
pub(crate) async fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-app-link-{}", homesm_base::ids::random(8)));
    let core = Core::open(Config {
        data_dir: dir.clone(),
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
    {
        let mut m = lock(&core.model);
        m.meta.name = "Our home".into();
        m.meta.setup_done = true;
        m.meta.time_zone = "Europe/London".into();
        m.meta.tz = TimeZone::named("Europe/London").unwrap();
    }
    core.db
        .call(|dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'p_home', 'home', NULL, 0)",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).places.insert(
        "p_home".into(),
        crate::model::Place {
            id: "p_home".into(),
            name: "p_home".into(),
            kind: "home".into(),
            parent: None,
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
    start(&core, crate::app(core.clone())).await;
    Home { core, dir }
}

/// An answer of the core's service.
struct Answer {
    status: StatusCode,
    json: Json,
}

/// A request on the home's own listener from `from`, as a browser at
/// `host` sends it.
async fn direct(
    core: &Arc<Core>,
    method: &str,
    path: &str,
    from: &str,
    cookie: &str,
    extra: Option<Relayed>,
) -> Answer {
    let mut request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("host", "192.168.1.5:8080")
        .header("x-requested-with", "test")
        .header("cookie", format!("{COOKIE}={cookie}"))
        .extension(ConnectInfo(SocketAddr::new(from.parse().unwrap(), 50_000)));
    if let Some(relayed) = extra {
        request = request.extension(relayed);
    }
    let request = request.body(axum::body::Body::empty()).unwrap();
    let response = tower::ServiceExt::oneshot(crate::app(core.clone()), request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        json: serde_json::from_slice(&bytes).unwrap_or(Json::Null),
    }
}

/// A step that would wait for ever fails instead.
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .expect("a step did not finish in 10 s")
}

/// Waits until `ready`, 5 s at most.
async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} did not happen");
}

/// A connection to the link's listener at home.
async fn at_home(core: &Core) -> TcpStream {
    TcpStream::connect(core.app_link.at_home().expect("the listener at home is open"))
        .await
        .unwrap()
}

fn hello() -> Hello {
    Hello {
        name: "Amy's phone".into(),
        model: "Pixel 9".into(),
    }
}

/// Starts a pairing as `cookie`'s person at home: the code.
async fn code(core: &Arc<Core>, cookie: &str) -> Code {
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["state"], "waiting");
    let text = r.json["code"].as_str().unwrap();
    assert!(text.len() <= 500);
    Code::parse(text).unwrap()
}

fn pairing_state(core: &Core, person: &str) -> Json {
    state_json(core, person)["pairing"]["state"].clone()
}

/// Pairs a phone for `person` at home: the code, the phone connects, the
/// person confirms.
async fn pair(core: &Arc<Core>, person: &str, cookie: &str) -> Phone {
    let code = code(core, cookie).await;
    let io = at_home(core).await;
    let (shown, digits) = tokio::sync::oneshot::channel::<String>();
    let phone = tokio::spawn(async move {
        client::pair(io, "127.0.0.1", &code, &hello(), |d| {
            let _ = shown.send(d.to_owned());
        })
        .await
    });
    until("the phone to connect", || {
        pairing_state(core, person) == "connected"
    })
    .await;
    let s = state_json(core, person);
    assert_eq!(s["pairing"]["name"], "Amy's phone");
    assert_eq!(s["pairing"]["model"], "Pixel 9");
    // The phone and the page show the same six digits.
    let digits = within(digits).await.unwrap();
    assert_eq!(digits.len(), 6);
    assert_eq!(s["pairing"]["compare"], json!(digits));
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing/confirm",
        "192.168.1.20",
        cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["name"], "Amy's phone");
    within(phone).await.unwrap().unwrap()
}

/// A link at home, with HTTP through it.
async fn link(core: &Core, phone: &Phone) -> Result<Session, homesm_link::Error> {
    let opened = within(client::link(at_home(core).await, "127.0.0.1", phone)).await?;
    Session::start(opened).await
}

#[tokio::test]
async fn a_phone_pairs_at_home_and_fetches_as_its_person() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    assert!(
        core.app_link.config().is_none(),
        "no link key before the first pairing"
    );
    assert!(
        core.app_link.at_home().is_none(),
        "no listener before the first pairing"
    );

    let phone = pair(core, &amy, &cookie).await;
    assert_eq!(phone.generation, 1);
    assert!(phone.id.starts_with("ph_"));
    // The home holds the same secret, derived on both ends, never sent.
    assert_eq!(lock(&core.app_link.inner).phones[&phone.id].secret, phone.secret);
    // The code's addresses: where the browser reached the home, on the link's port.
    let port = core.app_link.at_home().unwrap().port();
    assert_eq!(phone.addresses, vec![format!("192.168.1.5:{port}")]);
    // The pairing is over; the phone is listed, and is a token of the kind `phone`.
    let s = state_json(core, &amy);
    assert_eq!(s["pairing"], Json::Null);
    assert_eq!(s["phones"][0]["id"], json!(phone.id));
    assert!(
        lock(&core.tokens)
            .values()
            .any(|t| t.id == phone.id && t.kind == KIND && t.person == amy)
    );

    // Through the link the request is the phone's: no cookie, its person's rights.
    let mut s = link(core, &phone).await.unwrap();
    let r = s.request("GET", "/api/v1/session", None).await.unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v = r.json().unwrap();
    assert_eq!(v["person"]["id"], json!(amy));
    assert_eq!(v["linked"], json!(true));
    assert_eq!(v["home_network"], json!(true), "a link at home is at home");
    assert_eq!(v["post_quantum"], Json::Null);
    let r = s.request("GET", "/api/v1/phones", None).await.unwrap();
    assert_eq!(r.json().unwrap()["phones"][0]["id"], json!(phone.id));
    // Several requests on one link.
    for _ in 0..3 {
        assert_eq!(
            s.request("GET", "/api/v1/health", None).await.unwrap().status,
            200
        );
    }
    // The browser's session knows nothing of a link.
    let r = direct(core, "GET", "/api/v1/session", "192.168.1.20", &cookie, None).await;
    assert_eq!(r.json["linked"], Json::Null);
    // A phone pairs no phone: pairing is a browser's.
    let r = s.request("POST", "/api/v1/phones/pairing", None).await.unwrap();
    assert_eq!(r.status, 403);
    // The last time it was seen is kept.
    assert!(state_json(core, &amy)["phones"][0]["last_seen"].is_string());

    // Kept: a core started again holds the key and the phone.
    let kept = core.db.call(|dbs| read_kept(dbs)).await.unwrap();
    assert!(kept.0.is_some());
    assert_eq!(kept.1.len(), 1);
    assert_eq!(kept.1[0].secret, phone.secret);
}

/// The secret moves forward on a link; an answer lost on the way costs
/// nothing; the one before is wiped once a link with the new one is done;
/// a generation the home no longer holds is refused.
#[tokio::test]
async fn the_secret_moves_forward_and_a_lost_answer_costs_nothing() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let mut phone = pair(core, &amy, &cookie).await;
    let first = phone.clone();

    // The answer is lost: the phone keeps generation 1 and the next secret;
    // the home has written 2 and holds 1 beside it.
    let mut s = link(core, &phone).await.unwrap();
    s.advance(&mut phone, true).await.unwrap();
    assert_eq!(phone.generation, 1);
    assert!(phone.next.is_some());
    {
        let inner = lock(&core.app_link.inner);
        let p = &inner.phones[&phone.id];
        assert_eq!(p.generation, 2);
        assert_eq!(p.previous.as_ref(), Some(&first.secret));
    }
    // Generation 1 still links, until a link with 2 is done.
    let mut s = link(core, &first).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    // A move asked on that older link is refused.
    let mut older = first.clone();
    assert!(s.advance(&mut older, false).await.is_err());
    assert!(older.next.is_none());
    // The next link tries the next secret first, and the home holds it.
    let mut s = link_any(core, &mut phone).await;
    assert_eq!(phone.generation, 2);
    assert_ne!(phone.secret, first.secret);
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    // Generation 1 is wiped once a link with 2 is done.
    assert!(lock(&core.app_link.inner).phones[&phone.id].previous.is_none());
    assert!(matches!(
        link(core, &first).await,
        Err(homesm_link::Error::Refused(_))
    ));
    // A generation the home never held is refused too.
    let ahead = Phone {
        generation: 9,
        ..phone.clone()
    };
    assert!(matches!(
        link(core, &ahead).await,
        Err(homesm_link::Error::Refused(_))
    ));
    // Moving forward is the link's alone.
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/advance",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

/// A wrong secret fails the inside layer; five failures in a minute close
/// the phone's links unanswered, even with the right secret, until the
/// minute has passed.
#[tokio::test]
async fn a_wrong_secret_is_refused_and_five_failures_close_the_phone() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    let wrong = Phone {
        secret: Secret::random().unwrap(),
        ..phone.clone()
    };
    for _ in 0..ATTEMPTS {
        assert!(link(core, &wrong).await.is_err());
    }
    until("the failures to be counted", || {
        lock(&core.app_link.inner).failures[&format!("phone:{}", phone.id)].0 == ATTEMPTS
    })
    .await;
    // The right secret is closed now too, before the inside layer.
    assert!(matches!(
        link(core, &phone).await,
        Err(homesm_link::Error::Refused(_))
    ));
    // A minute later it is let in.
    lock(&core.app_link.inner)
        .failures
        .values_mut()
        .for_each(|(_, since)| *since -= ATTEMPTS_WINDOW_MS);
    let mut s = link(core, &phone).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
}

/// Removing a phone ends its open link at once and refuses the next; the
/// same from the person's list of devices.
#[tokio::test]
async fn a_removed_phone_is_refused_and_its_link_ends() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    let mut open = link(core, &phone).await.unwrap();
    assert_eq!(
        open.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    let r = direct(
        core,
        "DELETE",
        &format!("/api/v1/phones/{}", phone.id),
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // The open link ends: its next request gets no answer.
    assert!(
        within(open.request("GET", "/api/v1/session", None))
            .await
            .is_err()
    );
    // A new link is refused before the inside layer.
    assert!(matches!(
        link(core, &phone).await,
        Err(homesm_link::Error::Refused(_))
    ));
    assert_eq!(state_json(core, &amy)["phones"], json!([]));
    assert!(core.db.call(|dbs| read_kept(dbs)).await.unwrap().1.is_empty());

    // From the list of devices: the token's removal removes the phone.
    let phone = pair(core, &amy, &cookie).await;
    let mut open = link(core, &phone).await.unwrap();
    assert_eq!(
        open.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    let r = direct(
        core,
        "DELETE",
        &format!("/api/v1/tokens/{}", phone.id),
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(
        within(open.request("GET", "/api/v1/session", None))
            .await
            .is_err()
    );
    assert!(link(core, &phone).await.is_err());
    assert!(lock(&core.app_link.inner).phones.is_empty());
}

/// A code is good once and for five minutes; the person may refuse the
/// phone that connected.
#[tokio::test]
async fn a_code_is_good_once_for_five_minutes_and_may_be_refused() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);

    // A second device that tries a code already used ends the pairing for
    // everyone: the first phone is told `taken`, the page says so.
    let used = code(core, &cookie).await;
    let again = used.clone();
    let io = at_home(core).await;
    let first = tokio::spawn(async move { client::pair(io, "127.0.0.1", &used, &hello(), |_| {}).await });
    until("the phone to connect", || {
        pairing_state(core, &amy) == "connected"
    })
    .await;
    let second = within(client::pair(
        at_home(core).await,
        "127.0.0.1",
        &again,
        &hello(),
        |_| {},
    ))
    .await;
    assert!(
        matches!(second, Err(homesm_link::Error::Refused(_))),
        "{second:?}"
    );
    assert_eq!(
        within(first).await.unwrap().unwrap_err(),
        homesm_link::Error::Refused("taken".into())
    );
    until("the page to say so", || pairing_state(core, &amy) == "taken").await;
    assert!(
        lock(&core.app_link.inner).pairings[&amy].secret.is_none(),
        "its secret is wiped"
    );
    // Confirming it is not possible; closing it is.
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing/confirm",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = direct(
        core,
        "DELETE",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(state_json(core, &amy), json!({ "phones": [], "pairing": null }));
    let late = within(client::pair(
        at_home(core).await,
        "127.0.0.1",
        &again,
        &hello(),
        |_| {},
    ))
    .await;
    assert!(late.is_err());

    // Refused by the person: the phone is told so, and nothing is paired.
    let one = code(core, &cookie).await;
    let io = at_home(core).await;
    let first = tokio::spawn(async move { client::pair(io, "127.0.0.1", &one, &hello(), |_| {}).await });
    until("the phone to connect", || {
        pairing_state(core, &amy) == "connected"
    })
    .await;
    let r = direct(
        core,
        "DELETE",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        within(first).await.unwrap().unwrap_err(),
        homesm_link::Error::Refused("refused".into())
    );
    assert_eq!(state_json(core, &amy), json!({ "phones": [], "pairing": null }));

    // Past its five minutes while a phone waits for the person (here a
    // code of 1.5 s): the phone is told `expired`, and nothing is paired.
    core.app_link.set_pairing_ms(1500);
    let one = code(core, &cookie).await;
    let io = at_home(core).await;
    let first = tokio::spawn(async move { client::pair(io, "127.0.0.1", &one, &hello(), |_| {}).await });
    until("the phone to connect", || {
        pairing_state(core, &amy) == "connected"
    })
    .await;
    assert_eq!(
        within(first).await.unwrap().unwrap_err(),
        homesm_link::Error::Refused("expired".into())
    );
    assert_eq!(state_json(core, &amy), json!({ "phones": [], "pairing": null }));
    core.app_link.set_pairing_ms(PAIRING_MS);

    // After its five minutes.
    let old = code(core, &cookie).await;
    for p in lock(&core.app_link.inner).pairings.values_mut() {
        p.expires = now_ms() - 1;
    }
    let late = within(client::pair(
        at_home(core).await,
        "127.0.0.1",
        &old,
        &hello(),
        |_| {},
    ))
    .await;
    assert!(matches!(late, Err(homesm_link::Error::Refused(_))), "{late:?}");

    // A wrong code's secret fails the inside layer and is counted.
    let mut wrong = code(core, &cookie).await;
    wrong.secret = Secret::random().unwrap();
    assert!(
        within(client::pair(
            at_home(core).await,
            "127.0.0.1",
            &wrong,
            &hello(),
            |_| {}
        ))
        .await
        .is_err()
    );
    until("the failure to be counted", || {
        lock(&core.app_link.inner)
            .failures
            .contains_key(&format!("pair:{}@127.0.0.1", wrong.phone))
    })
    .await;
    // Confirming before a phone connected is a conflict.
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing/confirm",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

/// Pairing is asked for at home only, by a person signed in at a browser.
#[tokio::test]
async fn pairing_is_asked_for_at_home_only() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let relayed = Relayed {
        remote: "203.0.113.9:40000".parse().unwrap(),
        post_quantum: true,
    };
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        &cookie,
        Some(relayed),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json["error"]["code"], "home_network_only");
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing",
        "203.0.113.9",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.json["error"]["code"], "home_network_only");
    // A tool's token pairs nothing.
    let tool = token(core, &amy, "tool", Rights::administrator());
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/api/v1/phones/pairing")
        .header("host", "192.168.1.5:8080")
        .header("authorization", format!("Bearer {tool}"))
        .extension(ConnectInfo(SocketAddr::new(
            "192.168.1.20".parse().unwrap(),
            50_000,
        )))
        .body(axum::body::Body::empty())
        .unwrap();
    let response = tower::ServiceExt::oneshot(crate::app(core.clone()), request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // Nothing was made.
    assert!(core.app_link.config().is_none());
}

/// A handshake not finished in time is closed: one that says nothing after
/// its TLS, and one that says nothing at all.
#[tokio::test]
async fn a_handshake_not_finished_in_time_is_closed() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    core.app_link.set_wait(Duration::from_millis(300));
    // Nothing at all.
    let mut silent = at_home(core).await;
    let mut buf = [0u8; 16];
    let n = within(silent.read(&mut buf)).await.unwrap_or(0);
    assert_eq!(n, 0, "closed without an answer");
    // TLS, then nothing.
    let (mut tls, _) = within(client::outside(
        at_home(core).await,
        &phone.fingerprint,
        "127.0.0.1",
    ))
    .await
    .unwrap();
    let n = within(tls.read(&mut buf)).await.unwrap_or(0);
    assert_eq!(n, 0, "closed without an answer");
    // The first line, then nothing.
    let (mut tls, _) = within(client::outside(
        at_home(core).await,
        &phone.fingerprint,
        "127.0.0.1",
    ))
    .await
    .unwrap();
    tls.write_all(format!("{{\"link\":1,\"phone\":\"{}\",\"gen\":1}}\n", phone.id).as_bytes())
        .await
        .unwrap();
    tls.flush().await.unwrap();
    let n = within(tls.read(&mut buf)).await.unwrap_or(0);
    assert_eq!(n, 0, "closed without an answer");
    // A whole handshake within the time is served.
    core.app_link.set_wait(HANDSHAKE_WAIT);
    let mut s = link(core, &phone).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
}

/// The link key and the phones never leave in a backup; a restore without
/// them starts with no phones, and their tokens are removed.
#[tokio::test]
async fn a_backup_holds_no_link_key_and_no_phone() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let _phone = pair(core, &amy, &cookie).await;
    let dir = home.dir.join("copy");
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("secrets.db");
    let from = home.dir.join("secrets.db");
    let to = copy.clone();
    core.db
        .call(move |dbs| {
            let _ = &from;
            dbs.secrets
                .execute_batch(&format!("VACUUM INTO '{}'", to.display()))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    strip_backup(&copy).unwrap();
    let conn = rusqlite::Connection::open(&copy).unwrap();
    for table in ["link_key", "phone"] {
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
}

// ------------------------------------------------------------ the review's round

/// A connection to the listener at home from another loopback address.
async fn at_home_from(core: &Core, ip: [u8; 4]) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(SocketAddr::from((ip, 0))).unwrap();
    socket
        .connect(core.app_link.at_home().expect("the listener at home is open"))
        .await
        .unwrap()
}

/// A stranger failing on a phone's id from their own address does not
/// close the phone for its owner; the ceiling of one id over all sources
/// still holds.
#[tokio::test]
async fn failures_are_counted_by_source_with_a_ceiling_per_id() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    let wrong = Phone {
        secret: Secret::random().unwrap(),
        ..phone.clone()
    };
    for _ in 0..ATTEMPTS + 2 {
        let io = at_home_from(core, [127, 0, 0, 2]).await;
        assert!(within(client::link(io, "127.0.0.1", &wrong)).await.is_err());
    }
    // The owner, from their own address, is let in.
    let mut s = link(core, &phone).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    // From many sources together, 60 failures close the id for everyone.
    let mut n = 0;
    'sources: for last in 3..=20u8 {
        for _ in 0..ATTEMPTS {
            let io = at_home_from(core, [127, 0, 0, last]).await;
            let _ = within(client::link(io, "127.0.0.1", &wrong)).await;
            n += 1;
            if n >= ATTEMPTS_OF_ONE {
                break 'sources;
            }
        }
    }
    until("the ceiling to be reached", || {
        lock(&core.app_link.inner).failures[&format!("phone:{}", phone.id)].0 >= ATTEMPTS_OF_ONE
    })
    .await;
    assert!(matches!(
        link(core, &phone).await,
        Err(homesm_link::Error::Refused(_))
    ));
}

/// Sixteen silent connections from one address do not keep the owner's
/// phone out; a first line that does not come in 2 s closes the
/// connection; a phone has at most 8 links open.
#[tokio::test]
async fn silent_connections_hold_a_share_and_a_phone_eight_links() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    let mut silent = Vec::new();
    for _ in 0..16 {
        silent.push(at_home_from(core, [127, 0, 0, 2]).await);
    }
    let mut s = link(core, &phone).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    drop(silent);
    // TLS, then no first line: closed after 2 s, long before the 10 s.
    let (mut tls, _) = within(client::outside(
        at_home(core).await,
        &phone.fingerprint,
        "127.0.0.1",
    ))
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let mut buf = [0u8; 8];
    let n = within(tls.read(&mut buf)).await.unwrap_or(0);
    assert_eq!(n, 0);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(1800) && took < Duration::from_secs(5),
        "{took:?}"
    );
    // Eight links of one phone; the ninth is closed; one ended, one more fits.
    let mut open = vec![s];
    for _ in 1..MAX_LINKS_OF_ONE {
        let mut l = link(core, &phone).await.unwrap();
        assert_eq!(
            l.request("GET", "/api/v1/health", None).await.unwrap().status,
            200
        );
        open.push(l);
    }
    let ninth = link(core, &phone).await;
    let refused = match ninth {
        Err(_) => true,
        Ok(mut l) => l.request("GET", "/api/v1/health", None).await.is_err(),
    };
    assert!(refused, "a ninth link is served");
    drop(open.pop());
    let mut again = None;
    for _ in 0..50 {
        if let Ok(mut l) = link(core, &phone).await
            && l.request("GET", "/api/v1/health", None).await.is_ok()
        {
            again = Some(l);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(again.is_some(), "a place given back is free again");
}

/// Opens a link as a phone does after a move forward whose answer it did
/// not get: the next secret first, then its own.
async fn link_any(core: &Core, phone: &mut Phone) -> Session {
    if let Some(next) = phone.candidate()
        && let Ok(s) = link(core, &next).await
    {
        phone.take_next();
        return s;
    }
    let s = link(core, phone).await.unwrap();
    phone.drop_next();
    s
}

/// Two links moving forward at once leave the phone with a working
/// link; the answer lost after the write, and a failure before it.
#[tokio::test]
async fn moving_forward_is_one_at_a_time_and_written_before_the_answer() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let mut phone = pair(core, &amy, &cookie).await;

    // Two links at once: one moves it, the other is refused (409), and the
    // phone takes the one answer it got.
    let (mut a, mut b) = (
        link(core, &phone).await.unwrap(),
        link(core, &phone).await.unwrap(),
    );
    let (mut pa, mut pb) = (phone.clone(), phone.clone());
    let (ra, rb) = tokio::join!(a.advance(&mut pa, false), b.advance(&mut pb, false));
    assert!(ra.is_ok() != rb.is_ok(), "{ra:?} {rb:?}");
    phone = if ra.is_ok() { pa } else { pb };
    assert_eq!(phone.generation, 2);
    let mut s = link_any(core, &mut phone).await;
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    // The answer lost after the write: the phone keeps the next secret, its
    // next link takes it.
    let mut s = link_any(core, &mut phone).await;
    s.advance(&mut phone, true).await.unwrap();
    assert_eq!(phone.generation, 2);
    assert!(phone.next.is_some());
    let kept = core.db.call(|dbs| read_kept(dbs)).await.unwrap();
    assert_eq!(kept.1[0].generation, 3, "written before the answer");
    let mut s = link_any(core, &mut phone).await;
    assert_eq!(phone.generation, 3);
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );

    // A failure before the write: the home answers no move and keeps its
    // secret; the phone's next secret is refused and its own is taken.
    core.app_link
        .fail_next_write
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut s = link_any(core, &mut phone).await;
    assert!(s.advance(&mut phone, false).await.is_err());
    assert!(phone.next.is_some(), "the phone keeps what it computed");
    let mut s = link_any(core, &mut phone).await;
    assert_eq!(phone.generation, 3);
    assert!(phone.next.is_none());
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    assert_eq!(
        core.db.call(|dbs| read_kept(dbs)).await.unwrap().1[0].generation,
        3
    );
}

/// A phone makes no other credentials, and a cookie sent over a link
/// is not read.
#[tokio::test]
async fn a_phone_makes_no_other_credentials() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    let mut s = link(core, &phone).await.unwrap();
    let refused = [
        (
            "POST",
            "/api/v1/tokens".to_owned(),
            Some(json!({ "name": "x", "rights": {} })),
        ),
        ("POST", "/api/v1/tokens/assistants".to_owned(), Some(json!({}))),
        ("POST", "/api/v1/assistants/authorize".to_owned(), Some(json!({}))),
        (
            "POST",
            format!("/api/v1/people/{amy}/second-step"),
            Some(json!({ "current_password": "x" })),
        ),
        ("DELETE", format!("/api/v1/people/{amy}/second-step"), None),
        (
            "POST",
            format!("/api/v1/people/{amy}/second-step/confirm"),
            Some(json!({ "code": "1" })),
        ),
        (
            "POST",
            format!("/api/v1/people/{amy}/calendar-passwords"),
            Some(json!({})),
        ),
        ("POST", "/api/v1/calendars/c_x/feed".to_owned(), Some(json!({}))),
        (
            "POST",
            "/api/v1/installation/homes/p_home/invitations".to_owned(),
            Some(json!({})),
        ),
        ("POST", "/api/v1/homes/codes".to_owned(), Some(json!({}))),
        ("POST", "/api/v1/phones/pairing".to_owned(), None),
        (
            "POST",
            "/api/v1/session/sign-in".to_owned(),
            Some(json!({ "user": "amy", "password": "x" })),
        ),
        (
            "POST",
            "/api/v1/homes/p_home/api/tokens".to_owned(),
            Some(json!({ "name": "x", "rights": {} })),
        ),
        (
            "PATCH",
            format!("/api/v1/people/{amy}"),
            Some(
                json!({ "password": "a new long password", "current_password": crate::api::tests::PASSWORD }),
            ),
        ),
        (
            "POST",
            "/api/v1/people".to_owned(),
            Some(json!({ "name": "Eve", "user": "eve", "password": "a long enough password" })),
        ),
    ];
    for (method, path, body) in refused {
        let r = s.request(method, &path, body.as_ref()).await.unwrap();
        assert_eq!(
            r.status,
            403,
            "{method} {path}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    assert!(
        !lock(&core.tokens).values().any(|t| t.kind == "tool"),
        "no token was made"
    );
    // What a phone may do still works.
    let r = s
        .request(
            "PATCH",
            &format!("/api/v1/people/{amy}"),
            Some(&json!({ "colour": "olive" })),
        )
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    // A cookie over the link is read nowhere: the request is the phone's.
    let opened = within(client::link(at_home(core).await, "127.0.0.1", &phone))
        .await
        .unwrap();
    let mut raw = opened.stream;
    let bob_cookie = session(core, &bob);
    raw.write_all(
        format!("GET /api/v1/session HTTP/1.1\r\nhost: home\r\ncookie: {COOKIE}={bob_cookie}\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    raw.flush().await.unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&got).contains("\"person\"") {
        let n = within(raw.read(&mut buf)).await.unwrap();
        assert!(n > 0);
        got.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8_lossy(&got);
    assert!(text.contains(&format!("\"id\":\"{amy}\"")), "{text}");
    assert!(!text.contains(&format!("\"id\":\"{bob}\"")));
}

/// A code claimed whose phone never says hello does not stay: the
/// pairing ends with the handshake's time, its secret with it.
#[tokio::test]
async fn a_claimed_code_without_a_hello_does_not_stay() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let code = code(core, &cookie).await;
    core.app_link.set_wait(Duration::from_millis(500));
    // The phone completes the inside layer and says nothing.
    let (tls, x) = within(client::outside(
        at_home(core).await,
        &code.fingerprint,
        "127.0.0.1",
    ))
    .await
    .unwrap();
    let preface = Preface::Pair {
        code: code.phone.clone(),
    };
    let quiet = within(homesm_link::inside::initiate(
        tls,
        &preface,
        &code.secret,
        &homesm_link::prologue(true, &x),
    ))
    .await
    .unwrap();
    until("the pairing to end", || {
        lock(&core.app_link.inner).pairings.is_empty()
    })
    .await;
    assert_eq!(state_json(core, &amy)["pairing"], Json::Null);
    drop(quiet);
}

/// A change made from a phone is recorded with its person and the home
/// it was made in, in a building with two homes.
#[tokio::test]
async fn a_change_from_a_phone_is_recorded_with_its_person_and_home() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let r = direct_body(
        core,
        "PATCH",
        "/api/v1/installation",
        &cookie,
        json!({ "use": "building", "kinds": { "p_home": "common" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = direct_body(
        core,
        "POST",
        "/api/v1/installation/homes",
        &cookie,
        json!({ "name": "Flat 1", "kind": "residence" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    let phone = pair(core, &amy, &cookie).await;
    let mut s = link(core, &phone).await.unwrap();
    let last = || async {
        core.db
            .call(|dbs| {
                dbs.home
                    .query_row(
                        "SELECT by, home FROM change WHERE what = 'calendar.added' ORDER BY id DESC LIMIT 1",
                        [],
                        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
    };
    // A change whose record takes its person from the request: in the home
    // the path names...
    let r = s
        .request(
            "POST",
            &format!("/api/v1/homes/{flat}/api/calendars"),
            Some(&json!({ "name": "Hall" })),
        )
        .await
        .unwrap();
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(last().await, (Some(amy.clone()), Some(flat.clone())));
    // ...and in the session's own home on a plain path.
    let own = s
        .request("GET", "/api/v1/session", None)
        .await
        .unwrap()
        .json()
        .unwrap()["home"]
        .as_str()
        .map(str::to_owned);
    let own = own.unwrap_or_else(|| "p_home".into());
    let r = s
        .request("POST", "/api/v1/calendars", Some(&json!({ "name": "Common" })))
        .await
        .unwrap();
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(last().await, (Some(amy.clone()), Some(own)));
}

/// A request with a JSON body on the home's own listener.
async fn direct_body(core: &Arc<Core>, method: &str, path: &str, cookie: &str, body: Json) -> Answer {
    let request = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("host", "192.168.1.5:8080")
        .header("x-requested-with", "test")
        .header("content-type", "application/json")
        .header("cookie", format!("{COOKIE}={cookie}"))
        .extension(ConnectInfo(SocketAddr::new(
            "192.168.1.20".parse().unwrap(),
            50_000,
        )))
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(crate::app(core.clone()), request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        json: serde_json::from_slice(&bytes).unwrap_or(Json::Null),
    }
}

/// Two first pairings at once leave one link key, the one in use.
#[tokio::test]
async fn two_first_pairings_at_once_make_one_link_key() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::administrator()).await;
    let (ca, cb) = (session(core, &amy), session(core, &bob));
    let (a, b) = tokio::join!(code(core, &ca), code(core, &cb));
    assert_eq!(a.fingerprint, b.fingerprint);
    let (kept, _) = core.db.call(|dbs| read_kept(dbs)).await.unwrap();
    let (certificate, _) = kept.unwrap();
    assert_eq!(
        homesm_link::key::fingerprint(&certificate).unwrap(),
        a.fingerprint
    );
}

/// Someone in the middle of the TLS at the core's own listener, and a
/// first message sent again on another connection, both fail the inside
/// layer and are counted.
#[tokio::test]
async fn the_core_refuses_a_middle_and_a_replay() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    let phone = pair(core, &amy, &cookie).await;
    // The middle holds the link key itself (so the pin passes) and passes
    // the bytes between its two TLS connections.
    let (certificate, key) = core.db.call(|dbs| read_kept(dbs)).await.unwrap().0.unwrap();
    let middle_key = homesm_link::key::LinkKey::from_parts(certificate, key).unwrap();
    let middle_config = homesm_link::tls::server_config(&middle_key).unwrap();
    let (phone_io, middle_in) = tokio::io::duplex(64 * 1024);
    let to_home = at_home(core).await;
    let pin = phone.fingerprint.clone();
    let middle = tokio::spawn(async move {
        let mut a = tokio_rustls::TlsAcceptor::from(middle_config)
            .accept(middle_in)
            .await
            .unwrap();
        let (mut b, _) = client::outside(to_home, &pin, "127.0.0.1").await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
    });
    assert!(within(client::link(phone_io, "127.0.0.1", &phone)).await.is_err());
    until("the failure to be counted", || {
        lock(&core.app_link.inner)
            .failures
            .get(&format!("phone:{}", phone.id))
            .is_some_and(|(n, _)| *n == 1)
    })
    .await;
    middle.abort();
    // A first message recorded on one connection and sent on another.
    let first = {
        let (tls, x) = within(client::outside(
            at_home(core).await,
            &phone.fingerprint,
            "127.0.0.1",
        ))
        .await
        .unwrap();
        drop(tls);
        let mut i = homesm_noise::Initiator::new(
            homesm_link::inside::HASH,
            homesm_link::link_key(&phone.secret).unwrap().expose(),
            &homesm_link::prologue(false, &x),
            [5; 32],
        );
        let m1 = i.write_message(&[]).unwrap();
        let mut bytes = Preface::Phone {
            id: phone.id.clone(),
            generation: phone.generation,
        }
        .to_line();
        bytes.extend_from_slice(&(m1.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&m1);
        bytes
    };
    let (mut tls, _) = within(client::outside(
        at_home(core).await,
        &phone.fingerprint,
        "127.0.0.1",
    ))
    .await
    .unwrap();
    tls.write_all(&first).await.unwrap();
    tls.flush().await.unwrap();
    let mut buf = [0u8; 8];
    assert_eq!(
        within(tls.read(&mut buf)).await.unwrap_or(0),
        0,
        "closed unanswered"
    );
    until("the failure to be counted", || {
        lock(&core.app_link.inner)
            .failures
            .get(&format!("phone:{}", phone.id))
            .is_some_and(|(n, _)| *n == 2)
    })
    .await;
    // The phone itself is let in.
    let mut s = link(core, &phone).await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
}

/// A person has at most 10 phones.
#[tokio::test]
async fn a_person_has_at_most_ten_phones() {
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = session(core, &amy);
    for _ in 0..MAX_PHONES_OF_ONE {
        pair(core, &amy, &cookie).await;
    }
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        &cookie,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    assert_eq!(r.json["error"]["limit"], "phones");
}

/// The table of the sources that hold a place holds no other: a source
/// refused because the pool is full, or because it has its share, adds
/// nothing, however many come, and a place given back takes its source out.
#[test]
fn a_full_pool_keeps_nothing_of_the_sources_it_refuses() {
    let pool = Pool::new(2);
    let ip = |n: u16| std::net::IpAddr::from([0x2001, 0xdb8, n, 0, 0, 0, 0, 1]);
    let held = [pool.take(ip(1)).unwrap(), pool.take(ip(2)).unwrap()];
    for n in 3..1_003 {
        assert!(pool.take(ip(n)).is_none());
    }
    assert_eq!(lock(&pool.from).len(), 2);
    drop(held);
    assert!(lock(&pool.from).is_empty());
    let pool = Pool::new(SHARE + 1);
    let held: Vec<Place> = (0..SHARE).map(|_| pool.take(ip(1)).unwrap()).collect();
    assert!(pool.take(ip(1)).is_none(), "its share");
    assert!(pool.take(ip(2)).is_some(), "another source has a place");
    drop(held);
    assert!(lock(&pool.from).is_empty());
}
