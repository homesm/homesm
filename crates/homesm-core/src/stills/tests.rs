//! A camera's still through the API as the program serves it, its cameras
//! those of a module faked in the test, which counts what it is asked and
//! what is fetched from it.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use axum::Router;
use axum::http::{HeaderMap, Request as HttpRequest};
use futures_util::{SinkExt, StreamExt};
use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
use homesm_protocol::{Incoming, rpc};
use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::api::tests::{Home, home_with, person, session, token};
use crate::chat::scan::tests::{jpeg, png};
use crate::host::Host;
use crate::hours::Validity;
use crate::model::Rights;

/// The module's devices: a camera, one on a battery, one that fails, one
/// whose still is no JPEG, one whose still is too large, one that takes
/// none, one behind its maker's cloud, and one that would be asked every
/// second.
const CAMERAS_OF: [&str; 8] = ["yard", "old", "gone", "text", "big", "blind", "cloud", "eager"];

/// What the module was asked and what was fetched, and how it answers.
#[derive(Default)]
struct Module {
    asked: Mutex<Vec<Json>>,
    /// The requests at the stills' addresses, as `GET yard1`.
    served: Mutex<Vec<String>>,
    fails: AtomicBool,
    slow_ms: AtomicUsize,
}

impl Module {
    fn asked(&self, camera: &str) -> usize {
        lock(&self.asked).iter().filter(|c| c["device"] == camera).count()
    }
}

/// The still of an ask: its width says which one it was; of about 3 KiB, so
/// that its bytes would be found on the disk.
fn still(n: usize) -> Vec<u8> {
    let j = jpeg(1000 + n as u16, 600, None);
    let mut out = j[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xFE, 0x0C, 0x00]);
    out.extend(
        std::iter::repeat_n(b"still of a test ", 200)
            .flatten()
            .take(0x0BFE),
    );
    out.extend_from_slice(&j[2..]);
    out
}

async fn serve(listener: tokio::net::TcpListener, module: Arc<Module>) {
    while let Ok((mut s, _)) = listener.accept().await {
        let module = module.clone();
        tokio::spawn(async move {
            let mut head = vec![0u8; 4096];
            let n = s.read(&mut head).await.unwrap();
            let line = String::from_utf8_lossy(&head[..n])
                .lines()
                .next()
                .unwrap()
                .to_owned();
            let (method, path) = line.split_once(' ').unwrap();
            // The token: the camera, `x`, the ask's number, `x`s to its length.
            let token = path.strip_prefix("/p/").unwrap().split('.').next().unwrap();
            let mut words = token.split('x').filter(|w| !w.is_empty());
            let camera = words.next().unwrap();
            let nth: usize = words.next().unwrap().parse().unwrap();
            lock(&module.served).push(format!("{method} {camera}{nth}"));
            if method == "DELETE" {
                let _ = s
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await;
                return;
            }
            let body = match camera {
                "text" => png(10, 10, &[]),
                "big" => vec![0xFF; STILL_BYTES as usize + 1],
                _ => still(nth),
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&body).await;
        });
    }
}

async fn module(mut listener: Listener, port: u16, module: Arc<Module>) {
    let stream = listener.accept(None).await.unwrap();
    let mut ws = ws_server(stream).await.unwrap();
    let cursor = json!({"session": "s1", "seq": 1});
    let devices: Vec<Json> = CAMERAS_OF
        .iter()
        .map(|id| {
            let mut capabilities = vec![json!({
                "capability": "camera", "values": ["motion"],
                "features": if *id == "blind" { json!([]) } else { json!(["snapshot"]) },
            })];
            match *id {
                "cloud" => capabilities[0]["still_every_s"] = json!(60),
                "eager" => capabilities[0]["still_every_s"] = json!(1),
                _ => {}
            }
            if *id == "old" {
                capabilities.push(json!({"capability": "battery", "values": ["level"]}));
            }
            json!({"device": id, "identifiers": [{"scheme": "vendor", "value": id}], "availability": "online",
                "kind": "camera", "parts": [{"part": "main", "capabilities": capabilities}]})
        })
        .collect();
    while let Some(Ok(msg)) = ws.next().await {
        let Message::Text(text) = msg else { continue };
        let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
            continue;
        };
        let result = match method.as_str() {
            method::HELLO => {
                json!({"protocol": 1, "module": {"id": "camera", "name": "camera", "version": "1", "offers": []}})
            }
            method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": devices}),
            method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
            method::HEALTH => json!({"state": "ok"}),
            _ => json!({}),
        };
        ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
        if method == method::COMMAND {
            let camera = params["device"].as_str().unwrap().to_owned();
            lock(&module.asked).push(params.clone());
            let nth = module.asked(&camera);
            tokio::time::sleep(Duration::from_millis(
                module.slow_ms.load(Ordering::Relaxed) as u64
            ))
            .await;
            let op = if camera == "gone" || module.fails.load(Ordering::Relaxed) {
                json!({"op": params["op"], "state": "failed", "error": "it cannot be reached", "at": 1})
            } else {
                let token = format!("{:x<32}", format!("{camera}x{nth}"));
                json!({"op": params["op"], "state": "confirmed", "at": 1,
                    "result": {"picture": format!("http://127.0.0.1:{port}/p/{token}.jpg")}})
            };
            ws.send(Message::text(rpc::notification(method::OPERATION_UPDATED, &op)))
                .await
                .unwrap();
        }
    }
}

