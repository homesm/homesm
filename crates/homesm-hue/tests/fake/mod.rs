//! A fake Hue Bridge for the end-to-end test, built from the published
//! CLIP v2 API: HTTPS with a certificate like the bridge's (its id as the
//! common name), `/api/config`, pairing with the link button, the resources
//! by type, changes by PUT and DELETE that the bridge reports on its event
//! stream (only what changed), and the event stream itself, as server-sent
//! events in chunks.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

pub const KEY: &str = "fake-application-key-0123456789abcdef";

pub struct State {
    pub id: String,
    pub pressed: bool,
    pub res: Vec<Value>,
    pub streams: Vec<mpsc::UnboundedSender<String>>,
    /// Requests that change something: method, path, body.
    pub log: Vec<(String, String, Value)>,
    /// Takes changes without reporting them.
    pub silent: bool,
    /// Refuses changes with HTTP 400.
    pub refuse: bool,
    pub seq: u64,
    /// Event streams opened so far.
    pub opened: u32,
}

pub struct Fake {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        // The accept loop owns every connection: they all close with it.
        self.task.abort();
        if let Ok(mut s) = self.state.lock() {
            s.streams.clear();
        }
    }
}

/// The fixture's resources, as a flat list.
pub fn home() -> Vec<Value> {
    let v: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("../fixtures/bridge.json")).unwrap();
    v.into_iter()
        .flat_map(|(_, list)| list.as_array().cloned().unwrap_or_default())
        .collect()
}

fn deep(a: &mut Value, b: &Value) {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(x) => deep(x, v),
                    None => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (a, b) => *a = b.clone(),
    }
}

impl Fake {
    /// A bridge `id` on a local port, presenting `chain` (its certificate
    /// first) with `key`.
    pub async fn start(chain: &[&[u8]], key: &[u8], id: &str, res: Vec<Value>) -> Fake {
        Fake::start_on(0, chain, key, id, res).await
    }

    /// The same on a given port (0: any).
    pub async fn start_on(port: u16, chain: &[&[u8]], key: &[u8], id: &str, res: Vec<Value>) -> Fake {
        let certs: Vec<CertificateDer<'static>> =
            chain.iter().map(|c| CertificateDer::from(c.to_vec())).collect();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec()));
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        // A port given again right after it was closed may take a moment.
        let mut listener = TcpListener::bind(("127.0.0.1", port)).await;
        for _ in 0..40 {
            if listener.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            listener = TcpListener::bind(("127.0.0.1", port)).await;
        }
        let listener = listener.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State {
            id: id.to_owned(),
            pressed: false,
            res,
            streams: Vec::new(),
            log: Vec::new(),
            silent: false,
            refuse: false,
            seq: 0,
            opened: 0,
        }));
        let st = state.clone();
        let task = tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                while conns.try_join_next().is_some() {}
                let acceptor = acceptor.clone();
                let st = st.clone();
                conns.spawn(async move {
                    if let Ok(tls) = acceptor.accept(tcp).await {
                        serve(tls, st).await;
                    }
                });
            }
        });
        Fake { port, state, task }
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Someone pressed the link button.
    pub fn press(&self) {
        self.state.lock().unwrap().pressed = true;
    }

    /// Sends event messages (`[{"type": "update", "data": [...]}]`) to every
    /// open stream.
    pub fn push(&self, messages: Value) {
        push(&mut self.state.lock().unwrap(), messages);
    }

    /// Closes every event stream, as a bridge that restarts.
    pub fn drop_streams(&self) {
        self.state.lock().unwrap().streams.clear();
    }

    pub fn log(&self) -> Vec<(String, String, Value)> {
        self.state.lock().unwrap().log.clone()
    }

    pub fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }
}

fn push(st: &mut State, messages: Value) {
    st.seq += 1;
    let text = format!("id: 1762538400:{}\ndata: {}\n\n", st.seq, messages);
    st.streams.retain(|s| s.send(text.clone()).is_ok());
}

/// The update a change makes: only the fields whose value changed.
fn apply(st: &mut State, rtype: &str, id: &str, body: &Value) -> Vec<Value> {
    let mut items = Vec::new();
    if rtype == "scene" && body.get("recall").is_some() {
        let group = st
            .res
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| r["group"]["rid"].clone())
            .unwrap_or(Value::Null);
        for r in st
            .res
            .iter_mut()
            .filter(|r| r["type"] == "scene" && r["group"]["rid"] == group)
        {
            let want = if r["id"] == id { "static" } else { "inactive" };
            if r["status"]["active"] != want {
                r["status"]["active"] = json!(want);
                items.push(json!({"id": r["id"], "type": "scene", "status": {"active": want}}));
            }
        }
        return items;
    }
    let Some(r) = st.res.iter_mut().find(|r| r["id"] == id && r["type"] == rtype) else {
        return items;
    };
    let mut item = json!({"id": id, "type": rtype, "owner": r["owner"]});
    let Some(fields) = body.as_object() else {
        return items;
    };
    for (k, v) in fields {
        if k == "dynamics" || k == "identify" || k == "recall" {
            continue;
        }
        let before = r[k].clone();
        let mut v = v.clone();
        if k == "color_temperature" {
            v["mirek_valid"] = json!(true);
        }
        if k == "effects" {
            v = json!({"status": v["effect"]});
        }
        deep(&mut r[k], &v);
        if r[k] != before {
            item[k] = v;
        }
    }
    if item.as_object().is_some_and(|o| o.len() > 3) {
        items.push(item);
    }
    items
}

