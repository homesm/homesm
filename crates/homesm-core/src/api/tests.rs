//! Signing in and rights against a core of its own, through the API as the
//! program serves it: the second step (set up, signing in with it, recovery
//! codes, an administrator turning it off), hours (sign-in, sessions,
//! tokens and commands refused outside them; an event connection closed
//! when they end), the home network only (other addresses refused, headers
//! that name another ignored), single devices on the command path, who
//! sees this machine's connections, the maps' tiles and search, the
//! weather the first run asks for, and where a new device goes.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use futures_util::{SinkExt, StreamExt};
use homesm_base::time::civil_from_days;
use serde_json::{Value as Json, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::core::{Config, Core, TokenRec};
use crate::hours::{Period, Validity};

pub(crate) const PASSWORD: &str = "a long enough password";

pub(crate) struct Home {
    pub(crate) core: Arc<Core>,
    pub(crate) dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) async fn home() -> Home {
    home_with(Vec::new()).await
}

/// A home whose core connects to these modules at their sockets, as to
/// modules the service manager runs, instead of starting them.
pub(crate) async fn home_with(service_modules: Vec<String>) -> Home {
    home_opened(|cfg| cfg.service_modules = service_modules).await
}

/// A home whose core is opened with a configuration `change` was let change.
pub(crate) async fn home_opened(change: impl FnOnce(&mut Config)) -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-access-{}", homesm_base::ids::random(8)));
    let mut cfg = Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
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
    };
    change(&mut cfg);
    let core = Core::open(cfg).await.unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Our home".into();
        m.meta.setup_done = true;
        m.meta.time_zone = "Europe/London".into();
        m.meta.tz = TimeZone::named("Europe/London").unwrap();
    }
    for (id, kind, parent) in [("p_home", "home", None), ("p_hall", "room", Some("p_home"))] {
        let (a, b, c) = (id.to_owned(), kind.to_owned(), parent.map(str::to_owned));
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?1, ?2, ?3, 0)",
                        params![a, b, c],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        lock(&core.model).places.insert(
            id.into(),
            Place {
                id: id.into(),
                name: id.into(),
                kind: kind.into(),
                parent: parent.map(Into::into),
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
    }
    energy_on(&core, "p_home").await;
    Home { core, dir }
}

/// Energy on in `home`, as an administrator turns it on, with its tasks
/// (energy/switch.rs); unrecorded, for a test's home that uses it.
pub(crate) async fn energy_on(core: &Arc<Core>, home: &str) {
    let h = home.to_owned();
    core.db
        .call(move |dbs| crate::energy::switch::write(&dbs.home, &h, true, 0))
        .await
        .unwrap();
    lock(&core.model).energy.set(home, true, 0);
    crate::energy::switch::start(core).await;
}

/// A person who signs in as `user` with [`PASSWORD`].
pub(crate) async fn person(core: &Arc<Core>, user: &str, rights: Rights) -> String {
    let id = format!("u_{user}");
    let hash = access::hash_password(PASSWORD).unwrap();
    let (id2, user2, r2) = (
        id.clone(),
        user.to_owned(),
        serde_json::to_string(&rights).unwrap(),
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES (?1, ?2, ?2, ?3, ?4, 0)",
                    params![id2, user2, hash, r2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).people.insert(
        id.clone(),
        Person {
            id: id.clone(),
            name: user.into(),
            user: Some(user.into()),
            rights: rights.clone(),
            own: rights,
            colour: None,
            region: Default::default(),
            second_step: false,
            kids_name: None,
        },
    );
    id
}

/// A token of `kind` for a person, as signing in or making one does; its secret.
pub(crate) fn token(core: &Core, person: &str, kind: &str, rights: Rights) -> String {
    let (secret, hash) = access::new_secret();
    lock(&core.tokens).insert(
        hash.clone(),
        TokenRec {
            id: homesm_base::ids::new("t_"),
            person: person.into(),
            kind: kind.into(),
            name: "test".into(),
            hash,
            rights,
            read_all: false,
            created: 0,
            last_used: None,
            expires: None,
            home: None,
            pq: None,
        },
    );
    secret
}

pub(crate) fn session(core: &Core, person: &str) -> String {
    token(core, person, "signed_in_device", Rights::default())
}

/// Holds the database thread until `release` is sent to or dropped: what is
/// asked of it meanwhile waits, in the order it was asked.
pub(crate) async fn hold_db(c: &Arc<Core>) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (held, is_held) = tokio::sync::oneshot::channel();
    let core = c.clone();
    let task = tokio::spawn(async move {
        core.db
            .call(move |_| {
                let _ = held.send(());
                let _ = wait.recv();
                Ok(())
            })
            .await
            .unwrap();
    });
    is_held.await.unwrap();
    (release, task)
}