struct Cams {
    h: Home,
    module: Arc<Module>,
}

impl Cams {
    fn core(&self) -> &Arc<Core> {
        &self.h.core
    }

    fn device(&self, camera: &str) -> String {
        lock(&self.core().model)
            .by_module
            .get(&("camera".to_owned(), camera.to_owned()))
            .cloned()
            .unwrap()
    }

    fn camera(&self, camera: &str) -> Camera {
        (self.device(camera), "main".into())
    }

    /// As if `by` had passed since each camera was asked and looked at.
    fn later(&self, by: Duration) {
        let mut c = lock(&self.core().stills.0.cameras);
        for s in c.seen.values_mut() {
            s.looked -= by;
            s.asked = s.asked.map(|t| t - by);
            if let Some(x) = &mut s.still {
                x.at -= by;
            }
        }
    }

    /// `GET /devices/{camera}/still{query}` with a session of `who`.
    async fn get(&self, who: &str, camera: &str, query: &str) -> Raw {
        self.get_with(&session(self.core(), who), camera, query).await
    }

    async fn get_with(&self, secret: &str, camera: &str, query: &str) -> Raw {
        let cookie = format!("{}={secret}", crate::api::COOKIE);
        let path = format!("/devices/{}/still{query}", self.device(camera));
        get(self.core(), &path, &[("cookie", &cookie)]).await
    }
}

/// An answer as it came.
struct Raw {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Raw {
    fn code(&self) -> String {
        let j: Json = serde_json::from_slice(&self.body).unwrap_or_default();
        j["error"]["code"].as_str().unwrap_or_default().to_owned()
    }
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap())
            .unwrap_or_default()
    }
}

async fn get(core: &Arc<Core>, path: &str, headers: &[(&str, &str)]) -> Raw {
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(core.clone());
    let peer: SocketAddr = "127.0.0.1:50000".parse().unwrap();
    let mut b = HttpRequest::builder()
        .uri(format!("/api/v1{path}"))
        .extension(axum::extract::ConnectInfo(peer));
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let r = tower::ServiceExt::oneshot(app, b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (r.status(), r.headers().clone());
    let body = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    Raw {
        status,
        headers,
        body: body.to_vec(),
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A home with the module's cameras, and Amy, who administers it.
async fn cams() -> Cams {
    let h = home_with(vec!["camera".into()]).await;
    std::fs::create_dir_all(h.dir.join("run")).unwrap();
    let m = Arc::new(Module::default());
    let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = web.local_addr().unwrap().port();
    tokio::spawn(serve(web, m.clone()));
    let listener = Listener::bind(&endpoint_for(&h.dir.join("run"), "camera")).unwrap();
    tokio::spawn(module(listener, port, m.clone()));
    Host::start(&h.core, "camera");
    until("the module's cameras", || {
        lock(&h.core.model).by_module.len() >= CAMERAS_OF.len() && h.core.host.is_running("camera")
    })
    .await;
    person(&h.core, "amy", Rights::administrator()).await;
    Cams { h, module: m }
}

/// Whether any file under `dir` holds `what`.
fn on_disk(dir: &PathBuf, what: &[u8]) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            if let Some(f) = on_disk(&path, what) {
                return Some(f);
            }
        } else if std::fs::read(&path).is_ok_and(|b| b.windows(what.len()).any(|w| w == what)) {
            return Some(path);
        }
    }
    None
}

