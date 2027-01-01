//! A fake Cast device for the end-to-end test, built from the Cast
//! protocol as Google's published Cast documentation and the PyChromecast
//! library (MIT) show it: a TLS server presenting a
//! certificate the device signed itself, `CastMessage`s after a 4-byte
//! big-endian length (written and read here by hand from the protocol
//! buffers encoding, not with the module's code), and the connection,
//! heartbeat, receiver and media namespaces: virtual connections, `PING`
//! and `PONG`, the receiver's status, volume, starting and stopping apps,
//! and the Default Media Receiver's media session with `LOAD`, `PLAY`,
//! `PAUSE`, `STOP` and `QUEUE_UPDATE`. Status changes are pushed to every
//! virtual connection; a reply carries the request's id. Also an mDNS
//! responder that answers any question with the answers it is given.

#![allow(dead_code)]

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
pub const DEFAULT_RECEIVER: &str = "CC1AD845";

// ---------------------------------------------------------------- protocol buffers, by hand

fn varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn text_field(out: &mut Vec<u8>, field: u8, s: &str) {
    out.push((field << 3) | 2);
    varint(out, s.len() as u64);
    out.extend(s.as_bytes());
}

/// A text `CastMessage` with its length in front.
pub fn frame(source: &str, destination: &str, namespace: &str, payload: &Value) -> Vec<u8> {
    let mut m = vec![0x08, 0x00];
    text_field(&mut m, 2, source);
    text_field(&mut m, 3, destination);
    text_field(&mut m, 4, namespace);
    m.extend([0x28, 0x00]);
    text_field(&mut m, 6, &payload.to_string());
    let mut f = (m.len() as u32).to_be_bytes().to_vec();
    f.extend(m);
    f
}

fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*i)?;
        *i += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// A message read: source, destination, namespace, its JSON.
#[derive(Debug, Clone)]
pub struct Msg {
    pub source: String,
    pub destination: String,
    pub namespace: String,
    pub payload: Value,
    /// Fields 1 and 5 were on the wire (they are required).
    pub complete: bool,
}