/// Lets the tasks spawned run on to what they wait for.
pub(crate) async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// Waits, 5 s at most, until `n` jobs wait for the database thread behind
/// a hold ([`hold_db`]): the order in which a test's steps reached it.
pub(crate) async fn writer_waiting(c: &Core, n: usize) {
    for _ in 0..1_000 {
        if c.db.waiting() >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!(
        "{n} jobs never waited for the database thread: {}",
        c.db.waiting()
    );
}

/// Waits, 5 s at most, until the listener at `at` (on this machine's
/// loopback) has taken `n` connections and read every byte their clients
/// sent: none waits in its queue, `n` are established, and on each the
/// server's side holds nothing unread and the client's nothing the server
/// has not acknowledged. Read in Linux's `/proc/net/tcp` (`tcp6` for an
/// IPv6 address), where a listening socket's line holds its queue in the
/// place of the bytes not read.
pub(crate) async fn taken_and_read(at: SocketAddr, n: usize) {
    let hex = |s: &str| u64::from_str_radix(s, 16).unwrap();
    let port = u64::from(at.port());
    let port_of = |a: &str| hex(a.rsplit(':').next().unwrap());
    let file = if at.is_ipv4() {
        "/proc/net/tcp"
    } else {
        "/proc/net/tcp6"
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let (mut queued, mut server, mut client) = (None, Vec::new(), Vec::new());
        let text = std::fs::read_to_string(file).unwrap();
        for l in text.lines().skip(1) {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (tx, rx) = f[4].split_once(':').unwrap();
            let (tx, rx) = (hex(tx), hex(rx));
            match f[3] {
                // Listening: the connections it has not taken yet.
                "0A" if port_of(f[1]) == port => queued = Some(rx),
                "01" if port_of(f[1]) == port => server.push(rx),
                "01" if port_of(f[2]) == port => client.push(tx),
                _ => {}
            }
        }
        if queued == Some(0)
            && server.len() == n
            && client.len() == n
            && server.iter().chain(&client).all(|&b| b == 0)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the listener at {at} has not taken and read {n} connections: \
             queued {queued:?}, unread {server:?}, unacknowledged {client:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[derive(Clone, Copy)]
pub(crate) enum As<'a> {
    Cookie(&'a str),
    Bearer(&'a str),
    Nobody,
}

pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) json: Json,
    pub(crate) cookie: Option<String>,
    /// The body as text, for an answer that is not JSON.
    pub(crate) text: String,
}

impl Answer {
    pub(crate) fn code(&self) -> &str {
        self.json["error"]["code"].as_str().unwrap_or_default()
    }
}

/// A request through the API as the program serves it, from `from` (the
/// connection's own address, or `tunnel:<address>` for one through the
/// tunnel door), with `extra` headers.
pub(crate) async fn call(
    core: &Arc<Core>,
    who: As<'_>,
    from: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Json>,
    extra: &[(&str, &str)],
) -> Answer {
    let body = body.map(|j| ("application/json", j.to_string().into_bytes()));
    call_raw(core, who, from, method, path, body, extra).await
}

/// [`call`] with a body of any type and bytes, or none.
pub(crate) async fn call_raw(
    core: &Arc<Core>,
    who: As<'_>,
    from: Option<&str>,
    method: &str,
    path: &str,
    body: Option<(&str, Vec<u8>)>,
    extra: &[(&str, &str)],
) -> Answer {
    let app = Router::new()
        .nest("/api/v1", routes())
        .layer(axum::middleware::from_fn_with_state(
            core.clone(),
            crate::changes::track,
        ))
        .layer(axum::middleware::from_fn_with_state(
            core.clone(),
            crate::energy::switch::gate,
        ))
        .with_state(core.clone());
    let app = tower::Layer::layer(&axum::middleware::from_fn(crate::installation::route_home), app);
    // An undo's steps go through the same service, as in the program.
    let undo = crate::changes::Api::of(app.clone());
    let app = tower::Layer::layer(&axum::Extension(undo), app);
    let mut b = HttpRequest::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-requested-with", "test");
    match who {
        As::Cookie(s) => b = b.header("cookie", format!("{COOKIE}={s}")),
        As::Bearer(t) => b = b.header("authorization", format!("Bearer {t}")),
        As::Nobody => {}
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    // `relay:<ip>`: a visitor through Remote Link's relay on a post-quantum
    // connection, `relay-classical:<ip>` on one that is not.
    // `tunnel:<address>`: through a tunnel module's door, as the door marks it.
    if let Some(ip) = from {
        let classical = ip.strip_prefix("relay-classical:");
        let relayed = ip
            .strip_prefix("relay:")
            .map(|v| (v, true))
            .or(classical.map(|v| (v, false)));
        b = match (relayed, ip.strip_prefix("tunnel:")) {
            (Some((v, post_quantum)), _) => b.extension(crate::access::Relayed {
                remote: SocketAddr::new(v.parse().unwrap(), 50_000),
                post_quantum,
            }),
            (None, Some(visitor)) => b.extension(ConnectInfo(access::Tunnel(SocketAddr::new(
                visitor.parse().unwrap(),
                50_000,
            )))),
            (None, None) => b.extension(ConnectInfo(SocketAddr::new(ip.parse().unwrap(), 50_000))),
        };
    }
    let req = match body {
        Some((t, bytes)) => b.header("content-type", t).body(HttpBody::from(bytes)),
        None => b.body(HttpBody::empty()),
    }
    .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let cookie = r
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .and_then(|kv| kv.strip_prefix(&format!("{COOKIE}=")))
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let json = if bytes.is_empty() {
        Json::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Json::Null)
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Answer {
        status,
        json,
        cookie,
        text,
    }
}

async fn sign_in(
    core: &Arc<Core>,
    user: &str,
    password: &str,
    code: Option<&str>,
    from: Option<&str>,
) -> Answer {
    let mut body = json!({ "user": user, "password": password });
    if let Some(c) = code {
        body["code"] = json!(c);
    }
    call(
        core,
        As::Nobody,
        from,
        "POST",
        "/session/sign-in",
        Some(body),
        &[],
    )
    .await
}

fn unbase32(s: &str) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => panic!("not base32: {s}"),
        };
        acc = ((acc << 5) | u32::from(v)) & 0xffff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn code_at(secret: &[u8], t: i64) -> String {
    format!("{:06}", access::totp(secret, t, 6).unwrap())
}

/// Sets up a person's second step through the API; its secret and recovery codes.
async fn set_up_second_step(core: &Arc<Core>, cookie: &str, id: &str) -> (Vec<u8>, Vec<String>) {
    let r = call(
        core,
        As::Cookie(cookie),
        None,
        "POST",
        &format!("/people/{id}/second-step"),
        Some(json!({ "current_password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let secret = unbase32(r.json["secret"].as_str().unwrap());
    let r = call(
        core,
        As::Cookie(cookie),
        None,
        "POST",
        &format!("/people/{id}/second-step/confirm"),
        Some(json!({ "code": code_at(&secret, now_ms()) })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let codes = r.json["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    (secret, codes)
}

fn file_holds(path: &std::path::Path, needle: &[u8]) -> bool {
    [
        path.to_path_buf(),
        PathBuf::from(format!("{}-wal", path.display())),
    ]
    .iter()
    .filter_map(|p| std::fs::read(p).ok())
    .any(|b| b.windows(needle.len()).any(|w| w == needle))
}

#[tokio::test]
async fn a_second_step_is_set_up_and_then_asked_for() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let start = format!("/people/{amy}/second-step");
    // Only with the current password.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &start,
        Some(json!({ "current_password": "not the password" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(r.json["error"]["field"], json!("/current_password"));
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &start,
        Some(json!({ "current_password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let secret = unbase32(r.json["secret"].as_str().unwrap());
    assert_eq!(secret.len(), access::SECRET_BYTES);
    let address = r.json["address"].as_str().unwrap();
    assert!(
        address.starts_with("otpauth://totp/HomeSM:amy%20%28Our%20home%29?secret=")
            && address.contains("&period=30"),
        "{address}"
    );
    // Nothing counts before the first code is confirmed.
    assert!(!lock(&c.model).people[&amy].second_step);
    assert_eq!(
        sign_in(c, "amy", PASSWORD, None, None).await.status,
        StatusCode::OK
    );
    let now = now_ms();
    let code = code_at(&secret, now);
    let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 500_000) % 1_000_000);
    let confirm = format!("/people/{amy}/second-step/confirm");
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &confirm,
        Some(json!({ "code": wrong })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/code"))
    );
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &confirm,
        Some(json!({ "code": code })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let recovery: Vec<String> = r.json["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(recovery.len(), access::RECOVERY_CODES);
    // The person says so, and the record of changes has it.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["second_step_set"], json!(true));
    let r = call(c, As::Cookie(&s), None, "GET", "/changes", None, &[]).await;
    let first = &r.json["entries"][0];
    assert_eq!(first["what"], json!("person.second_step_on"), "{first}");
    assert_eq!(first["subject"]["id"], json!(amy));
    assert_eq!(first["undo"], json!("not_possible"));
    // A copy of home.db alone does not give the secret or the codes away.
    let plain = recovery[0].replace('-', "");
    assert!(!file_holds(&h.dir.join("home.db"), &secret));
    assert!(!file_holds(&h.dir.join("home.db"), plain.as_bytes()));
    assert!(
        file_holds(&h.dir.join("secrets.db"), &secret),
        "secrets.db keeps it"
    );
    assert!(
        !file_holds(&h.dir.join("secrets.db"), plain.as_bytes()),
        "only the codes' hashes are kept"
    );
    // Signing in now asks for the code after the password.
    let r = sign_in(c, "amy", PASSWORD, None, None).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNAUTHORIZED, "second_step_needed")
    );
    assert_eq!(r.json["error"]["field"], json!("/code"));
    assert!(r.cookie.is_none());
    // The code that confirmed it was taken; the next step's is good.
    let r = sign_in(c, "amy", PASSWORD, Some(&code), None).await;
    assert_eq!((r.status, r.code()), (StatusCode::UNAUTHORIZED, "unauthorized"));
    assert_eq!(r.json["error"]["field"], json!("/code"));
    let r = sign_in(c, "amy", PASSWORD, Some(&code_at(&secret, now + 30_000)), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.cookie.is_some());
    // A recovery code signs in once.
    let r = sign_in(c, "amy", PASSWORD, Some(&recovery[3].to_uppercase()), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = sign_in(c, "amy", PASSWORD, Some(&recovery[3]), None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Wrong codes count as wrong passwords do: five, then a wait.
    for _ in 0..4 {
        let r = sign_in(c, "amy", PASSWORD, Some("zzzz-zzzz-zzzz"), None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = sign_in(c, "amy", PASSWORD, Some(&recovery[4]), None).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts")
    );
    // Setting it up again needs turning it off first.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &start,
        Some(json!({ "current_password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn an_administrator_turns_off_a_lost_second_step() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let (sa, sb) = (session(c, &amy), session(c, &bo));
    set_up_second_step(c, &sb, &bo).await;
    set_up_second_step(c, &sa, &amy).await;
    let off_bo = format!("/people/{bo}/second-step");
    // Not by someone else, not without the password, not with a token.
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "DELETE",
        &format!("/people/{amy}/second-step"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(c, As::Cookie(&sb), None, "DELETE", &off_bo, None, &[]).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/current_password"))
    );
    let tool = token(c, &amy, "tool", Rights::administrator());
    let r = call(c, As::Bearer(&tool), None, "DELETE", &off_bo, None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Amy turns Bo's off; he signs in with his password alone.
    assert_eq!(
        sign_in(c, "bo", PASSWORD, None, None).await.code(),
        "second_step_needed"
    );
    let r = call(c, As::Cookie(&sa), None, "DELETE", &off_bo, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(
        sign_in(c, "bo", PASSWORD, None, None).await.status,
        StatusCode::OK
    );
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes", None, &[]).await;
    let first = &r.json["entries"][0];
    assert_eq!(
        (
            first["what"].clone(),
            first["by"].clone(),
            first["subject"]["id"].clone()
        ),
        (json!("person.second_step_off"), json!(amy), json!(bo))
    );
    let bo2 = bo.clone();
    let kept: i64 =
        c.db.call(move |dbs| {
            dbs.secrets
                .query_row("SELECT count(*) FROM second_step WHERE person = ?1", [bo2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(kept, 0, "the secret is deleted");
    let r = call(c, As::Cookie(&sa), None, "DELETE", &off_bo, None, &[]).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "there is none to turn off");
    // The person turns off their own with their password.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        &format!("/people/{amy}/second-step"),
        Some(json!({ "current_password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(!lock(&c.model).people[&amy].second_step);
}

/// Wrong passwords for one user sent at once, each from a network of its
/// own, are counted one by one: five are tried, the others wait as they
/// would one after the other.
#[tokio::test]
async fn sign_ins_sent_at_once_are_counted_one_by_one() {
    let h = home().await;
    let c = &h.core;
    person(c, "amy", Rights::administrator()).await;
    let all = (0..20).map(|i| {
        let from = format!("relay:203.0.113.{i}");
        async move { sign_in(c, "amy", "a wrong password", None, Some(&from)).await }
    });
    let answers = futures_util::future::join_all(all).await;
    let of = |s: StatusCode| answers.iter().filter(|r| r.status == s).count();
    assert_eq!(
        (of(StatusCode::UNAUTHORIZED), of(StatusCode::TOO_MANY_REQUESTS)),
        (5, 15)
    );
    assert!(
        answers
            .iter()
            .filter(|r| r.status == StatusCode::TOO_MANY_REQUESTS)
            .all(|r| r.code() == "too_many_attempts" && r.json["error"]["retry_after_s"].as_i64() > Some(0))
    );
}

/// A flood of sign-ins from elsewhere fills the places of those from
/// elsewhere only: the household signs in, and changes a password, meanwhile.
#[tokio::test]
async fn a_flood_from_elsewhere_keeps_no_one_of_the_household_out() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let turn = c.passwords.turn(access::Asker::Person("u_other".into())).await;
    let waiting = |household: usize, away: usize| async move {
        for _ in 0..500 {
            if c.passwords.sizes() == (household, away) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{:?} wait, not {:?}", c.passwords.sizes(), (household, away));
    };
    let mut flood = tokio::task::JoinSet::new();
    for i in 0..access::WAITING_AWAY {
        let c = c.clone();
        flood.spawn(async move {
            let from = format!("relay:203.0.113.{i}");
            sign_in(&c, "eve", "a wrong password", None, Some(&from)).await
        });
    }
    waiting(0, access::WAITING_AWAY).await;
    // The places are taken: one more is told to come back, at once.
    let r = sign_in(c, "eve", "a wrong password", None, Some("tunnel:203.0.113.99")).await;
    assert_eq!(
        (r.status, r.code(), &r.json["error"]["retry_after_s"]),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_attempts",
            &json!(access::TURN_RETRY_S)
        )
    );
    let (c1, c2) = (c.clone(), c.clone());
    let near = tokio::spawn(async move { sign_in(&c1, "amy", PASSWORD, None, Some("192.168.1.20")).await });
    waiting(1, access::WAITING_AWAY).await;
    let path = format!("/people/{amy}");
    // Signed in, from away.
    let change = tokio::spawn(async move {
        call(
            &c2,
            As::Cookie(&s),
            Some("relay:203.0.113.1"),
            "PATCH",
            &path,
            Some(json!({ "password": "another long password", "current_password": PASSWORD })),
            &[],
        )
        .await
    });
    waiting(2, access::WAITING_AWAY).await;
    // A second one from the same address waits its turn out there, not here.
    let r = sign_in(c, "amy", PASSWORD, None, Some("192.168.1.20")).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    // Requests that go away give their places back.
    flood.shutdown().await;
    waiting(2, 0).await;
    drop(turn);
    let (near, change) = (near.await.unwrap(), change.await.unwrap());
    assert_eq!(near.status, StatusCode::OK, "{}", near.json);
    assert_eq!(change.status, StatusCode::OK, "{}", change.json);
    assert_eq!(c.passwords.sizes(), (0, 0));
}

/// A tool's token makes no credential, whatever its rights: one that only
/// sees would otherwise make itself an administrator's, and any would leave
/// one behind that outlives it.
#[tokio::test]
async fn a_tools_token_makes_no_credential() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sees = Rights {
        home: Right::See,
        ..Default::default()
    };
    let new_token = json!({ "name": "Display", "rights": { "home": "administer" } });
    let refused = [
        ("POST", "/tokens".to_owned(), new_token.clone()),
        (
            "POST",
            "/tokens/assistants".to_owned(),
            json!({ "name": "Claude", "level": "control" }),
        ),
        (
            "POST",
            format!("/people/{amy}/calendar-passwords"),
            json!({ "device": "iPad" }),
        ),
        (
            "POST",
            "/calendars/c_x/feed".to_owned(),
            json!({ "level": "full" }),
        ),
        (
            "POST",
            "/installation/homes/p_home/invitations".to_owned(),
            json!({ "name": "Eve" }),
        ),
        (
            "POST",
            "/people".to_owned(),
            json!({ "name": "Eve", "user": "eve", "password": PASSWORD, "rights": { "home": "administer" } }),
        ),
        (
            "PATCH",
            format!("/people/{amy}"),
            json!({ "password": "another long password", "current_password": PASSWORD }),
        ),
    ];
    let made = |c: &Core| (lock(&c.tokens).len(), lock(&c.model).people.len());
    for rights in [sees, Rights::administrator()] {
        let tool = token(c, &amy, "tool", rights.clone());
        let before = made(c);
        for (method, path, body) in &refused {
            let r = call(c, As::Bearer(&tool), None, method, path, Some(body.clone()), &[]).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{method} {path} with {:?}: {}",
                rights.home,
                r.json
            );
        }
        assert_eq!(made(c), before, "nothing was made");
    }
    // Her password is as it was, and a signed-in browser makes the token.
    let r = sign_in(c, "amy", PASSWORD, None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&r.cookie.unwrap()),
        None,
        "POST",
        "/tokens",
        Some(new_token),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

#[tokio::test]
async fn sign_ins_count_networks_and_keep_a_user_through_a_flood() {
    let h = home().await;
    let c = &h.core;
    person(c, "amy", Rights::administrator()).await;
    // Made-up names from five addresses of one IPv6 /64: any other address
    // of it waits, even with amy's right password; the next /64 does not.
    for i in 1..=5 {
        let from = format!("2001:db8:5:6::{i}");
        let r = sign_in(c, &format!("guess{i}"), "wrong", None, Some(&from)).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNAUTHORIZED, "unauthorized"),
            "as for a wrong password"
        );
    }
    let r = sign_in(c, "amy", PASSWORD, None, Some("2001:db8:5:6:ffff::1")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts")
    );
    assert!(r.json["error"]["retry_after_s"].as_i64().is_some_and(|s| s > 0));
    let r = sign_in(c, "amy", PASSWORD, None, Some("2001:db8:5:7::1")).await;
    assert_eq!(r.status, StatusCode::OK, "the next /64 signs in: {}", r.json);
    // The history names no user name the installation does not have.
    let failed: Vec<String> = lock(&c.history)
        .recent_activity()
        .map(|a| a.json().to_string())
        .filter(|a| a.contains("failed"))
        .collect();
    assert_eq!(failed.len(), 5, "{failed:?}");
    assert!(failed.iter().all(|a| !a.contains("guess")), "{failed:?}");
    // An IPv4 address and the same address mapped into IPv6 count together.
    for i in 0..5 {
        let from = if i % 2 == 0 {
            "::ffff:203.0.113.7"
        } else {
            "203.0.113.7"
        };
        let r = sign_in(c, &format!("other{i}"), "wrong", None, Some(from)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = sign_in(c, "amy", PASSWORD, None, Some("203.0.113.7")).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // Five wrong passwords for amy from five networks, then a flood: 5,000
    // failures from 5,000 other networks, each with a made-up name, as the
    // sign-in counts them.
    for i in 1..=5 {
        let r = sign_in(c, "amy", "wrong", None, Some(&format!("2001:db8:7:{i}::1"))).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    {
        let mut a = lock(&c.attempts);
        let now = now_ms();
        for i in 0..5000u32 {
            let from: IpAddr = format!("2001:db8:8:{i:x}::1").parse().unwrap();
            a.failed(
                &attempt_keys(&format!("flood{i}"), false, access::Origin::relayed(from)),
                now,
            );
        }
        let [users, unknown, networks, everyone] = a.sizes();
        assert_eq!(users, 1, "amy alone");
        assert!(unknown <= access::MAX_UNKNOWN_NAMES, "{unknown}");
        assert!(networks <= access::MAX_NETWORKS, "{networks}");
        assert_eq!(everyone, 0);
    }
    // amy still waits, from a network never seen.
    let r = sign_in(c, "amy", PASSWORD, None, Some("2001:db8:9::1")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
        "{}",
        r.json
    );
    assert!(r.cookie.is_none());
}

fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

async fn helper(c: &Arc<Core>, admin: &str, name: &str) -> String {
    let r = call(
        c,
        As::Cookie(admin),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": name, "place": "p_hall" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

fn switch_on() -> Json {
    json!({ "part": "main", "capability": "onoff", "command": "turn_on" })
}

#[tokio::test]
async fn outside_the_hours_nothing_is_let_in() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let lamp = helper(c, &sa, "Lamp").await;
    let tz = crate::core::lock(&c.model).meta.tz.clone();
    let today = tz.local_day(now_ms());
    let later = Rights {
        home: Right::Control,
        valid: Some(Validity {
            from: Some(date(today + 1)),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mia = person(c, "mia", later.clone()).await;
    let sm = session(c, &mia);
    let tool = token(
        c,
        &mia,
        "tool",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    );
    let opens = json!(format_rfc3339(tz.at_day_time(today + 1, 0)));
    // The password first: a wrong one says only that.
    assert_eq!(
        sign_in(c, "mia", "not the password", None, None).await.code(),
        "unauthorized"
    );
    let r = sign_in(c, "mia", PASSWORD, None, None).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::FORBIDDEN, "outside_hours"),
        "{}",
        r.json
    );
    assert_eq!(r.json["error"]["opens"], opens);
    assert!(r.cookie.is_none());
    // Her session and her token are refused, with when they open.
    let r = call(c, As::Cookie(&sm), None, "GET", "/session", None, &[]).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "outside_hours"));
    assert_eq!(r.json["error"]["opens"], opens);
    let r = call(c, As::Bearer(&tool), None, "GET", "/devices", None, &[]).await;
    assert_eq!(r.code(), "outside_hours");
    let r = call(
        c,
        As::Cookie(&sm),
        None,
        "POST",
        &format!("/devices/{lamp}/command"),
        Some(switch_on()),
        &[],
    )
    .await;
    assert_eq!(r.code(), "outside_hours");
    // The command path itself refuses rights outside their hours.
    let who = Who {
        person: Some(mia.clone()),
        rights: later,
        home: None,
        ignores_quiet_hours: false,
        by_hand: false,
        words: Vec::new(),
    };
    let e = commands::command(
        c,
        &who,
        &lamp,
        "main",
        "onoff",
        "turn_on",
        &Map::new(),
        1000,
        person_cause("u_test"),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "outside_hours");
    // The rules of the home are not a person's: they go on.
    assert!(
        commands::command(
            c,
            &Who::system(),
            &lamp,
            "main",
            "onoff",
            "turn_on",
            &Map::new(),
            1000,
            person_cause("u_test"),
            None
        )
        .await
        .is_ok()
    );
    // From today the same session, token and command are let in.
    let now_too = json!({ "rights": { "home": "control", "valid": { "from": date(today) } } });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{mia}"),
        Some(now_too),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        call(c, As::Cookie(&sm), None, "GET", "/session", None, &[])
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        call(c, As::Bearer(&tool), None, "GET", "/devices", None, &[])
            .await
            .status,
        StatusCode::OK
    );
    let r = call(
        c,
        As::Cookie(&sm),
        None,
        "POST",
        &format!("/devices/{lamp}/command"),
        Some(switch_on()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    assert_eq!(
        sign_in(c, "mia", PASSWORD, None, None).await.status,
        StatusCode::OK
    );
    // Hours are checked as they are saved, with their place.
    let bad = json!({ "rights": { "home": "control", "valid": { "weekly": [{ "days": ["tue"], "from": "09:00", "to": "09:00" }] } } });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{mia}"),
        Some(bad),
        &[],
    )
    .await;
    assert_eq!(
        r.json["error"]["field"],
        json!("/rights/valid/weekly/0/to"),
        "{}",
        r.json
    );
    // The home keeps an administrator at all hours.
    let mut hours = Rights::administrator();
    hours.valid = Some(Validity {
        weekly: vec![Period {
            days: vec!["mon".into()],
            from: "09:00".into(),
            to: "12:00".into(),
        }],
        ..Default::default()
    });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "rights": hours })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // A token has no hours of its own: it follows its person's.
    let r = call(
        c,
        As::Cookie(&sm),
        None,
        "POST",
        "/tokens",
        Some(json!({ "name": "Display", "rights": { "home": "see", "valid": { "from": date(today) } } })),
        &[],
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/rights"), "{}", r.json);
}

#[tokio::test]
async fn the_home_network_only() {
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
    let away = Some("203.0.113.9");
    let local = Some("192.168.1.20");
    for from in [
        "192.168.1.20",
        "10.0.0.7",
        "fe80::1",
        "fd00::5",
        "127.0.0.1",
        "::ffff:192.168.1.20",
    ] {
        let r = sign_in(c, "leo", PASSWORD, None, Some(from)).await;
        assert_eq!(r.status, StatusCode::OK, "{from}: {}", r.json);
    }
    for from in ["203.0.113.9", "100.101.102.103", "2001:db8::9"] {
        let r = sign_in(c, "leo", PASSWORD, None, Some(from)).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::FORBIDDEN, "home_network_only"),
            "{from}"
        );
    }
    // A wrong password from away says only that it is wrong.
    assert_eq!(
        sign_in(c, "leo", "not the password", None, away).await.code(),
        "unauthorized"
    );
    // Headers that name another address are not believed.
    let named = [
        ("x-forwarded-for", "192.168.1.20"),
        ("forwarded", "for=192.168.1.20"),
        ("x-real-ip", "192.168.1.20"),
    ];
    let body = json!({ "user": "leo", "password": PASSWORD });
    let r = call(
        c,
        As::Nobody,
        away,
        "POST",
        "/session/sign-in",
        Some(body),
        &named,
    )
    .await;
    assert_eq!(r.code(), "home_network_only");
    let r = call(c, As::Cookie(&sl), away, "GET", "/session", None, &named).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "home_network_only"));
    let r = call(
        c,
        As::Cookie(&sl),
        local,
        "GET",
        "/session",
        None,
        &[("x-forwarded-for", "203.0.113.9")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "from home, whatever a header says");
    // A request without an address of its own is not from home.
    assert_eq!(
        call(c, As::Cookie(&sl), None, "GET", "/session", None, &[])
            .await
            .code(),
        "home_network_only"
    );
    // Others are not limited.
    assert_eq!(
        call(c, As::Cookie(&sa), away, "GET", "/session", None, &[])
            .await
            .status,
        StatusCode::OK
    );
    // Nor is the AI assistant's connection: refused from away, Tailscale too.
    let r = call(
        c,
        As::Cookie(&sl),
        local,
        "POST",
        "/tokens/assistants",
        Some(json!({ "name": "Claude", "level": "see" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    let mut hs = HeaderMap::new();
    hs.insert(header::AUTHORIZATION, format!("Bearer {secret}").parse().unwrap());
    for (from, refused) in [
        ("203.0.113.9", true),
        ("100.64.1.2", true),
        ("192.168.1.20", false),
    ] {
        let r = crate::mcp::handle(
            c,
            &hs,
            bytes::Bytes::from_static(b"{}"),
            crate::mcp::Via::Listener(Some(from.parse().unwrap())),
        )
        .await;
        assert_eq!(r.status() == StatusCode::FORBIDDEN, refused, "{from}");
        if refused {
            let b = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
            let j: Json = serde_json::from_slice(&b).unwrap();
            assert_eq!(j["error"]["data"]["code"], json!("home_network_only"), "{j}");
        }
    }
}

#[tokio::test]
async fn single_devices_on_the_command_path() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let (lamp, fan) = (helper(c, &sa, "Lamp").await, helper(c, &sa, "Fan").await);
    let mut devices = BTreeMap::new();
    devices.insert(lamp.clone(), Right::Control);
    let zoe = person(
        c,
        "zoe",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    let sz = session(c, &zoe);
    let r = call(
        c,
        As::Cookie(&sz),
        None,
        "POST",
        &format!("/devices/{lamp}/command"),
        Some(switch_on()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sz),
        None,
        "POST",
        &format!("/devices/{fan}/command"),
        Some(switch_on()),
        &[],
    )
    .await;
    assert!(
        r.status == StatusCode::NOT_FOUND || r.status == StatusCode::FORBIDDEN,
        "{}",
        r.json
    );
    let r = call(c, As::Cookie(&sz), None, "GET", "/devices", None, &[]).await;
    let seen: Vec<&str> = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(seen, vec![lamp.as_str()], "she sees only her device");
    // The command path decides by the device's own right, wider than the room's.
    let rights = |place: Right, device: Right| {
        let mut r = Rights::default();
        r.places.insert("p_hall".into(), place);
        r.devices.insert(lamp.clone(), device);
        Who {
            person: Some(zoe.clone()),
            rights: r,
            home: None,
            ignores_quiet_hours: false,
            by_hand: false,
            words: Vec::new(),
        }
    };
    let go = |who: Who, d: String| {
        let c = c.clone();
        async move {
            commands::command(
                &c,
                &who,
                &d,
                "main",
                "onoff",
                "turn_on",
                &Map::new(),
                1000,
                person_cause("u_test"),
                None,
            )
            .await
        }
    };
    assert!(go(rights(Right::See, Right::Control), lamp.clone()).await.is_ok());
    assert_eq!(
        go(rights(Right::See, Right::Control), fan.clone())
            .await
            .unwrap_err()
            .code,
        "forbidden"
    );
    assert_eq!(
        go(rights(Right::None, Right::See), lamp.clone())
            .await
            .unwrap_err()
            .code,
        "forbidden"
    );
    assert!(
        go(rights(Right::Control, Right::See), lamp.clone()).await.is_ok(),
        "the widest wins"
    );
    // At most 500 devices are given one by one.
    let many: BTreeMap<String, Right> = (0..=crate::model::MAX_DEVICE_RIGHTS)
        .map(|i| (format!("d_x{i}"), Right::See))
        .collect();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{zoe}"),
        Some(json!({ "rights": { "home": "none", "devices": many } })),
        &[],
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/rights/devices"), "{}", r.json);
}

/// An event connection to a core served on a port of its own, with a session cookie.
pub(crate) async fn events(
    c: &Arc<Core>,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    try_events(c, cookie).await.unwrap()
}

/// An event connection of the session `cookie` on core `c`, or how the
/// core refused it.
async fn try_events(
    c: &Arc<Core>,
    cookie: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, tokio_tungstenite::tungstenite::Error>
{
    let app = Router::new()
        .route("/ws/v1/events", get(crate::ws::events))
        .with_state(c.clone());
    try_events_of(app, cookie).await
}

/// [`try_events`] of a core served as `app`.
async fn try_events_of(
    app: Router,
    cookie: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, tokio_tungstenite::tungstenite::Error>
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("cookie", format!("{COOKIE}={cookie}").parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    Ok(tokio_tungstenite::client_async(req, stream).await?.0)
}

/// A person's event connections are counted by the core they are open on
/// (`ws::MAX_CONNECTIONS`): two cores in one program each take their own
/// full count of the same person's, and each refuses the one past it.
#[tokio::test]
async fn two_cores_each_take_their_own_full_count_of_event_connections() {
    let (one, two) = (home().await, home().await);
    let mut held = Vec::new();
    for h in [&one, &two] {
        let c = &h.core;
        let amy = person(c, "amy", Rights::administrator()).await;
        let s = session(c, &amy);
        for i in 0..crate::ws::MAX_CONNECTIONS {
            let mut ws = try_events(c, &s)
                .await
                .unwrap_or_else(|e| panic!("connection {i}: {e}"));
            // Answered: open, and counted.
            ws.send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
                .await
                .unwrap();
            assert_eq!(next_json(&mut ws).await, json!({ "type": "pong" }));
            held.push(ws);
        }
        match try_events(c, &s).await {
            Err(e) => assert!(e.to_string().contains("429"), "{e}"),
            Ok(_) => panic!("a connection past the count was let in"),
        }
    }
    assert_eq!(held.len(), 2 * crate::ws::MAX_CONNECTIONS);
}

pub(crate) async fn next_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Json {
    loop {
        // Long enough for a message timed seconds ahead (the end of hours).
        let m = tokio::time::timeout(std::time::Duration::from_secs(12), ws.next())
            .await
            .expect("an answer in time")
            .expect("the connection is open")
            .unwrap();
        if let WsMessage::Text(t) = m {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

/// The event connection reads what a client sends with a read buffer of
/// its own (`ws::READ_BUFFER`, 4 KiB, not tungstenite's 128 KiB, which it
/// zeroed at each wake): a frame many times its size, up to the largest a
/// client may send, is read whole in several reads and answered, the
/// frames after it too; one past the largest ends the connection.
#[tokio::test]
async fn the_event_connection_reads_a_frame_many_times_its_read_buffer_whole() {
    const { assert!(crate::ws::READ_BUFFER * 8 <= crate::ws::MAX_FRAME) };
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let mut ws = events(c, &s).await;
    // A ping padded to the largest frame, its bytes all of the frame's.
    let ping = |bytes: usize| {
        let mut v = json!({ "op": "ping", "pad": "" });
        let pad = bytes - v.to_string().len();
        v["pad"] = json!("x".repeat(pad));
        let text = v.to_string();
        assert_eq!(text.len(), bytes);
        WsMessage::Text(text.into())
    };
    for bytes in [
        crate::ws::MAX_FRAME,
        crate::ws::READ_BUFFER + 1,
        3 * crate::ws::READ_BUFFER,
    ] {
        ws.send(ping(bytes)).await.unwrap();
        assert_eq!(next_json(&mut ws).await, json!({ "type": "pong" }), "{bytes} B");
    }
    ws.send(WsMessage::Text(
        json!({ "op": "sub", "topics": ["system"] }).to_string().into(),
    ))
    .await
    .unwrap();
    let v = next_json(&mut ws).await;
    assert_eq!(
        (v["type"].as_str(), v["topic"].as_str()),
        (Some("state"), Some("system")),
        "{v}"
    );
    // One byte past the largest: the connection ends.
    ws.send(ping(crate::ws::MAX_FRAME + 1)).await.unwrap();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => return true,
                Some(Ok(WsMessage::Text(t))) => panic!("answered: {t}"),
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert_eq!(ended, Ok(true), "a frame past the largest ends the connection");
}

/// Readings that follow each other closely reach a page in fewer frames
/// than changes, each once and in the order they came
/// (docs/contracts/api.md, "The event connection").
#[tokio::test]
async fn readings_that_follow_closely_join_on_a_connection() {
    use homesm_protocol as proto;

    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let plug = proto::Device::new(
        "plug",
        vec![proto::Identifier::new("mac", "plug")],
        proto::Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![proto::PartCapability::new("temperature_measurement")],
        )],
    );
    c.module_devices("sim", vec![plug], false);
    let mut ws = events(c, &sa).await;
    ws.send(WsMessage::Text(
        json!({ "op": "sub", "topics": ["values:all"] })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let state = next_json(&mut ws).await;
    assert_eq!(
        (&state["type"], &state["topic"]),
        (&json!("state"), &json!("values:all"))
    );
    for t in 1..=6 {
        let warmer = homesm_base::Data::Number(f64::from(t));
        c.module_readings(
            "sim",
            vec![proto::Reading::new(
                "plug",
                "main",
                "temperature_measurement",
                "temperature",
                warmer,
            )],
        );
    }
    let (mut frames, mut seen) = (0, Vec::new());
    while seen.len() < 6 {
        let m = next_json(&mut ws).await;
        assert_eq!(
            (&m["type"], &m["topic"]),
            (&json!("changed"), &json!("values:all"))
        );
        frames += 1;
        seen.extend(
            m["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|r| r["data"].as_f64()),
        );
    }
    assert_eq!(seen, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    assert!(frames < 6, "{frames} frames for 6 changes");
}

fn controls() -> Rights {
    Rights {
        home: Right::Control,
        ..Default::default()
    }
}

/// Gives `person` the right to control in hours that end within `ahead`
/// seconds from now (59 at most), and says when. The home gets a zone whose
/// local clock reaches a whole minute at that instant, as hours end at whole
/// minutes, so that a test waits seconds and not a minute.
fn hours_end_in(c: &Core, person: &str, ahead: i64) -> i64 {
    let now = now_ms();
    let end = (now / 1000 + ahead) * 1000;
    let off = (60 - (end / 1000) % 60) % 60;
    let tz = TimeZone::from_posix(&format!("TST-0:00:{off:02}")).unwrap();
    let (local, last) = (tz.civil(now), tz.civil(end));
    let to = if last.hour == 0 && last.minute == 0 {
        "24:00".to_owned()
    } else {
        format!("{:02}:{:02}", last.hour, last.minute)
    };
    let rights = Rights {
        valid: Some(Validity {
            weekly: vec![Period {
                days: ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
                    .map(String::from)
                    .to_vec(),
                from: format!("{:02}:{:02}", local.hour, local.minute),
                to,
            }],
            ..Default::default()
        }),
        ..controls()
    };
    let mut m = lock(&c.model);
    m.meta.tz = tz;
    let p = m.people.get_mut(person).unwrap();
    p.rights = rights.clone();
    p.own = rights;
    end
}

/// What ends a person's use of the home after they were judged and before
/// their connection is open is not missed: the connection ends as it opens,
/// not at the next change or a day later.
#[tokio::test]
async fn what_ends_a_persons_use_while_the_connection_opens_closes_it() {
    /// An event connection that opens `wait` after its person was judged:
    /// `before` runs just before that, `meanwhile` in between.
    async fn opened_late(
        c: &Arc<Core>,
        cookie: &str,
        before: fn(&Core),
        wait: std::time::Duration,
        meanwhile: fn(&Core),
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let core = c.clone();
        let app = Router::new()
            .route("/ws/v1/events", get(crate::ws::events))
            .layer(axum::middleware::from_fn(
                move |r: axum::extract::Request, next: axum::middleware::Next| {
                    let core = core.clone();
                    async move {
                        before(&core);
                        let answer = next.run(r).await;
                        meanwhile(&core);
                        // The connection opens once this answer has gone out.
                        tokio::time::sleep(wait).await;
                        answer
                    }
                },
            ))
            .with_state(c.clone());
        try_events_of(app, cookie).await.unwrap()
    }
    let h = home().await;
    let c = &h.core;
    let mia = person(c, "mia", controls()).await;
    let s = session(c, &mia);

    let (none, at_once) = (|_: &Core| {}, std::time::Duration::ZERO);
    let signed_out = |c: &Core| {
        lock(&c.tokens).clear();
        c.access_changed();
    };
    let ends = |c: &Core| {
        hours_end_in(c, "u_mia", 2);
    };
    // Her hours end.
    let mut ws = opened_late(c, &s, ends, std::time::Duration::from_secs(2), none).await;
    let m = next_json(&mut ws).await;
    assert_eq!(
        (m["type"].clone(), m["error"]["code"].clone()),
        (json!("refused"), json!("outside_hours"))
    );
    // She is signed out.
    {
        let mut m = lock(&c.model);
        let p = m.people.get_mut(&mia).unwrap();
        p.rights = controls();
        p.own = controls();
    }
    let mut ws = opened_late(c, &s, none, at_once, signed_out).await;
    let m = next_json(&mut ws).await;
    assert_eq!(
        (m["type"].clone(), m["error"]["code"].clone()),
        (json!("refused"), json!("unauthorized"))
    );
}

#[tokio::test]
async fn the_end_of_the_hours_closes_the_event_connection() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    // Mia and her session first: a password's hash takes its time on a busy
    // machine, and hours that ended already would refuse the connection.
    let mia = person(c, "mia", controls()).await;
    let sm = session(c, &mia);
    let end = hours_end_in(c, &mia, 8);
    let mut ws = events(c, &sm).await;
    ws.send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], json!("pong"));
    // At the end of her hours she is told why, and the connection closes.
    let m = next_json(&mut ws).await;
    assert_eq!(m["type"], json!("refused"), "{m}");
    assert_eq!(m["error"]["code"], json!("outside_hours"));
    assert!(now_ms() >= end, "not before the end");
    assert!(now_ms() < end + 2000, "at the end");
    assert!(m["error"]["opens"].is_string(), "the same hours tomorrow: {m}");
    let closed = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
        .await
        .unwrap();
    assert!(
        matches!(closed, None | Some(Ok(WsMessage::Close(_))) | Some(Err(_))),
        "{closed:?}"
    );

    // A change of her rights closes another connection at once.
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let mut ws = events(c, &sb).await;
    let today = lock(&c.model).meta.tz.local_day(now_ms());
    let later = json!({ "rights": { "home": "control", "valid": { "from": date(today + 2) } } });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{bo}"),
        Some(later),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let m = next_json(&mut ws).await;
    assert_eq!(
        (m["type"].clone(), m["error"]["code"].clone()),
        (json!("refused"), json!("outside_hours"))
    );
    // And signing out ends one too.
    let mut ws = events(c, &sa).await;
    let r = call(c, As::Cookie(&sa), None, "POST", "/session/sign-out", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let m = next_json(&mut ws).await;
    assert_eq!(
        (m["type"].clone(), m["error"]["code"].clone()),
        (json!("refused"), json!("unauthorized"))
    );
}

#[tokio::test]
async fn the_machines_connections_need_configure() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let ben = person(
        c,
        "ben",
        Rights {
            home: Right::Configure,
            ..Default::default()
        },
    )
    .await;
    let eva = person(
        c,
        "eva",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    for (who, want) in [
        (&amy, StatusCode::OK),
        (&ben, StatusCode::OK),
        (&eva, StatusCode::FORBIDDEN),
    ] {
        let s = session(c, who);
        let r = call(c, As::Cookie(&s), None, "GET", "/system/interfaces", None, &[]).await;
        assert_eq!(r.status, want, "{who}: {}", r.json);
        if want == StatusCode::OK {
            assert!(r.json.is_array(), "{}", r.json);
        } else {
            assert_eq!(r.code(), "forbidden");
        }
    }
    let r = call(c, As::Nobody, None, "GET", "/system/interfaces", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(c, As::Nobody, None, "GET", "/system", None, &[]).await;
    assert!(
        r.json.get("interfaces").is_none() && r.json["machine"].get("mac").is_none(),
        "the public answer has none of it"
    );
}

/// The maps' routes are a signed-in person's; a tile's address names the
/// installation's source, and the search can be turned off. Nothing here
/// reaches a map service: every answer comes before a fetch.
#[tokio::test]
async fn the_maps_routes() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Nobody,
        None,
        "GET",
        "/maps/tiles/openfreemap/0/0/0",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(c, As::Nobody, None, "GET", "/maps/search?q=x", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(c, As::Cookie(&s), None, "GET", "/system", None, &[]).await;
    assert_eq!(
        r.json["maps"],
        json!({ "source": "openfreemap", "search": true, "radar": "auto" })
    );
    // The rain radar: a signed-in person's; a home without a place has none.
    let r = call(c, As::Nobody, None, "GET", "/maps/radar", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(c, As::Cookie(&s), None, "GET", "/maps/radar", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["none"], "no_place", "{}", r.json);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/maps/tiles/openstreetmap/0/0/0",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/maps/tiles/elsewhere/0/0/0",
        None,
        &[],
    )
    .await;
    assert_eq!(r.code(), "invalid");
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/maps/tiles/openfreemap/15/0/0",
        None,
        &[],
    )
    .await;
    assert_eq!(r.code(), "invalid", "zoom 14 at most");
    let body = json!({ "maps": { "source": "openstreetmap", "search": false, "radar": "off" } });
    let r = call(c, As::Cookie(&s), None, "PATCH", "/system", Some(body), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["maps"],
        json!({ "source": "openstreetmap", "search": false, "radar": "off" })
    );
    let r = call(c, As::Cookie(&s), None, "GET", "/maps/radar", None, &[]).await;
    assert_eq!(r.json, json!({ "setting": "off", "none": "off" }));
    let body = json!({ "maps": { "radar": "rainviewer" } });
    let r = call(c, As::Cookie(&s), None, "PATCH", "/system", Some(body), &[]).await;
    assert_eq!(r.code(), "invalid", "not a source");
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/maps/tiles/openfreemap/0/0/0",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    let r = call(c, As::Cookie(&s), None, "GET", "/maps/search?q=x", None, &[]).await;
    assert_eq!(r.code(), "forbidden", "the search is off");
    let bad = json!({ "maps": { "source": "google" } });
    let r = call(c, As::Cookie(&s), None, "PATCH", "/system", Some(bad), &[]).await;
    assert_eq!(r.code(), "invalid");
}

/// The first run's weather needs the home's place and a name; given both,
/// the home is set up and the weather is added after the answer (in safe
/// mode, as here, no module starts, so the module stays off).
#[tokio::test]
async fn the_first_run_asks_the_weather_with_a_place() {
    let dir = std::env::temp_dir().join(format!("homesm-first-{}", homesm_base::ids::random(8)));
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: true,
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
    let h = Home { core, dir };
    let c = &h.core;
    let body = |extra: Json| {
        let mut b = json!({
            "home_name": "Our home",
            "time_zone": "Europe/London",
            "person": { "name": "Amy", "user": "amy", "password": PASSWORD },
        });
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    };
    let place = json!({ "latitude": 51.5114, "longitude": -0.134 });
    let r = call(
        c,
        As::Nobody,
        None,
        "POST",
        "/system/setup",
        Some(body(json!({ "weather": { "name": "Weather" } }))),
        &[],
    )
    .await;
    assert_eq!(r.code(), "invalid", "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/weather");
    let r = call(
        c,
        As::Nobody,
        None,
        "POST",
        "/system/setup",
        Some(body(json!({ "location": place, "weather": { "name": " " } }))),
        &[],
    )
    .await;
    assert_eq!(r.code(), "invalid", "{}", r.json);
    let r = call(
        c,
        As::Nobody,
        None,
        "POST",
        "/system/setup",
        Some(body(
            json!({ "location": place, "weather": { "name": "Weather" } }),
        )),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(lock(&c.model).meta.setup_done);
}

/// The language of the first run is the home's, also once the core started
/// again: what is said to someone who chose none is said in it.
#[tokio::test]
async fn the_homes_language_and_a_persons_region_are_kept_over_a_start() {
    let dir = std::env::temp_dir().join(format!("homesm-language-{}", homesm_base::ids::random(8)));
    let open = || {
        Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: dir.join("run"),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: std::env::current_exe().unwrap(),
            safe_mode: true,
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
    };
    let h = Home {
        core: open().await.unwrap(),
        dir: dir.clone(),
    };
    let b = json!({
        "home_name": "Our home", "time_zone": "Europe/London", "language": "fr",
        "person": { "name": "Amy", "user": "amy", "password": PASSWORD },
    });
    let r = call(&h.core, As::Nobody, None, "POST", "/system/setup", Some(b), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(lock(&h.core.model).meta.language.as_deref(), Some("fr"));
    let amy = lock(&h.core.model).people.keys().next().unwrap().clone();
    let sa = session(&h.core, &amy);
    let b = json!({ "country": "GB", "clock": "h12" });
    let r = call(&h.core, As::Cookie(&sa), None, "PUT", "/region", Some(b), &[]).await;
    assert_eq!(
        r.json,
        json!({ "country": "GB", "clock": "h12" }),
        "the language the home was set up in is the home's, and nobody's choice"
    );
    assert_eq!(lock(&h.core.model).language_of(&amy), "fr");
    let again = open().await.unwrap();
    let m = lock(&again.model);
    assert_eq!(m.meta.language.as_deref(), Some("fr"));
    assert_eq!(json!(m.people[&amy].region), r.json);
    assert_eq!(m.language_of(&amy), "fr");
}

/// A module's set-up conversation is told the address of the person's
/// device only when it came straight from the home network.
#[test]
fn the_device_in_the_persons_hand() {
    let at = |s: &str| client_address(Some(s.parse().unwrap()));
    assert_eq!(at("192.168.1.84").as_deref(), Some("192.168.1.84"));
    assert_eq!(at("::ffff:10.0.0.7").as_deref(), Some("10.0.0.7"));
    assert_eq!(
        at("fe80::1c2b:3aff:fe4d:5e6f").as_deref(),
        Some("fe80::1c2b:3aff:fe4d:5e6f")
    );
    // Tailscale, the internet, this machine (the relay's tunnel), no address.
    assert_eq!(at("100.64.0.38"), None);
    assert_eq!(at("fd7a:115c:a1e0::5"), None);
    assert_eq!(at("203.0.113.9"), None);
    assert_eq!(at("127.0.0.1"), None);
    assert_eq!(at("::1"), None);
    assert_eq!(client_address(None), None);
}

/// Where a new device goes (docs/contracts/api.md): in a home without rooms
/// to the whole home, a phone nowhere; a room named later takes the devices
/// that suggest it; once the home has rooms a thing waits among the new
/// devices while a service still goes to the whole home.
#[tokio::test]
async fn where_a_new_device_goes() {
    use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability};
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(c, As::Cookie(&sa), None, "DELETE", "/places/p_hall", None, &[]).await;
    assert!(r.status.is_success(), "{}", r.json);
    let device = |id: &str, kind: &str| {
        Device::new(
            id,
            vec![Identifier::new("vendor", id)],
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new("onoff")])],
        )
        .kind(kind)
    };
    let seen = |mdev: &str| {
        let m = lock(&c.model);
        let id = m.device_id_for("test", mdev).cloned().unwrap();
        m.devices[&id].json()
    };
    c.module_devices(
        "test",
        vec![
            device("lamp", "light"),
            device("kitchen_lamp", "light").suggested_room("Kitchen"),
            device("phone", "phone"),
            device("weather", "weather").service(true),
        ],
        true,
    );
    assert_eq!(seen("lamp")["place"], "p_home", "no rooms: the whole home");
    let kitchen_lamp = seen("kitchen_lamp");
    assert_eq!(kitchen_lamp["place"], "p_home");
    assert_eq!(kitchen_lamp["suggested_room"], "Kitchen", "kept while in no room");
    assert!(
        seen("phone").get("place").is_none(),
        "a phone waits to be someone's"
    );
    assert_eq!(seen("weather")["service"], true);
    // The first room, named as the lamp suggests, takes it; the other stays.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/places",
        Some(json!({ "name": "Kitchen", "type": "room", "parent": "p_home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let kitchen = r.json["id"].as_str().unwrap().to_owned();
    let kitchen_lamp = seen("kitchen_lamp");
    assert_eq!(kitchen_lamp["place"], kitchen.as_str());
    assert!(kitchen_lamp.get("suggested_room").is_none(), "{kitchen_lamp}");
    assert_eq!(seen("lamp")["place"], "p_home");
    // With rooms, a thing waits for one; a service is the whole home's.
    c.module_devices(
        "test",
        vec![
            device("plug", "plug"),
            device("prices", "energy_prices").service(true),
        ],
        false,
    );
    assert!(
        seen("plug").get("place").is_none(),
        "it waits among the new devices"
    );
    assert_eq!(seen("prices")["place"], "p_home");
}

/// A command behind a feature (a blind's `set_tilt` needs `tilt`) is
/// refused for a part without it, and a room's command leaves such a part
/// out.
#[tokio::test]
async fn a_command_behind_a_feature_needs_it() {
    use homesm_protocol as proto;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let blind = |id: &str, features: &[&str]| {
        proto::Device::new(
            id,
            vec![proto::Identifier::new("mac", id)],
            proto::Availability::Online,
            vec![proto::Part::new(
                "main",
                vec![proto::PartCapability::new("window_covering").with_features(features)],
            )],
        )
        .kind("blind")
    };
    c.module_devices(
        "zigbee",
        vec![
            blind("tilts", &["position", "tilt"]),
            blind("flat", &["position"]),
        ],
        false,
    );
    let id = |x: &str| lock(&c.model).device_id_for("zigbee", x).cloned().unwrap();
    let (tilts, flat) = (id("tilts"), id("flat"));
    for d in [&tilts, &flat] {
        if let Some(d) = lock(&c.model).devices.get_mut(d) {
            d.place = Some("p_hall".into());
        }
    }
    let tilt =
        json!({"part": "main", "capability": "window_covering", "command": "set_tilt", "args": {"tilt": 50}});
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/devices/{flat}/command"),
        Some(tilt.clone()),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_command"),
        "{}",
        r.json
    );
    assert!(
        r.json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("feature tilt"),
        "{}",
        r.json
    );
    assert!(
        lock(&c.ops)
            .iter()
            .all(|o| o.device.as_deref() != Some(flat.as_str())),
        "nothing was sent"
    );
    // The one that tilts gets past the checks (its module is not running
    // here); so does a command that needs no feature.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/devices/{tilts}/command"),
        Some(tilt),
        &[],
    )
    .await;
    assert_eq!(r.code(), "module_unavailable", "{}", r.json);
    let close = json!({"part": "main", "capability": "window_covering", "command": "close"});
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/devices/{flat}/command"),
        Some(close),
        &[],
    )
    .await;
    assert_eq!(r.code(), "module_unavailable", "{}", r.json);
    // The hall's blinds: only the one that tilts is sent the tilt.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/places/p_hall/command",
        Some(json!({"kind": "blind", "capability": "window_covering", "command": "set_tilt", "args": {"tilt": 20}})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let parts: Vec<&str> = r.json["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["device"].as_str())
        .collect();
    assert_eq!(parts, vec![tilts.as_str()], "{}", r.json);
}

/// A JSON body past what a request may carry ([`crate::MAX_BODY`], 1 MiB) is
/// `413 too_large` in the API's shape as the program serves it, a required
/// one and one that may be left out alike (running a document, a
/// webhook's), and so is one past what its route takes: 64 KiB for a
/// webhook, 16 KiB for what is sent before any sign-in.
#[tokio::test]
async fn a_json_body_past_the_limit_is_too_large_whether_or_not_it_may_be_left_out() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let ask = |method: &'static str, path: &'static str, body: Json| {
        let req = HttpRequest::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-requested-with", "test")
            .header("cookie", format!("{COOKIE}={s}"))
            .header("content-type", "application/json")
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50_000))))
            .body(HttpBody::from(body.to_string()))
            .unwrap();
        let app = crate::app(h.core.clone());
        async move {
            let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
            let status = r.status();
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
            let json: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
            (
                status,
                json["error"]["code"].as_str().unwrap_or_default().to_owned(),
            )
        }
    };
    let past = json!({ "pad": "x".repeat(crate::MAX_BODY) });
    for (method, path) in [
        ("PATCH", "/system"),
        ("POST", "/automation/rules/r_none/run"),
        ("POST", "/webhooks/w_none"),
    ] {
        let got = ask(method, path, past.clone()).await;
        assert_eq!(
            got,
            (StatusCode::PAYLOAD_TOO_LARGE, "too_large".to_owned()),
            "{method} {path}"
        );
    }
    for (path, most) in [
        ("/webhooks/w_none", 64),
        ("/session/sign-in", 16),
        ("/system/setup", 16),
        ("/homes/join", 16),
        ("/invitations/accept", 16),
    ] {
        let pad = |bytes: usize| json!({ "pad": "x".repeat(bytes) });
        let got = ask("POST", path, pad(most * 1024)).await;
        assert_eq!(
            got,
            (StatusCode::PAYLOAD_TOO_LARGE, "too_large".to_owned()),
            "{path}"
        );
        let got = ask("POST", path, pad(most * 1024 - 100)).await;
        assert_ne!(got.0, StatusCode::PAYLOAD_TOO_LARGE, "{path}: {got:?}");
    }
}

// ------------------------------------------------------------------ post-quantum

/// `token.pq` as stored.
async fn stored_pq(core: &Arc<Core>, id: &str) -> Option<Option<i64>> {
    let id = id.to_owned();
    core.db
        .call(move |dbs| {
            Ok(dbs
                .home
                .query_row("SELECT pq FROM token WHERE id = ?1", params![id], |r| r.get(0))
                .ok())
        })
        .await
        .unwrap()
}

/// The signed-in browsers' tokens of the asker, by id.
async fn devices(core: &Arc<Core>, cookie: &str) -> Vec<Json> {
    let r = call(
        core,
        As::Cookie(cookie),
        Some("192.168.1.20"),
        "GET",
        "/tokens",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["kind"] == "signed_in_device")
        .cloned()
        .collect()
}

/// A session says whether its own connection is post-quantum: through the
/// relay true or false, at home and through a tunnel null. Its token keeps
/// the weakest connection from outside it was used on, stored with its last
/// use and at once when it drops.
#[tokio::test]
async fn a_session_and_its_token_say_whether_they_are_post_quantum() {
    let h = home().await;
    person(&h.core, "amy", Rights::administrator()).await;
    // Signed in through the relay on a connection that is not post-quantum.
    let r = sign_in(
        &h.core,
        "amy",
        PASSWORD,
        None,
        Some("relay-classical:203.0.113.9"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["post_quantum"],
        Json::Null,
        "the sign-in answers the person, not the connection"
    );
    let away = r.cookie.unwrap();
    let id = devices(&h.core, &away).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(stored_pq(&h.core, &id).await, Some(Some(0)));
    // A session at home was never used from outside.
    let r = sign_in(&h.core, "amy", PASSWORD, None, Some("192.168.1.20")).await;
    let near = r.cookie.unwrap();
    let list = devices(&h.core, &near).await;
    let shown = |id: &str| list.iter().find(|t| t["id"] == id).unwrap()["post_quantum"].clone();
    assert_eq!(shown(&id), json!(false));
    let near_id = list.iter().find(|t| t["id"] != id.as_str()).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(shown(&near_id), Json::Null);
    assert_eq!(stored_pq(&h.core, &near_id).await, Some(None));

    // Session.post_quantum is this very connection.
    for (from, said) in [
        ("relay:203.0.113.9", json!(true)),
        ("relay-classical:203.0.113.9", json!(false)),
        ("192.168.1.20", Json::Null),
        ("tunnel:10.8.0.2", Json::Null),
    ] {
        let r = call(
            &h.core,
            As::Cookie(&away),
            Some(from),
            "GET",
            "/session",
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{from}: {}", r.json);
        assert_eq!(r.json["post_quantum"], said, "{from}");
    }
    // The token keeps the weakest connection from outside: once classical,
    // a hybrid one later changes nothing.
    let token = |id: &str| lock(&h.core.tokens).values().find(|t| t.id == id).unwrap().pq;
    assert_eq!(token(&id), Some(false));
    call(
        &h.core,
        As::Cookie(&away),
        Some("relay:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(token(&id), Some(false));
    assert_eq!(
        devices(&h.core, &near)
            .await
            .iter()
            .find(|t| t["id"] == id.as_str())
            .unwrap()["post_quantum"],
        json!(false)
    );

    // The session at home, used from outside on hybrid connections only, is
    // true; stored with the last use, no more often.
    call(
        &h.core,
        As::Cookie(&near),
        Some("relay:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(token(&near_id), Some(true));
    assert_eq!(
        stored_pq(&h.core, &near_id).await,
        Some(None),
        "not before the last use is written"
    );
    for t in lock(&h.core.tokens).values_mut() {
        if t.id == near_id {
            t.last_used = Some(0);
        }
    }
    call(
        &h.core,
        As::Cookie(&near),
        Some("relay:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(stored_pq(&h.core, &near_id).await, Some(Some(1)));
    // Its first classical use drops it, written at once, though the last
    // use was written a moment ago.
    call(
        &h.core,
        As::Cookie(&near),
        Some("relay-classical:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(token(&near_id), Some(false));
    assert_eq!(stored_pq(&h.core, &near_id).await, Some(Some(0)));
}

/// One device on two connections at once through the relay, one hybrid and
/// one not, in either order and side by side: its mark ends false.
#[tokio::test]
async fn two_connections_of_one_device_mark_it_by_the_weaker() {
    let h = home().await;
    person(&h.core, "amy", Rights::administrator()).await;
    for order in [
        ["relay:203.0.113.9", "relay-classical:203.0.113.9"],
        ["relay-classical:203.0.113.9", "relay:203.0.113.9"],
    ] {
        let r = sign_in(&h.core, "amy", PASSWORD, None, Some("192.168.1.20")).await;
        let cookie = r.cookie.unwrap();
        let id = lock(&h.core.tokens)
            .values()
            .filter(|t| t.kind == "signed_in_device" && t.pq.is_none())
            .map(|t| t.id.clone())
            .next()
            .unwrap();
        let (a, b) = tokio::join!(
            call(
                &h.core,
                As::Cookie(&cookie),
                Some(order[0]),
                "GET",
                "/session",
                None,
                &[]
            ),
            call(
                &h.core,
                As::Cookie(&cookie),
                Some(order[1]),
                "GET",
                "/session",
                None,
                &[]
            ),
        );
        assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
        // Each answer says its own connection.
        assert_ne!(a.json["post_quantum"], b.json["post_quantum"]);
        for _ in 0..3 {
            call(
                &h.core,
                As::Cookie(&cookie),
                Some(order[0]),
                "GET",
                "/session",
                None,
                &[],
            )
            .await;
        }
        let pq = lock(&h.core.tokens).values().find(|t| t.id == id).unwrap().pq;
        assert_eq!(pq, Some(false), "{order:?}");
        assert_eq!(stored_pq(&h.core, &id).await, Some(Some(0)), "{order:?}");
    }
}

#[test]
fn the_mark_is_the_weakest_use_from_outside() {
    use crate::api::weakest;
    assert_eq!(weakest(None, None), None);
    assert_eq!(weakest(None, Some(true)), Some(true));
    assert_eq!(
        weakest(Some(true), None),
        Some(true),
        "a use at home changes nothing"
    );
    assert_eq!(weakest(Some(true), Some(false)), Some(false));
    assert_eq!(weakest(Some(false), Some(true)), Some(false));
    assert_eq!(weakest(Some(false), None), Some(false));
}

/// A new password ends the person's other sessions, their open event
/// connections and their rows with them, and keeps the one that set it, the
/// tools and the phones; set by an administrator, it ends them all.
#[tokio::test]
async fn a_new_password_ends_the_other_sessions() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bo = person(c, "bo", Rights::administrator()).await;
    let session_of = |user: &'static str| {
        let core = c.clone();
        async move { sign_in(&core, user, PASSWORD, None, None).await.cookie.unwrap() }
    };
    let (here, other, bos) = (
        session_of("amy").await,
        session_of("amy").await,
        session_of("bo").await,
    );
    let tool = token(c, &amy, "tool", Rights::administrator());
    let phone = token(c, &amy, crate::app_link::KIND, Rights::administrator());
    let kept = |secret: &str| lock(&c.tokens).contains_key(&access::hash_secret(secret));
    let rows = |person: &str| {
        let (core, person) = (c.clone(), person.to_owned());
        async move {
            core.db
                .call(move |dbs| {
                    dbs.home
                        .query_row("SELECT count(*) FROM token WHERE person = ?1", [person], |r| {
                            r.get::<_, i64>(0)
                        })
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap()
        }
    };
    let mut open_other = events(c, &other).await;
    let mut open_here = events(c, &here).await;
    let set = |cookie: String, person: String, password: &'static str, current: Option<&'static str>| {
        let core = c.clone();
        async move {
            let mut body = json!({ "password": password });
            if let Some(x) = current {
                body["current_password"] = json!(x);
            }
            call(
                &core,
                As::Cookie(&cookie),
                None,
                "PATCH",
                &format!("/people/{person}"),
                Some(body),
                &[],
            )
            .await
        }
    };

    // A wrong current password ends nothing.
    let r = set(here.clone(), amy.clone(), "another long password", Some("not it")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert!(kept(&other), "nothing was changed");

    let r = set(here.clone(), amy.clone(), "another long password", Some(PASSWORD)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(kept(&here), "the session that set it stays");
    assert!(!kept(&other), "the other session ended");
    assert!(kept(&tool) && kept(&phone) && kept(&bos), "nothing else ended");
    assert_eq!(rows(&amy).await, 1, "its row is gone too");
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !matches!(
            open_other.next().await,
            None | Some(Err(_)) | Some(Ok(WsMessage::Close(_)))
        ) {}
    })
    .await;
    assert!(ended.is_ok(), "its event connection is still open");
    open_here
        .send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
        .await
        .unwrap();
    assert_eq!(next_json(&mut open_here).await, json!({ "type": "pong" }));

    // Set by someone else, it ends every session of the person.
    let r = set(bos.clone(), amy.clone(), "a third long password", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(!kept(&here), "her last session ended");
    assert!(kept(&bos) && kept(&tool) && kept(&phone));
    assert_eq!((rows(&amy).await, rows(&bo).await), (0, 1));
}

/// Turning "From outside: post-quantum connections only" on ends every
/// signed-in session ever used from outside on a connection that was not
/// post-quantum, and only those; the switch is kept and shown.
#[tokio::test]
async fn post_quantum_only_signs_out_the_classical_sessions() {
    let h = home().await;
    person(&h.core, "amy", Rights::administrator()).await;
    let session_from = |from: &'static str| {
        let core = h.core.clone();
        async move {
            sign_in(&core, "amy", PASSWORD, None, Some(from))
                .await
                .cookie
                .unwrap()
        }
    };
    let classical = session_from("relay-classical:203.0.113.9").await;
    let quantum = session_from("relay:203.0.113.9").await;
    let near = session_from("192.168.1.20").await;
    // Signed in on a hybrid connection, then used once on a classical one.
    let mixed = session_from("relay:203.0.113.9").await;
    call(
        &h.core,
        As::Cookie(&mixed),
        Some("relay-classical:203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    let tool = token(&h.core, "u_amy", "tool", Rights::administrator());
    {
        // A tool used from outside on a classical connection is no signed-in session.
        let mut tokens = lock(&h.core.tokens);
        let t = tokens.values_mut().find(|t| t.kind == "tool").unwrap();
        t.pq = Some(false);
    }
    let r = call(
        &h.core,
        As::Cookie(&near),
        Some("192.168.1.20"),
        "GET",
        "/remote-link",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["post_quantum_only"], json!(false), "{}", r.json);
    let r = call(
        &h.core,
        As::Cookie(&near),
        Some("192.168.1.20"),
        "PATCH",
        "/remote-link",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);

    let r = call(
        &h.core,
        As::Cookie(&near),
        Some("192.168.1.20"),
        "PATCH",
        "/remote-link",
        Some(json!({ "post_quantum_only": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["post_quantum_only"], json!(true));
    assert!(*h.core.post_quantum_only.borrow());

    let asks = |who: &str, from: &'static str| {
        let (core, who) = (h.core.clone(), who.to_owned());
        async move {
            call(&core, As::Cookie(&who), Some(from), "GET", "/session", None, &[])
                .await
                .status
        }
    };
    assert_eq!(asks(&classical, "192.168.1.20").await, StatusCode::UNAUTHORIZED);
    assert_eq!(asks(&mixed, "192.168.1.20").await, StatusCode::UNAUTHORIZED);
    assert_eq!(asks(&quantum, "relay:203.0.113.9").await, StatusCode::OK);
    assert_eq!(asks(&near, "192.168.1.20").await, StatusCode::OK);
    let r = call(
        &h.core,
        As::Bearer(&tool),
        Some("192.168.1.20"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let rows: i64 = h
        .core
        .db
        .call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM token WHERE kind = 'signed_in_device'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 2, "the classical session's row is gone");
    // Kept beside Remote Link's documents.
    let kept: String = h
        .core
        .db
        .call(|dbs| {
            dbs.secrets
                .query_row(
                    "SELECT document FROM remote_link WHERE part = 'post_quantum_only'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(kept, "true");
    // Off again: kept so, and nobody else is signed out.
    let r = call(
        &h.core,
        As::Cookie(&near),
        Some("192.168.1.20"),
        "PATCH",
        "/remote-link",
        Some(json!({ "post_quantum_only": false })),
        &[],
    )
    .await;
    assert_eq!(r.json["post_quantum_only"], json!(false));
    assert_eq!(asks(&quantum, "relay:203.0.113.9").await, StatusCode::OK);
}

/// An event connection through the relay, its connection post-quantum or
/// not, as the core serves one.
async fn relayed_events(
    c: &Arc<Core>,
    cookie: &str,
    post_quantum: bool,
) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
    relayed_events_of(c, cookie, post_quantum, None).await.unwrap()
}

/// [`relayed_events`], asked for by a page of `origin`; `{own}` stands for
/// the address the connection asks.
async fn relayed_events_of(
    c: &Arc<Core>,
    cookie: &str,
    post_quantum: bool,
    origin: Option<&str>,
) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, tokio_tungstenite::tungstenite::Error>
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/ws/v1/events", get(crate::ws::events))
        .layer(axum::middleware::map_request(
            move |mut r: axum::extract::Request| async move {
                r.extensions_mut().insert(crate::access::Relayed {
                    remote: "203.0.113.9:50000".parse().unwrap(),
                    post_quantum,
                });
                r
            },
        ))
        .with_state(c.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("cookie", format!("{COOKIE}={cookie}").parse().unwrap());
    if let Some(o) = origin {
        let own = o.replace("{own}", &addr.to_string());
        req.headers_mut().insert("origin", own.parse().unwrap());
    }
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    Ok(tokio_tungstenite::client_async(req, stream).await?.0)
}

/// Through the relay, a page of another address opens no event connection
/// with the home's cookie, neither the home's own nor a linked home's; the
/// home's pages do.
#[tokio::test]
async fn a_page_of_another_address_opens_no_event_connection_through_the_relay() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    for other in ["https://other-home.example", "https://{own}.example", "null"] {
        let r = relayed_events_of(c, &s, true, Some(other)).await;
        assert!(
            matches!(
                &r,
                Err(tokio_tungstenite::tungstenite::Error::Http(a)) if a.status() == StatusCode::FORBIDDEN
            ),
            "{other}: {:?}",
            r.err()
        );
    }
    let mut own = relayed_events_of(c, &s, true, Some("https://{own}"))
        .await
        .unwrap();
    own.send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
        .await
        .unwrap();
    assert_eq!(next_json(&mut own).await, json!({ "type": "pong" }));
    // A linked home's: refused before anything of the link is looked at.
    let linked = |from: &'static str, origin: &'static str| {
        let s = s.clone();
        async move {
            let extra = [("host", "amy.example"), ("origin", origin)];
            call(
                c,
                As::Cookie(&s),
                Some(from),
                "GET",
                "/homes/hl_x/events",
                None,
                &extra,
            )
            .await
            .status
        }
    };
    let relay = "relay:203.0.113.9";
    assert_eq!(
        linked(relay, "https://other-home.example").await,
        StatusCode::FORBIDDEN
    );
    assert_ne!(linked(relay, "https://amy.example").await, StatusCode::FORBIDDEN);
}

/// Turning "From outside: post-quantum connections only" on ends an open
/// event connection through the relay that was not post-quantum, and only
/// that one.
#[tokio::test]
async fn post_quantum_only_ends_a_classical_event_connection() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let mut classical = relayed_events(&h.core, &s, false).await;
    let mut quantum = relayed_events(&h.core, &s, true).await;
    let mut near = try_events(&h.core, &s).await.unwrap();
    for ws in [&mut classical, &mut quantum, &mut near] {
        ws.send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_json(ws).await, json!({ "type": "pong" }));
    }
    h.core.post_quantum_only.send_replace(true);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match classical.next().await {
                None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the classical event connection is still open");
    for ws in [&mut quantum, &mut near] {
        ws.send(WsMessage::Text(json!({ "op": "ping" }).to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_json(ws).await, json!({ "type": "pong" }));
    }
}

/// The catalogue is sent once to a page that keeps it, compressed when it
/// takes that, and is the same either way.
#[tokio::test]
async fn the_catalogue_is_sent_once_to_a_page_that_keeps_it() {
    async fn ask(headers: &[(header::HeaderName, &str)]) -> (StatusCode, HeaderMap, bytes::Bytes) {
        let mut asked = HeaderMap::new();
        for (k, v) in headers {
            asked.insert(k, HeaderValue::from_str(v).unwrap());
        }
        let r = catalogue(asked).await.unwrap_or_else(IntoResponse::into_response);
        let (head, body) = r.into_parts();
        let body = axum::body::to_bytes(body, 10_000_000).await.unwrap();
        (head.status, head.headers, body)
    }
    let (status, head, plain) = ask(&[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(head[header::CONTENT_TYPE], "application/json");
    assert_eq!(head[header::CACHE_CONTROL], "no-cache");
    assert!(!head.contains_key(header::CONTENT_ENCODING));
    assert_eq!(
        serde_json::from_slice::<Json>(&plain).unwrap(),
        serde_json::to_value(Catalogue::get()).unwrap()
    );
    let tag = head[header::ETAG].to_str().unwrap().to_owned();

    let (_, head, gz) = ask(&[(header::ACCEPT_ENCODING, "gzip, deflate, br")]).await;
    assert_eq!(head[header::CONTENT_ENCODING], "gzip");
    assert_eq!(head[header::ETAG], tag.as_str());
    let back = miniz_oxide::inflate::decompress_to_vec(&gz[10..gz.len() - 8]).unwrap();
    assert_eq!(back, plain);
    assert!(gz.len() * 4 < plain.len(), "{} of {}", gz.len(), plain.len());

    let (status, head, body) = ask(&[(header::IF_NONE_MATCH, &tag)]).await;
    assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!(head[header::ETAG], tag.as_str());
    let (status, ..) = ask(&[(header::IF_NONE_MATCH, "W/\"another\"")]).await;
    assert_eq!(status, StatusCode::OK);
}

/// `GET /notifications` answers those of the last 7 days, however long the
/// program runs, and the store keeps no older ones beside a new one.
#[tokio::test]
async fn notifications_are_those_of_the_last_seven_days() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let now = now_ms();
    let day = homesm_base::time::DAY;
    for (words, at) in [
        ("long ago", now - 30 * day),
        ("a little more than a week ago", now - 7 * day - 60_000),
        ("a little less than a week ago", now - 7 * day + 60_000),
        ("just now", now),
    ] {
        crate::automation::keep_one(
            core,
            "p_home",
            &amy,
            None,
            words,
            "normal",
            &[],
            &homesm_base::Cause::system(),
            at,
        );
    }
    let r = call(core, As::Cookie(&s), None, "GET", "/notifications", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let words: Vec<&str> = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["message"].as_str())
        .collect();
    assert_eq!(words, ["just now", "a little less than a week ago"]);
    let kept: i64 = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM notification", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(kept, 2);
}