#[tokio::test]
async fn a_still_is_shared_and_its_camera_asked_once_however_many_look() {
    let x = cams().await;
    x.module.slow_ms.store(300, Ordering::Relaxed);
    let all = futures_util::future::join_all((0..8).map(|_| x.get("u_amy", "yard", ""))).await;
    for r in &all {
        assert_eq!(r.status, StatusCode::OK, "{}", r.code());
        assert_eq!(r.body, still(1));
    }
    assert_eq!(x.module.asked("yard"), 1, "asked once for eight");
    let r = &all[0];
    assert_eq!(r.header("content-type"), "image/jpeg");
    assert_eq!(r.header("content-length"), still(1).len().to_string());
    assert_eq!(r.header("x-content-type-options"), "nosniff");
    assert_eq!(r.header("content-security-policy"), "default-src 'none'; sandbox");
    assert_eq!(r.header("cache-control"), "private, no-store");
    assert_eq!(r.header("age"), "0");
    assert_eq!(r.header("x-still-answering"), "true");
    let taken = homesm_base::time::parse_rfc3339(r.header("x-still-taken")).unwrap();
    assert!((now_ms() - taken).abs() < 5_000);
    // The module's copy is let go once it was read.
    until("the module's copy gone", || lock(&x.module.served).len() == 2).await;
    assert_eq!(*lock(&x.module.served), ["GET yard1", "DELETE yard1"]);

    x.module.slow_ms.store(0, Ordering::Relaxed);
    // Younger than 3 s: given again, a new one asked for or not.
    for q in ["", "?new=true", "?part=main&new=false"] {
        assert_eq!(x.get("u_amy", "yard", q).await.body, still(1), "{q}");
    }
    x.later(Duration::from_secs(4));
    let r = x.get("u_amy", "yard", "").await;
    assert_eq!((r.body, r.headers["age"].to_str().unwrap()), (still(1), "4"));
    assert_eq!(x.get("u_amy", "yard", "?new=true").await.body, still(2));
    x.later(Duration::from_secs(9));
    assert_eq!(x.get("u_amy", "yard", "").await.body, still(2));
    x.later(Duration::from_secs(1));
    assert_eq!(x.get("u_amy", "yard", "").await.body, still(3));
    assert_eq!(x.module.asked("yard"), 3);

    // It is no command of a person, and leaves no trace.
    let core = x.core();
    for c in lock(&x.module.asked).iter() {
        assert_eq!(c["cause"], json!({"by": "system", "id": "camera_card"}), "{c}");
        assert_eq!(
            (&c["capability"], &c["command"]),
            (&json!("camera"), &json!("snapshot"))
        );
    }
    assert!(
        lock(&core.ops).iter().next().is_none(),
        "no operation of the core's"
    );
    let cookie = format!("{}={}", crate::api::COOKIE, session(core, "u_amy"));
    let r = get(core, "/history/activity?limit=100", &[("cookie", &cookie)]).await;
    let text = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(r.status, StatusCode::OK, "{text}");
    assert!(
        !text.contains("snapshot") && !text.contains("camera_card"),
        "{text}"
    );
    core.flush(true).await;
    assert_eq!(on_disk(&x.h.dir, &still(1)[..600]), None, "no still on the disk");
    assert!(lock(&core.stills.0.waits).is_empty());
}

