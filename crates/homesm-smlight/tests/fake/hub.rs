//! A fake SMHUB answering the SMHUB API 2.0 as `api/openapi.yaml` of
//! smhub-core describes it, with a hub's recorded resources: its public
//! `/api/v2/system`, sign-in, tokens (which a token may not manage), the
//! event connection with its subscriptions and operations, services'
//! actions, updates and radio flashing. Or a host of the hub's earlier
//! software, which answers no API 2.0.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::{Req, Resp, fixture, lock, read_req, write_resp};

pub struct HubState {
    pub res: BTreeMap<String, Value>,
    /// The hub's account; `None`: open on its network.
    pub account: Option<(String, String)>,
    /// (id, token, name)
    pub tokens: Vec<(String, String, String)>,
    pub sessions: Vec<String>,
    /// The hub's earlier software: no API 2.0.
    pub old: bool,
    pub log: Vec<(String, String, Value)>,
    pub subs: Vec<String>,
    /// The release a check finds, and radio firmware lists by index.
    pub release: Option<String>,
    pub firmware: BTreeMap<u8, Value>,
}

impl HubState {
    /// A hub as recorded, with the cable interface's address `mac`.
    pub fn smhub1(mac: &str, account: Option<(&str, &str)>) -> HubState {
        let mut res = BTreeMap::new();
        for n in [
            "system", "metrics", "network", "services", "apps", "updates", "radios",
        ] {
            res.insert(n.to_owned(), fixture(&format!("smhub/{n}")));
        }
        if let Some(ifs) = res
            .get_mut("network")
            .and_then(|n| n["interfaces"].as_array_mut())
        {
            for i in ifs.iter_mut().filter(|i| i["kind"] == "ethernet") {
                i["mac"] = json!(mac);
            }
        }
        if let Some(s) = res.get_mut("system") {
            s["auth"]["required"] = json!(account.is_some());
        }
        HubState {
            res,
            account: account.map(|(u, p)| (u.to_owned(), p.to_owned())),
            tokens: Vec::new(),
            sessions: Vec::new(),
            old: false,
            log: Vec::new(),
            subs: Vec::new(),
            release: None,
            firmware: BTreeMap::new(),
        }
    }

    pub fn old() -> HubState {
        let mut s = HubState::smhub1("02:00:00:00:00:99", None);
        s.old = true;
        s
    }
}

#[derive(Debug, Clone)]
enum Push {
    State(String),
    Operation(Value),
    Close,
}

pub struct FakeHub {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<HubState>>,
    push: broadcast::Sender<Push>,
    task: JoinHandle<()>,
}

impl FakeHub {
    pub async fn start(ip: &str, port: u16, tls: Option<TlsAcceptor>, state: HubState) -> FakeHub {
        FakeHub::start_with(ip, port, tls, Arc::new(Mutex::new(state))).await
    }

    /// Another server on the same state: a hub with a new certificate.
    pub async fn start_with(
        ip: &str,
        port: u16,
        tls: Option<TlsAcceptor>,
        state: Arc<Mutex<HubState>>,
    ) -> FakeHub {
        // A server stopped a moment ago lets its port go once its task ends.
        let mut bound = TcpListener::bind((ip, port)).await;
        for _ in 0..100 {
            if bound.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            bound = TcpListener::bind((ip, port)).await;
        }
        let listener = bound.unwrap();
        let addr = listener.local_addr().unwrap();
        let (push, _) = broadcast::channel(64);
        let st = state.clone();
        let tx = push.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let st = st.clone();
                let tx = tx.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    match tls {
                        Some(acc) => {
                            if let Ok(s) = acc.accept(tcp).await {
                                serve(s, st, tx).await;
                            }
                        }
                        None => serve(tcp, st, tx).await,
                    }
                });
            }
        });
        FakeHub {
            addr,
            state,
            push,
            task,
        }
    }

    pub fn host(&self) -> String {
        self.addr.to_string()
    }

    pub fn posted(&self, path: &str) -> Vec<Value> {
        lock(&self.state)
            .log
            .iter()
            .filter(|(m, p, _)| m != "GET" && p == path)
            .map(|(_, _, b)| b.clone())
            .collect()
    }

    pub fn stop(&self) {
        let _ = self.push.send(Push::Close);
        self.task.abort();
    }
}

impl Drop for FakeHub {
    fn drop(&mut self) {
        self.stop();
    }
}

fn caller(st: &HubState, req: &Req) -> Option<&'static str> {
    if st.account.is_none() {
        return Some("open");
    }
    if let Some(t) = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return st.tokens.iter().any(|(_, tk, _)| tk == t).then_some("token");
    }
    let cookie = req.header("cookie").unwrap_or_default();
    st.sessions
        .iter()
        .any(|s| cookie.contains(&format!("smhub_session={s}")))
        .then_some("session")
}