pub fn decode(b: &[u8]) -> Option<Msg> {
    let mut i = 0;
    let mut m = Msg {
        source: String::new(),
        destination: String::new(),
        namespace: String::new(),
        payload: Value::Null,
        complete: false,
    };
    let (mut version, mut kind) = (false, false);
    while i < b.len() {
        let key = read_varint(b, &mut i)?;
        match key & 7 {
            0 => {
                let v = read_varint(b, &mut i)?;
                match key >> 3 {
                    1 => version = v == 0,
                    5 => kind = v == 0,
                    _ => {}
                }
            }
            2 => {
                let len = read_varint(b, &mut i)? as usize;
                let s = String::from_utf8(b.get(i..i + len)?.to_vec()).ok()?;
                i += len;
                match key >> 3 {
                    2 => m.source = s,
                    3 => m.destination = s,
                    4 => m.namespace = s,
                    6 => m.payload = serde_json::from_str(&s).ok()?,
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    m.complete = version && kind;
    Some(m)
}

// ---------------------------------------------------------------- the device

#[derive(Debug, Clone)]
pub struct App {
    pub id: String,
    pub name: String,
    pub session: String,
    pub transport: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: i64,
    pub player: &'static str,
    pub supported: u64,
    /// Its tracks' metadata; `track` is the one that plays.
    pub tracks: Vec<Value>,
    pub track: usize,
    pub content: String,
    pub idle_reason: Option<&'static str>,
}

struct Peer {
    id: u64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    joined: HashSet<String>,
}

pub struct State {
    pub level: f64,
    pub muted: bool,
    pub fixed: bool,
    pub app: Option<App>,
    pub session: Option<Session>,
    /// Every message the device was sent.
    pub log: Vec<Msg>,
    pub pings: u32,
    pub pongs: u32,
    /// Answers nothing and sends nothing.
    pub silent: bool,
    /// Connections accepted so far.
    pub accepted: u32,
    next: i64,
    peers: Vec<Peer>,
}

pub type Shared = Arc<Mutex<State>>;

impl State {
    pub fn new(level: f64) -> Shared {
        Arc::new(Mutex::new(State {
            level,
            muted: false,
            fixed: false,
            app: None,
            session: None,
            log: Vec::new(),
            pings: 0,
            pongs: 0,
            silent: false,
            accepted: 0,
            next: 10,
            peers: Vec::new(),
        }))
    }

    /// The types of the messages sent on `namespace`.
    pub fn sent(&self, namespace: &str) -> Vec<String> {
        self.log
            .iter()
            .filter(|m| m.namespace == namespace)
            .map(|m| m.payload["type"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// The last message of `type`.
    pub fn last(&self, ty: &str) -> Option<Msg> {
        self.log.iter().rev().find(|m| m.payload["type"] == ty).cloned()
    }

    /// An app runs: one with a media session.
    pub fn run_app(&mut self, id: &str, name: &str, session: Option<Session>) {
        self.next += 1;
        self.app = Some(App {
            id: id.into(),
            name: name.into(),
            session: format!("s-{}", self.next),
            transport: format!("web-{}", self.next),
        });
        self.session = session;
    }

    fn receiver_status(&self, rid: u64) -> Value {
        let app = match &self.app {
            Some(a) => json!({"appId": a.id, "displayName": a.name, "sessionId": a.session,
                "transportId": a.transport, "statusText": a.name, "isIdleScreen": false,
                "namespaces": [{"name": NS_MEDIA}, {"name": "urn:x-cast:com.example.app"}]}),
            None => json!({"appId": "E8C28D3C", "displayName": "Backdrop", "sessionId": "bd-1",
                "transportId": "bd-1", "isIdleScreen": true, "namespaces": [{"name": "urn:x-cast:com.google.cast.sse"}]}),
        };
        json!({"type": "RECEIVER_STATUS", "requestId": rid, "status": {
            "applications": [app],
            "volume": {"controlType": if self.fixed { "fixed" } else { "attenuation" },
                "level": self.level, "muted": self.muted, "stepInterval": 0.05},
            "isActiveInput": true, "isStandBy": false}})
    }

    fn media_status(&self, rid: u64, full: bool) -> Value {
        let Some(s) = &self.session else {
            return json!({"type": "MEDIA_STATUS", "requestId": rid, "status": []});
        };
        let mut st = json!({"mediaSessionId": s.id, "playerState": s.player, "currentTime": 0,
            "playbackRate": 1, "supportedMediaCommands": s.supported, "volume": {"level": 1, "muted": false}});
        if let Some(r) = s.idle_reason {
            st["idleReason"] = json!(r);
        }
        if full {
            st["media"] = json!({"contentId": s.content, "streamType": "BUFFERED", "contentType": "audio/mpeg",
                "metadata": s.tracks.get(s.track).cloned().unwrap_or(json!({}))});
        }
        json!({"type": "MEDIA_STATUS", "requestId": rid, "status": [st]})
    }

    fn to(&self, peer: u64, f: Vec<u8>) {
        if let Some(p) = self.peers.iter().find(|p| p.id == peer) {
            let _ = p.tx.send(f);
        }
    }

    /// Pushes the receiver's status to every connection.
    pub fn push_receiver(&self) {
        let st = self.receiver_status(0);
        for p in &self.peers {
            let _ = p.tx.send(frame("receiver-0", "*", NS_RECEIVER, &st));
        }
    }

    /// Pushes the media status to the connections joined to the app.
    pub fn push_media(&self, full: bool) {
        let Some(a) = &self.app else { return };
        let st = self.media_status(0, full);
        for p in self.peers.iter().filter(|p| p.joined.contains(&a.transport)) {
            let _ = p.tx.send(frame(&a.transport, "*", NS_MEDIA, &st));
        }
    }

    /// Ends the app: its connections are closed, the backdrop shows.
    fn stop_app(&mut self) {
        if let Some(a) = self.app.take() {
            for p in self.peers.iter_mut() {
                if p.joined.remove(&a.transport) {
                    let close = json!({"type": "CLOSE"});
                    let _ = p.tx.send(frame(&a.transport, "sender-0", NS_CONNECTION, &close));
                }
            }
        }
        self.session = None;
    }

    /// Handles one message from connection `peer`; returns true when a
    /// load is to finish buffering in a moment.
    fn handle(&mut self, peer: u64, m: Msg) -> bool {
        self.log.push(m.clone());
        if self.silent {
            return false;
        }
        let ty = m.payload["type"].as_str().unwrap_or_default().to_owned();
        let rid = m.payload["requestId"].as_u64().unwrap_or(0);
        let src = m.source.clone();
        let transport = self.app.as_ref().map(|a| a.transport.clone());
        match m.namespace.as_str() {
            NS_HEARTBEAT => match ty.as_str() {
                "PING" => {
                    self.pings += 1;
                    self.to(
                        peer,
                        frame(&m.destination, &src, NS_HEARTBEAT, &json!({"type": "PONG"})),
                    );
                }
                "PONG" => self.pongs += 1,
                _ => {}
            },
            NS_CONNECTION => {
                let joined = Some(&m.destination) == transport.as_ref();
                if let Some(p) = self.peers.iter_mut().find(|p| p.id == peer) {
                    match ty.as_str() {
                        "CONNECT" if joined => {
                            p.joined.insert(m.destination.clone());
                        }
                        "CLOSE" => {
                            p.joined.remove(&m.destination);
                        }
                        _ => {}
                    }
                }
            }
            NS_RECEIVER if m.destination == "receiver-0" => {
                match ty.as_str() {
                    "GET_STATUS" => {
                        // The device checks its sender is alive too.
                        self.to(
                            peer,
                            frame("receiver-0", &src, NS_HEARTBEAT, &json!({"type": "PING"})),
                        );
                    }
                    "SET_VOLUME" => {
                        let v = &m.payload["volume"];
                        if let Some(l) = v["level"].as_f64() {
                            self.level = l;
                        }
                        if let Some(mu) = v["muted"].as_bool() {
                            self.muted = mu;
                        }
                    }
                    "LAUNCH" => {
                        if m.payload["appId"] != DEFAULT_RECEIVER {
                            let e = json!({"type": "LAUNCH_ERROR", "requestId": rid, "reason": "NOT_FOUND"});
                            self.to(peer, frame("receiver-0", &src, NS_RECEIVER, &e));
                            return false;
                        }
                        if self.app.as_ref().is_none_or(|a| a.id != DEFAULT_RECEIVER) {
                            self.stop_app();
                            self.run_app(DEFAULT_RECEIVER, "Default Media Receiver", None);
                        }
                    }
                    "STOP" => {
                        if self.app.as_ref().map(|a| a.session.as_str()) == m.payload["sessionId"].as_str() {
                            self.stop_app();
                        }
                    }
                    _ => return false,
                }
                let st = self.receiver_status(rid);
                self.to(peer, frame("receiver-0", &src, NS_RECEIVER, &st));
                if ty != "GET_STATUS" {
                    let push = self.receiver_status(0);
                    for p in self.peers.iter().filter(|p| p.id != peer) {
                        let _ = p.tx.send(frame("receiver-0", "*", NS_RECEIVER, &push));
                    }
                }
            }
            NS_MEDIA if Some(&m.destination) == transport.as_ref() => {
                let t = m.destination.clone();
                let reply = |s: &State, v: Value| s.to(peer, frame(&t, &src, NS_MEDIA, &v));
                let session_ok = self
                    .session
                    .as_ref()
                    .is_some_and(|s| m.payload["mediaSessionId"].as_i64() == Some(s.id));
                match ty.as_str() {
                    "GET_STATUS" => reply(self, self.media_status(rid, true)),
                    "LOAD" => {
                        let url = m.payload["media"]["contentId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        if url.contains("broken") {
                            reply(self, json!({"type": "LOAD_FAILED", "requestId": rid}));
                            return false;
                        }
                        self.next += 1;
                        self.session = Some(Session {
                            id: self.next,
                            player: "BUFFERING",
                            supported: 15,
                            tracks: vec![m.payload["media"]["metadata"].clone()],
                            track: 0,
                            content: url,
                            idle_reason: None,
                        });
                        reply(self, self.media_status(rid, true));
                        return true;
                    }
                    "PLAY" | "PAUSE" | "STOP" if session_ok => {
                        if let Some(s) = self.session.as_mut() {
                            s.player = match ty.as_str() {
                                "PLAY" => "PLAYING",
                                "PAUSE" => "PAUSED",
                                _ => "IDLE",
                            };
                        }
                        reply(self, self.media_status(rid, false));
                    }
                    "QUEUE_UPDATE" if session_ok => {
                        let jump = m.payload["jump"].as_i64().unwrap_or(0);
                        let ok = self.session.as_mut().is_some_and(|s| {
                            let bit = if jump > 0 { 64 } else { 128 };
                            let to = s.track as i64 + jump;
                            if s.supported & bit == 0 || to < 0 || to as usize >= s.tracks.len() {
                                return false;
                            }
                            s.track = to as usize;
                            true
                        });
                        if ok {
                            reply(self, self.media_status(rid, true));
                        } else {
                            reply(
                                self,
                                json!({"type": "INVALID_REQUEST", "requestId": rid, "reason": "INVALID_COMMAND"}),
                            );
                        }
                    }
                    _ => reply(
                        self,
                        json!({"type": "INVALID_REQUEST", "requestId": rid, "reason": "INVALID_MEDIA_SESSION_ID"}),
                    ),
                }
            }
            _ => {}
        }
        false
    }
}

pub struct Fake {
    pub port: u16,
    pub state: Shared,
    task: JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        // The accept loop owns every connection: they all close with it.
        self.task.abort();
        if let Ok(mut s) = self.state.lock() {
            s.peers.clear();
        }
    }
}

/// The TLS versions a fake offers.
#[derive(Debug, Clone, Copy)]
pub enum Tls {
    V12,
    V13,
}

impl Fake {
    /// A device on `port` (0: any) presenting `cert` with `key`.
    pub async fn start(port: u16, tls: Tls, cert: &[u8], key: &[u8], state: Shared) -> Fake {
        let provider = homesm_tls::Link::Outside.provider();
        let versions: &[&rustls::SupportedProtocolVersion] = match tls {
            Tls::V12 => &[&rustls::version::TLS12],
            Tls::V13 => &[&rustls::version::TLS13],
        };
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        // A port given again right after it was closed may take a moment.
        let mut listener = TcpListener::bind(("127.0.0.1", port)).await;
        for _ in 0..40 {
            if listener.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            listener = TcpListener::bind(("127.0.0.1", port)).await;
        }
        let listener = listener.unwrap();
        let port = listener.local_addr().unwrap().port();
        let st = state.clone();
        let task = tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            let mut next = 0u64;
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                while conns.try_join_next().is_some() {}
                next += 1;
                let (acceptor, st, id) = (acceptor.clone(), st.clone(), next);
                conns.spawn(async move {
                    if let Ok(tls) = acceptor.accept(tcp).await {
                        serve(tls, st, id).await;
                    }
                });
            }
        });
        Fake { port, state, task }
    }

    pub fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

async fn serve(tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>, st: Shared, id: u64) {
    let (mut rd, mut wr) = tokio::io::split(tls);
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    {
        let mut s = st.lock().unwrap();
        s.accepted += 1;
        s.peers.push(Peer {
            id,
            tx,
            joined: HashSet::new(),
        });
    }
    let writer = tokio::spawn(async move {
        while let Some(f) = rx.recv().await {
            if wr.write_all(&f).await.is_err() || wr.flush().await.is_err() {
                return;
            }
        }
        let _ = wr.shutdown().await;
    });
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    'read: loop {
        let n = match rd.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend(&chunk[..n]);
        while buf.len() >= 4 {
            let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if buf.len() < 4 + len {
                break;
            }
            let Some(m) = decode(&buf[4..4 + len]) else {
                break 'read;
            };
            buf.drain(..4 + len);
            let loading = st.lock().unwrap().handle(id, m);
            if loading {
                // The stream buffers for a moment, then plays.
                let st = st.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let mut s = st.lock().unwrap();
                    if let Some(sess) = s.session.as_mut().filter(|x| x.player == "BUFFERING") {
                        sess.player = "PLAYING";
                    }
                    s.push_media(false);
                });
            }
        }
    }
    st.lock().unwrap().peers.retain(|p| p.id != id);
    writer.abort();
}

// ---------------------------------------------------------------- mDNS

/// One instance a device announces: its name, its port, its TXT entries.
pub struct Instance<'a> {
    pub name: &'a str,
    pub port: u16,
    pub txt: &'a [&'a str],
}