#[tokio::test]
async fn a_camera_that_does_not_answer_keeps_its_last_still() {
    let x = cams().await;
    let first = x.get("u_amy", "yard", "").await;
    assert_eq!(first.body, still(1));
    x.module.fails.store(true, Ordering::Relaxed);
    x.later(Duration::from_secs(30));
    let r = x.get("u_amy", "yard", "").await;
    assert_eq!(
        (r.status, r.header("x-still-answering"), r.header("age")),
        (StatusCode::OK, "false", "30")
    );
    assert_eq!(r.body, first.body);
    assert_eq!(r.header("x-still-taken"), first.header("x-still-taken"));
    // Asked again no sooner than one that answers.
    x.get("u_amy", "yard", "").await;
    assert_eq!(x.module.asked("yard"), 2);
    x.module.fails.store(false, Ordering::Relaxed);
    x.later(AGE);
    let r = x.get("u_amy", "yard", "").await;
    assert_eq!(
        (r.header("x-still-answering"), r.body.clone()),
        ("true", still(3)),
        "it answers again"
    );
    // Offline: not even asked, its still at hand.
    let yard = x.device("yard");
    lock(&x.core().model)
        .devices
        .get_mut(&yard)
        .unwrap()
        .info
        .availability = proto::Availability::Offline;
    x.later(AGE);
    let r = x.get("u_amy", "yard", "?new=true").await;
    assert_eq!(
        (r.header("x-still-answering"), r.body.clone()),
        ("false", still(3))
    );
    assert_eq!(x.module.asked("yard"), 3);
    // None at hand: said, not made up; what is no JPEG or too large is none.
    for c in ["gone", "text", "big"] {
        let r = x.get("u_amy", c, "").await;
        assert_eq!(
            (r.status.as_u16(), r.code().as_str()),
            (503, "device_unavailable"),
            "{c}"
        );
    }
    let r = x.get("u_amy", "blind", "").await;
    assert_eq!(
        (r.status.as_u16(), r.code().as_str()),
        (422, "unsupported_command")
    );
    let r = x.get("u_amy", "yard", "?part=door").await;
    assert_eq!(
        (r.status.as_u16(), r.code().as_str()),
        (422, "unsupported_command")
    );
    // Its module stopped.
    lock(&x.core().model)
        .devices
        .get_mut(&yard)
        .unwrap()
        .info
        .availability = proto::Availability::Online;
    let gone = x.device("gone");
    lock(&x.core().model).devices.get_mut(&gone).unwrap().module = "nowhere".into();
    let r = get(
        x.core(),
        &format!("/devices/{gone}/still"),
        &[(
            "cookie",
            &format!("{}={}", crate::api::COOKIE, session(x.core(), "u_amy")),
        )],
    )
    .await;
    assert_eq!(
        (r.status.as_u16(), r.code().as_str()),
        (503, "module_unavailable")
    );
    // What was not kept holds no room.
    until("the room of what was refused", || {
        x.core().stills.0.alive.load(Ordering::Relaxed) < 2 * still(3).len()
    })
    .await;
}

#[tokio::test]
async fn a_camera_on_a_battery_is_asked_only_for_a_new_still() {
    let x = cams().await;
    let r = x.get("u_amy", "old", "").await;
    assert_eq!((r.status, r.body.len()), (StatusCode::NO_CONTENT, 0));
    assert_eq!(x.module.asked("old"), 0);
    assert_eq!(x.get("u_amy", "old", "?new=true").await.body, still(1));
    x.later(Duration::from_secs(300));
    let r = x.get("u_amy", "old", "").await;
    assert_eq!((r.body, r.headers["age"].to_str().unwrap()), (still(1), "300"));
    assert_eq!(x.module.asked("old"), 1, "never by the clock");
    assert_eq!(x.get("u_amy", "old", "?new=true").await.body, still(2));
}