fn error(status: u16, code: &str) -> Resp {
    Resp::json(
        status,
        json!({"error": {"code": code, "message": code, "field": null}}),
    )
}

fn operation(id: &str, kind: &str, state: &str, progress: f64, step: &str) -> Value {
    json!({"id": id, "kind": kind, "target": null, "state": state, "progress": progress, "step": step,
           "started_at": "2026-11-09T10:00:00Z", "finished_at": null, "error": null, "reboot_needed": true})
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut s: S,
    st: Arc<Mutex<HubState>>,
    push: broadcast::Sender<Push>,
) {
    let Some(req) = read_req(&mut s).await else {
        return;
    };
    {
        let mut g = lock(&st);
        let b = req.json();
        g.log.push((req.method.clone(), req.path.clone(), b));
    }
    if req.path == "/ws/v2/events" {
        let ok = {
            let g = lock(&st);
            !g.old && caller(&g, &req).is_some()
        };
        if !ok {
            write_resp(&mut s, error(401, "unauthorized")).await;
            return;
        }
        events(s, req, st, push).await;
        return;
    }
    let r = answer(&req, &st, &push);
    write_resp(&mut s, r).await;
}

fn answer(req: &Req, st: &Arc<Mutex<HubState>>, push: &broadcast::Sender<Push>) -> Resp {
    let mut g = lock(st);
    if g.old {
        return Resp::text(404, "Not Found");
    }
    let path = req.path.split('?').next().unwrap_or_default().to_owned();
    match (req.method.as_str(), path.as_str()) {
        ("GET", "/api/v2/system") => return Resp::json(200, g.res["system"].clone()),
        ("POST", "/api/v2/session") => {
            let b = req.json();
            let right = g
                .account
                .as_ref()
                .is_some_and(|(u, p)| b["username"] == u.as_str() && b["password"] == p.as_str());
            if !right {
                return error(401, "auth_failed");
            }
            let sid = format!("s{}", g.sessions.len() + 1);
            g.sessions.push(sid.clone());
            let mut r = Resp::json(200, json!({"user": {"id": "u1"}, "mode": "password"}));
            r.headers.push((
                "Set-Cookie".into(),
                format!("smhub_session={sid}; HttpOnly; SameSite=Strict; Path=/api/v2"),
            ));
            return r;
        }
        _ => {}
    }
    let Some(who) = caller(&g, req) else {
        return error(401, "unauthorized");
    };
    let tx = push.clone();
    let state = st.clone();
    match (req.method.as_str(), path.as_str()) {
        (_, p) if who == "token" && (p.starts_with("/api/v2/tokens") || p.starts_with("/api/v2/session")) => {
            error(403, "forbidden")
        }
        ("DELETE", "/api/v2/session") => {
            let cookie = req.header("cookie").unwrap_or_default().to_owned();
            g.sessions.retain(|s| !cookie.contains(s.as_str()));
            Resp::json(204, json!({}))
        }
        ("POST", "/api/v2/tokens") => {
            let name = req.json()["name"].as_str().unwrap_or_default().to_owned();
            let id = format!("t{}", g.tokens.len() + 1);
            let token = format!("smhub_tok_{}", g.tokens.len() + 1);
            g.tokens.push((id.clone(), token.clone(), name.clone()));
            Resp::json(
                201,
                json!({"id": id, "name": name, "created": "2026-11-09T10:00:00Z", "last_used": null, "token": token}),
            )
        }
        ("GET", p) if p.starts_with("/api/v2/radios/") && p.ends_with("/firmware") => {
            let i: u8 = p
                .trim_start_matches("/api/v2/radios/")
                .trim_end_matches("/firmware")
                .parse()
                .unwrap_or(0);
            Resp::json(200, g.firmware.get(&i).cloned().unwrap_or(json!([])))
        }
        ("GET", p) => match g.res.get(p.trim_start_matches("/api/v2/")) {
            Some(v) => Resp::json(200, v.clone()),
            None => error(404, "not_found"),
        },
        ("POST", p) if p.starts_with("/api/v2/services/") => {
            let rest: Vec<&str> = p.trim_start_matches("/api/v2/services/").split('/').collect();
            let (name, action) = (rest[0].to_owned(), rest.get(1).copied().unwrap_or_default());
            let new = if action == "stop" { "stopped" } else { "started" };
            let mut svc = Value::Null;
            if let Some(list) = g
                .res
                .get_mut("services")
                .and_then(|s| s["services"].as_array_mut())
            {
                for s in list.iter_mut().filter(|s| s["name"] == name.as_str()) {
                    s["state"] = json!(new);
                    svc = s.clone();
                }
            }
            let _ = tx.send(Push::State("services".into()));
            Resp::json(200, svc)
        }
        ("POST", "/api/v2/updates/check") => {
            if let Some(v) = g.release.clone()
                && let Some(u) = g.res.get_mut("updates")
            {
                let rel = json!({"version": v, "channel": "stable", "changelog": "### Fixes\n* **Wi-Fi** reconnects", "newer": true});
                if let Some(list) = u["os"]["releases"].as_array_mut() {
                    list.insert(0, rel);
                }
                u["os"]["update_available"] = json!(true);
            }
            let _ = tx.send(Push::State("updates".into()));
            Resp::json(200, g.res["updates"].clone())
        }
        ("POST", "/api/v2/updates/os/install") => {
            let version = req.json()["version"].as_str().unwrap_or_default().to_owned();
            tokio::spawn(async move {
                for (st_, pct, step) in [
                    ("running", 10.0, "downloading"),
                    ("running", 60.0, "writing"),
                    ("succeeded", 100.0, "installing"),
                ] {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let _ = tx.send(Push::Operation(operation("op-os", "os_update", st_, pct, step)));
                }
                let mut g = lock(&state);
                if let Some(s) = g.res.get_mut("system") {
                    s["next_os"] = json!(version);
                }
            });
            Resp::json(202, operation("op-os", "os_update", "running", 0.0, "preparing"))
        }
        ("POST", "/api/v2/system/reboot") => {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                {
                    let mut g = lock(&state);
                    if let Some(s) = g.res.get_mut("system") {
                        if let Some(v) = s["next_os"].as_str().map(str::to_owned) {
                            s["os_version"] = json!(v);
                        }
                        s["uptime_s"] = json!(1.0);
                    }
                }
                let _ = tx.send(Push::Close);
            });
            Resp::json(202, json!({}))
        }
        ("POST", p) if p.starts_with("/api/v2/radios/") && p.ends_with("/flash") => {
            let i: usize = p
                .trim_start_matches("/api/v2/radios/")
                .trim_end_matches("/flash")
                .parse()
                .unwrap_or(0);
            let b = req.json();
            tokio::spawn(async move {
                for (st_, pct, step) in [
                    ("running", 20.0, "stopping"),
                    ("running", 70.0, "flashing"),
                    ("succeeded", 100.0, "starting"),
                ] {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let _ = tx.send(Push::Operation(operation(
                        "op-radio",
                        "radio_flash",
                        st_,
                        pct,
                        step,
                    )));
                }
                {
                    let mut g = lock(&state);
                    if let Some(r) = g.res.get_mut("radios").and_then(|r| r["radios"].as_array_mut()) {
                        for x in r.iter_mut().filter(|x| x["index"] == i) {
                            x["firmware"] = json!({"mode": b["mode"], "version": b["version"], "ieee": null});
                        }
                    }
                }
                let _ = tx.send(Push::State("radios".into()));
            });
            Resp::json(
                202,
                operation("op-radio", "radio_flash", "running", 0.0, "downloading"),
            )
        }
        _ => error(404, "not_found"),
    }
}