async fn serve<S>(tls: S, st: Arc<Mutex<State>>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (rd, mut wr) = tokio::io::split(tls);
    let mut rd = BufReader::new(rd);
    loop {
        let mut line = String::new();
        if rd.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let path = parts.next().unwrap_or_default().to_owned();
        let mut length = 0usize;
        let mut key = String::new();
        loop {
            let mut h = String::new();
            if rd.read_line(&mut h).await.unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((n, v)) = h.split_once(':') {
                match n.trim().to_ascii_lowercase().as_str() {
                    "content-length" => length = v.trim().parse().unwrap_or(0),
                    "hue-application-key" => key = v.trim().to_owned(),
                    _ => {}
                }
            }
        }
        let mut body = vec![0u8; length];
        if rd.read_exact(&mut body).await.is_err() {
            return;
        }
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if path == "/eventstream/clip/v2" && method == "GET" && key == KEY {
            let (tx, mut rx) = mpsc::unbounded_channel();
            {
                let mut s = st.lock().unwrap();
                s.streams.push(tx);
                s.opened += 1;
            }
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
            if wr.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let mut first = Some(": hi\n\n".to_owned());
            loop {
                let text = match first.take() {
                    Some(t) => t,
                    None => match rx.recv().await {
                        Some(t) => t,
                        None => return,
                    },
                };
                let chunk = format!("{:x}\r\n{text}\r\n", text.len());
                if wr.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                let _ = wr.flush().await;
            }
        }
        let (status, answer) = route(&st, &method, &path, &key, &body);
        let text = answer.to_string();
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            text.len()
        );
        if wr.write_all(head.as_bytes()).await.is_err() || wr.write_all(text.as_bytes()).await.is_err() {
            return;
        }
        let _ = wr.flush().await;
    }
}

fn route(st: &Mutex<State>, method: &str, path: &str, key: &str, body: &Value) -> (&'static str, Value) {
    let mut s = st.lock().unwrap();
    if method == "GET" && path == "/api/config" {
        return (
            "200 OK",
            json!({
                "name": "Hue Bridge", "datastoreversion": "172", "swversion": "1970106000",
                "apiversion": "1.70.0", "mac": "00:17:88:1a:2b:3c", "bridgeid": s.id.to_ascii_uppercase(),
                "factorynew": false, "replacesbridgeid": null, "modelid": "BSB002", "starterkitid": ""
            }),
        );
    }
    if method == "POST" && path == "/api" {
        s.log.push((method.into(), path.into(), body.clone()));
        return if s.pressed {
            ("200 OK", json!([{"success": {"username": KEY}}]))
        } else {
            (
                "200 OK",
                json!([{"error": {"type": 101, "address": "", "description": "link button not pressed"}}]),
            )
        };
    }
    if key != KEY {
        return (
            "403 Forbidden",
            json!({"errors": [{"description": "unauthorized user"}], "data": []}),
        );
    }
    let rest = path.strip_prefix("/clip/v2/resource/").unwrap_or_default();
    let mut seg = rest.split('/');
    let rtype = seg.next().unwrap_or_default().to_owned();
    let id = seg.next().map(str::to_owned);
    match (method, id) {
        ("GET", None) => {
            let data: Vec<Value> = s
                .res
                .iter()
                .filter(|r| r["type"] == rtype.as_str())
                .cloned()
                .collect();
            ("200 OK", json!({"errors": [], "data": data}))
        }
        ("PUT", Some(id)) => {
            s.log.push((method.into(), path.into(), body.clone()));
            if s.refuse {
                return (
                    "400 Bad Request",
                    json!({"errors": [{"description": "invalid value"}], "data": []}),
                );
            }
            let items = apply(&mut s, &rtype, &id, body);
            if !items.is_empty() && !s.silent {
                push(
                    &mut s,
                    json!([{"creationtime": "2026-11-07T18:10:00Z", "data": items, "id": "e1", "type": "update"}]),
                );
            }
            (
                "200 OK",
                json!({"errors": [], "data": [{"rid": id, "rtype": rtype}]}),
            )
        }
        ("DELETE", Some(id)) if rtype == "device" => {
            s.log.push((method.into(), path.into(), Value::Null));
            let services: Vec<String> = s
                .res
                .iter()
                .find(|r| r["id"] == id.as_str())
                .and_then(|d| d["services"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|r| r["rid"].as_str().map(str::to_owned))
                .collect();
            let mut items = Vec::new();
            s.res.retain(|r| {
                let rid = r["id"].as_str().unwrap_or_default();
                let gone = rid == id || services.iter().any(|x| x == rid);
                if gone {
                    items.push(json!({"id": rid, "type": r["type"]}));
                }
                !gone
            });
            push(
                &mut s,
                json!([{"creationtime": "2026-11-07T18:10:00Z", "data": items, "id": "e2", "type": "delete"}]),
            );
            (
                "200 OK",
                json!({"errors": [], "data": [{"rid": id, "rtype": "device"}]}),
            )
        }
        _ => (
            "404 Not Found",
            json!({"errors": [{"description": "resource not found"}], "data": []}),
        ),
    }
}