#[tokio::test]
async fn who_may_see_a_still() {
    let x = cams().await;
    let core = x.core();
    // A member of the home who may see nothing, one who may see everything and control nothing, and
    // one who may control this camera alone.
    person(
        core,
        "sue",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    )
    .await;
    person(
        core,
        "pat",
        Rights {
            home: Right::None,
            ..Default::default()
        },
    )
    .await;
    let mut only = Rights {
        home: Right::None,
        ..Default::default()
    };
    only.devices.insert(x.device("yard"), Right::Control);
    person(core, "kim", only).await;
    person(
        core,
        "eve",
        Rights {
            valid: Some(Validity {
                until: Some("2020-01-01".into()),
                ..Default::default()
            }),
            ..Rights::administrator()
        },
    )
    .await;
    let said = |r: Raw| (r.status.as_u16(), r.code());
    assert_eq!(x.get("u_amy", "yard", "").await.status, StatusCode::OK);
    assert_eq!(x.get("u_kim", "yard", "").await.status, StatusCode::OK);
    assert_eq!(said(x.get("u_kim", "old", "").await), (404, "not_found".into()));
    for who in ["u_pat", "u_sue"] {
        assert_eq!(
            said(x.get(who, "yard", "").await),
            (404, "not_found".into()),
            "{who}"
        );
    }
    assert_eq!(
        said(x.get("u_eve", "yard", "").await),
        (403, "outside_hours".into())
    );
    assert_eq!(x.module.asked("yard"), 1, "whoever may not see it asks nothing");
    // A token is no person: a tool's, an AI assistant's, another home's.
    // An AI assistant's opens nothing but `/mcp`.
    for (kind, status, code) in [
        ("tool", 403, "forbidden"),
        (crate::homes::KIND, 403, "forbidden"),
        (crate::mcp::KIND, 401, "unauthorized"),
    ] {
        let t = token(core, "u_amy", kind, Rights::administrator());
        let path = format!("/devices/{}/still", x.device("yard"));
        let r = get(core, &path, &[("authorization", &format!("Bearer {t}"))]).await;
        assert_eq!(said(r), (status, code.to_owned()), "{kind}");
    }
    let r = get(core, &format!("/devices/{}/still", x.device("yard")), &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // At a wall panel only what its own screen shows, by the layers saved.
    let now = "INSERT INTO panel (id, home, doc, made) VALUES ('pn_hall', 'p_home', '{}', 0)";
    core.db
        .call(move |dbs| dbs.home.execute(now, []).map(|_| ()).map_err(|e| e.to_string()))
        .await
        .unwrap();
    assert_eq!(
        x.get("u_amy", "yard", "?panel=pn_hall").await.status,
        StatusCode::OK
    );
    for q in ["?panel=pn_none", "?panel="] {
        assert_eq!(
            said(x.get("u_amy", "yard", q).await),
            (403, "forbidden".into()),
            "{q}"
        );
    }
    let layer = |cards: Json| {
        let doc = json!({ "format": 2, "places": { "p_hall": { "add": cards } } }).to_string();
        core.db.call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO screen (home, owner, document, changed) VALUES ('p_home', 'panel:pn_hall', ?1, 0)",
                    [doc],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    };
    layer(json!([{ "id": "c_yard", "type": "camera", "device": x.device("yard") }]))
        .await
        .unwrap();
    assert_eq!(
        x.get("u_amy", "yard", "?panel=pn_hall").await.status,
        StatusCode::OK
    );
    assert_eq!(
        said(x.get("u_amy", "gone", "?panel=pn_hall").await),
        (403, "forbidden".into())
    );
    layer(json!([])).await.unwrap();
    assert_eq!(
        said(x.get("u_amy", "yard", "?panel=pn_hall").await),
        (403, "forbidden".into())
    );
    assert_eq!(x.get("u_amy", "yard", "").await.status, StatusCode::OK);

    // A session that ends while the camera takes its time gets nothing.
    x.later(AGE);
    x.module.slow_ms.store(500, Ordering::Relaxed);
    let s = session(core, "u_amy");
    let ends = async {
        until("the ask", || x.module.asked("yard") == 2).await;
        lock(&core.tokens).remove(&crate::access::hash_secret(&s));
    };
    let (r, ()) = tokio::join!(x.get_with(&s, "yard", ""), ends);
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // A camera of another home, shown here through a link.
    let yard = x.device("yard");
    lock(&core.model).devices.get_mut(&yard).unwrap().module = crate::homes::MODULE.into();
    let cookie = format!("{}={}", crate::api::COOKIE, session(core, "u_amy"));
    let r = get(core, &format!("/devices/{yard}/still"), &[("cookie", &cookie)]).await;
    assert_eq!(said(r), (422, "unsupported_command".into()));
}

fn named(i: usize) -> Camera {
    (format!("d_{i}"), "main".into())
}

#[tokio::test]
async fn the_stills_keep_within_their_limits() {
    let stills = Stills::default().0;
    let now = Instant::now();
    let keep = |i: usize, n: usize| {
        let mut into = stills.room(&named(i), n)?;
        into.bytes.resize(n, 7);
        into.settle();
        let jpeg = Bytes::from_owner(into);
        let mut c = lock(&stills.cameras);
        let mut s = Seen::new(now - Duration::from_secs(60 - i as u64));
        s.still = Some(Still {
            jpeg,
            at_ms: 0,
            at: now,
        });
        c.seen.insert(named(i), s);
        Some(())
    };
    let kept = || {
        let c = lock(&stills.cameras);
        let mut v: Vec<usize> = (0..60)
            .filter(|i| c.seen.get(&named(*i)).is_some_and(|s| s.still.is_some()))
            .collect();
        v.sort_unstable();
        v
    };
    // Together at most 16 MiB: the ones looked at longest ago go.
    const MIB: usize = 1024 * 1024;
    for i in 0..9 {
        keep(i, 2 * MIB).unwrap();
        assert!(stills.alive.load(Ordering::Relaxed) <= ROOM);
    }
    assert_eq!(kept(), (1..9).collect::<Vec<_>>());
    // One on its way to a slow browser counts until it is there.
    let sending = lock(&stills.cameras).seen[&named(1)].still.clone().unwrap().jpeg;
    keep(9, MIB).unwrap();
    assert_eq!(kept(), (3..10).collect::<Vec<_>>());
    assert_eq!(stills.alive.load(Ordering::Relaxed), 2 * MIB + 6 * 2 * MIB + MIB);
    drop(sending);
    assert_eq!(stills.alive.load(Ordering::Relaxed), 6 * 2 * MIB + MIB);
    // At most 16 cameras: the one looked at longest ago goes, but none
    // being asked.
    let mut c = lock(&stills.cameras);
    c.seen.clear();
    let mut asks = Vec::new();
    for i in 0..CAMERAS {
        assert!(c.place_for(&named(i)));
        let (done, wait) = watch::channel(());
        let mut s = Seen::new(now - Duration::from_secs(60 - i as u64));
        s.asking = Some(wait);
        asks.push(done);
        c.seen.insert(named(i), s);
    }
    assert!(!c.place_for(&named(20)), "all of them are being asked");
    assert!(c.place_for(&named(3)), "one of them is no new one");
    drop(asks.remove(5));
    assert!(c.place_for(&named(20)));
    assert!(!c.seen.contains_key(&named(5)) && c.seen.len() == CAMERAS - 1);
    // Ten minutes after someone last looked, each at its time.
    c.seen.clear();
    c.seen.insert(named(0), Seen::new(now));
    c.seen.insert(named(1), Seen::new(now + Duration::from_secs(5)));
    assert_eq!(c.sweep(now + Duration::from_secs(1)), Some(now + LOOKED));
    assert_eq!(c.sweep(now + LOOKED), Some(now + Duration::from_secs(5) + LOOKED));
    assert_eq!(c.seen.len(), 1);
    assert_eq!(c.sweep(now + LOOKED + Duration::from_secs(5)), None);
    assert!(c.seen.is_empty());
    drop(c);
    assert_eq!(stills.alive.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_still_goes_ten_minutes_after_the_last_look_and_its_timer_with_it() {
    let x = cams().await;
    x.get("u_amy", "yard", "").await;
    let stills = x.core().stills.0.clone();
    assert!(lock(&stills.cameras).timed);
    x.later(LOOKED);
    // The timer that runs waits for its first moment; this is the same one now.
    let_go_in_time(Arc::downgrade(&stills)).await;
    {
        let c = lock(&stills.cameras);
        assert!(c.seen.is_empty() && !c.timed);
    }
    assert_eq!(stills.alive.load(Ordering::Relaxed), 0);
    let r = x.get("u_amy", "yard", "").await;
    assert_eq!(r.body, still(2), "asked anew");
    assert_eq!(x.camera("yard").1, "main");
}

#[tokio::test]
async fn a_camera_behind_a_cloud_is_asked_once_a_minute_and_at_once_for_a_new_still() {
    let x = cams().await;
    let secs = Duration::from_secs;
    let body = async |camera: &str, q: &str| x.get("u_amy", camera, q).await.body;
    assert_eq!(body("cloud", "").await, still(1));
    x.later(secs(59));
    let r = x.get("u_amy", "cloud", "").await;
    assert_eq!(
        (r.body.clone(), r.header("age")),
        (still(1), "59"),
        "its age as it is"
    );
    x.later(secs(1));
    assert_eq!(body("cloud", "").await, still(2));
    // A person's word, a ring or a person seen: as for any camera.
    x.later(secs(3));
    assert_eq!(body("cloud", "?new=true").await, still(3));
    x.later(secs(30));
    assert_eq!(body("cloud", "").await, still(3), "a minute from the last one");
    // Never more often than every 10 s, whatever the module says.
    assert_eq!(body("eager", "").await, still(1));
    x.later(secs(9));
    assert_eq!(body("eager", "").await, still(1));
    x.later(secs(1));
    assert_eq!(body("eager", "").await, still(2));
    assert_eq!((x.module.asked("cloud"), x.module.asked("eager")), (3, 2));
    let says = |s: u32| every(&proto::PartCapability::new(CAPABILITY).with_still_every(s));
    assert_eq!([says(0), says(60), says(u32::MAX)], [AGE, secs(60), LONGEST]);
}

#[test]
fn a_demos_visitors_get_one_still_in_ten_seconds() {
    let cloud = Duration::from_secs(60);
    assert_eq!(again_after(false, AGE, false), AGE);
    assert_eq!(again_after(true, AGE, false), NEW_AGE);
    assert_eq!(again_after(true, cloud, false), NEW_AGE);
    assert_eq!(again_after(false, AGE, true), AGE);
    // Asking for a new one is the same read.
    assert_eq!(again_after(true, AGE, true), AGE);
    assert_eq!(again_after(true, cloud, true), cloud);
}