async fn events<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    req: Req,
    st: Arc<Mutex<HubState>>,
    push: broadcast::Sender<Push>,
) {
    let Some(key) = req.header("sec-websocket-key") else {
        return;
    };
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    if s.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let mut ws = WebSocketStream::from_raw_socket(s, Role::Server, None).await;
    let mut rx = push.subscribe();
    let mut subs: Vec<String> = Vec::new();
    let state_of = |r: &str| {
        let g = lock(&st);
        json!({"type": "state", "resource": r, "data": g.res.get(r).cloned().unwrap_or(Value::Null)})
            .to_string()
    };
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or_default();
                    match v["op"].as_str() {
                        Some("sub") => {
                            for r in v["resources"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                                if !subs.iter().any(|x| x == r) {
                                    subs.push(r.to_owned());
                                    lock(&st).subs.push(r.to_owned());
                                    let _ = ws.send(Message::text(state_of(r))).await;
                                }
                            }
                        }
                        Some("unsub") => {
                            let gone: Vec<String> = v["resources"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                            subs.retain(|x| !gone.contains(x));
                        }
                        Some("ping") => {
                            let _ = ws.send(Message::text(json!({"type": "pong"}).to_string())).await;
                        }
                        _ => {}
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            p = rx.recv() => match p {
                Ok(Push::State(r)) if subs.contains(&r) => {
                    if ws.send(Message::text(state_of(&r))).await.is_err() {
                        return;
                    }
                }
                Ok(Push::Operation(o)) => {
                    let _ = ws.send(Message::text(json!({"type": "operation", "data": o}).to_string())).await;
                }
                Ok(Push::Close) => {
                    let _ = ws.close(None).await;
                    return;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
        }
    }
}