fn labels(p: &mut Vec<u8>, name: &str) {
    for l in name.split('.').filter(|l| !l.is_empty()) {
        p.push(l.len() as u8);
        p.extend(l.as_bytes());
    }
    p.push(0);
}

fn record(p: &mut Vec<u8>, owner: &str, ty: u16, data: &[u8]) {
    labels(p, owner);
    p.extend(ty.to_be_bytes());
    p.extend([0x80, 1, 0, 0, 0, 120]);
    p.extend((data.len() as u16).to_be_bytes());
    p.extend(data);
}

/// One device's answer for its instances of `_googlecast._tcp`, with
/// plain names, as a device answers a unicast question.
pub fn answer(host: &str, instances: &[Instance]) -> Vec<u8> {
    const SERVICE: &str = "_googlecast._tcp.local";
    let n = instances.len() as u8;
    let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, n, 0, 0, 0, 2 * n + 1];
    for i in instances {
        let mut target = Vec::new();
        labels(&mut target, &format!("{}.{SERVICE}", i.name));
        record(&mut p, SERVICE, 12, &target);
    }
    for i in instances {
        let owner = format!("{}.{SERVICE}", i.name);
        let mut srv = vec![0, 0, 0, 0];
        srv.extend(i.port.to_be_bytes());
        labels(&mut srv, &format!("{host}.local"));
        record(&mut p, &owner, 33, &srv);
        let mut txt = Vec::new();
        for t in i.txt {
            txt.push(t.len() as u8);
            txt.extend(t.as_bytes());
        }
        record(&mut p, &owner, 16, &txt);
    }
    record(&mut p, &format!("{host}.local"), 1, &[127, 0, 0, 1]);
    p
}

/// Answers every question with each of `answers` (one packet each).
pub struct Responder {
    pub addr: SocketAddr,
    pub answers: Arc<Mutex<Vec<Vec<u8>>>>,
    pub asked: Arc<Mutex<u32>>,
    task: JoinHandle<()>,
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Responder {
    pub async fn start(answers: Vec<Vec<u8>>) -> Responder {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = socket.local_addr().unwrap();
        let answers = Arc::new(Mutex::new(answers));
        let asked = Arc::new(Mutex::new(0));
        let (a, k) = (answers.clone(), asked.clone());
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            loop {
                let Ok((_, from)) = socket.recv_from(&mut buf).await else {
                    return;
                };
                *k.lock().unwrap() += 1;
                let packets = a.lock().unwrap().clone();
                for p in packets {
                    let _ = socket.send_to(&p, from).await;
                }
            }
        });
        Responder {
            addr,
            answers,
            asked,
            task,
        }
    }
}
