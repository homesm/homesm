//! The printer module end to end, against fake printers on local ports
//! that answer Get-Printer-Attributes over IPP as RFC 8010 encodes it: one
//! over plain HTTP, one over TLS with a certificate it made itself (the
//! test certificates of the Cast module, `tests/certs/`); and fake SNMP
//! agents on a local UDP port, with BER written here from RFC 3416 and
//! X.690: a Brother laser with its recorded counters and maintenance
//! values over SNMPv2c, and an inkjet with the Printer MIB alone that
//! answers only SNMPv1 and another community. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound::{Excluded, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const EC: &[u8] = include_bytes!("certs/printer-ec.der");
const EC_KEY: &[u8] = include_bytes!("certs/printer-ec.key.der");
const RSA: &[u8] = include_bytes!("certs/printer-rsa.der");
const RSA_KEY: &[u8] = include_bytes!("certs/printer-rsa.key.der");
const INKJET: &str = "printer_4509a3207ab24c5c8f8a6c2b8e7d1f30";
const LASER: &str = "printer_6f1c2e3d4a5b46c7889900aabbccddee";

// ------------------------------------------------------------ fake printers

/// What a fake printer reports.
struct Shown {
    uuid: &'static str,
    model: &'static str,
    state: i32,
    reasons: Vec<&'static str>,
    names: Vec<&'static str>,
    types: Vec<&'static str>,
    levels: Vec<i32>,
    lows: Vec<i32>,
    /// Requests that were read, and the printer URI each named.
    asked: Vec<String>,
}

fn attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    out.push(tag);
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
}

fn many(out: &mut Vec<u8>, tag: u8, name: &str, values: &[Vec<u8>]) {
    for (i, v) in values.iter().enumerate() {
        attr(out, tag, if i == 0 { name } else { "" }, v);
    }
}

impl Shown {
    fn answer(&self) -> Vec<u8> {
        let mut out = vec![2, 0, 0, 0, 0, 0, 0, 1, 0x01];
        attr(&mut out, 0x47, "attributes-charset", b"utf-8");
        attr(&mut out, 0x48, "attributes-natural-language", b"en");
        out.push(0x04);
        attr(&mut out, 0x23, "printer-state", &self.state.to_be_bytes());
        let reasons: Vec<Vec<u8>> = self.reasons.iter().map(|r| r.as_bytes().to_vec()).collect();
        many(&mut out, 0x44, "printer-state-reasons", &reasons);
        attr(&mut out, 0x41, "printer-make-and-model", self.model.as_bytes());
        attr(
            &mut out,
            0x41,
            "printer-info",
            format!("{} [office]", self.model).as_bytes(),
        );
        attr(
            &mut out,
            0x45,
            "printer-uuid",
            format!("urn:uuid:{}", self.uuid).as_bytes(),
        );
        attr(&mut out, 0x41, "printer-firmware-string-version", b"2311A");
        // A collection the module did not ask for, which some printers send.
        attr(&mut out, 0x34, "media-col-ready", b"");
        attr(&mut out, 0x4A, "", b"media-size-name");
        attr(&mut out, 0x44, "", b"iso_a4_210x297mm");
        attr(&mut out, 0x37, "", b"");
        let texts = |v: &[&str]| v.iter().map(|s| s.as_bytes().to_vec()).collect::<Vec<_>>();
        let ints = |v: &[i32]| v.iter().map(|n| n.to_be_bytes().to_vec()).collect::<Vec<_>>();
        many(&mut out, 0x42, "marker-names", &texts(&self.names));
        many(&mut out, 0x44, "marker-types", &texts(&self.types));
        many(&mut out, 0x21, "marker-levels", &ints(&self.levels));
        many(&mut out, 0x21, "marker-low-levels", &ints(&self.lows));
        out.push(0x03);
        out
    }
}

/// Reads one HTTP request with its body; the printer URI the IPP request
/// names, when it is a well-formed Get-Printer-Attributes.
async fn read_request<S: AsyncRead + Unpin>(s: &mut S) -> Option<(String, Option<String>)> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && buf.len() < 8192 {
        if s.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let path = head.split_whitespace().nth(1)?.to_owned();
    let len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await.ok()?;
    let uri = (body.len() > 8 && body[..2] == [1, 1] && body[2..4] == [0, 0x0B])
        .then(|| {
            let at = body.windows(11).position(|w| w == b"printer-uri")?;
            let n = u16::from_be_bytes([body[at + 11], body[at + 12]]) as usize;
            Some(String::from_utf8_lossy(&body[at + 13..at + 13 + n]).to_string())
        })
        .flatten();
    Some((path, uri))
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, path: &'static str, shown: Arc<Mutex<Shown>>) {
    let Some((asked, uri)) = read_request(&mut s).await else {
        return;
    };
    let (status, body) = if asked != path {
        ("404 Not Found", Vec::new())
    } else if let Some(uri) = uri {
        let mut st = shown.lock().unwrap();
        st.asked.push(uri);
        ("200 OK", st.answer())
    } else {
        ("400 Bad Request", Vec::new())
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(&body).await;
    let _ = s.shutdown().await;
}

/// A fake printer at `ip` on `port` (0: any), over TLS when a certificate
/// is given.
async fn printer(
    ip: &'static str,
    port: u16,
    path: &'static str,
    cert: Option<(&[u8], &[u8])>,
    shown: Arc<Mutex<Shown>>,
) -> (u16, JoinHandle<()>) {
    let acceptor = cert.map(|(c, k)| {
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(c.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(k.to_vec())),
            )
            .unwrap();
        TlsAcceptor::from(Arc::new(config))
    });
    let mut listener = TcpListener::bind((ip, port)).await;
    for _ in 0..40 {
        if listener.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        listener = TcpListener::bind((ip, port)).await;
    }
    let listener = listener.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            let shown = shown.clone();
            match &acceptor {
                None => drop(tokio::spawn(serve(s, path, shown))),
                Some(a) => {
                    let a = a.clone();
                    tokio::spawn(async move {
                        if let Ok(tls) = a.accept(s).await {
                            serve(tls, path, shown).await;
                        }
                    });
                }
            }
        }
    });
    (port, task)
}

fn inkjet() -> Arc<Mutex<Shown>> {
    Arc::new(Mutex::new(Shown {
        uuid: "4509a320-7ab2-4c5c-8f8a-6c2b8e7d1f30",
        model: "HP OfficeJet Pro 9010 series",
        state: 3,
        reasons: vec!["none"],
        names: vec![
            "Black Cartridge",
            "Cyan Cartridge",
            "Magenta Cartridge",
            "Yellow Cartridge",
            "Waste Ink",
        ],
        types: vec![
            "ink-cartridge",
            "ink-cartridge",
            "ink-cartridge",
            "ink-cartridge",
            "waste-ink",
        ],
        levels: vec![60, 8, 45, 30, 20],
        lows: vec![10, 10, 10, 10, 0],
        asked: Vec::new(),
    }))
}

fn laser() -> Arc<Mutex<Shown>> {
    Arc::new(Mutex::new(Shown {
        uuid: "6f1c2e3d-4a5b-46c7-8899-00aabbccddee",
        model: "Brother HL-L2350DW series",
        state: 3,
        reasons: vec!["none"],
        names: vec!["Black Toner"],
        types: vec!["toner-cartridge"],
        levels: vec![-3],
        lows: vec![5],
        asked: Vec::new(),
    }))
}

// ------------------------------------------------------------ fake SNMP agents

/// A value in a fake agent's MIB.
#[derive(Clone)]
enum V {
    Int(i64),
    Str(Vec<u8>),
    Oid(Vec<u32>),
    Counter(u32),
}

/// What a fake agent answers, and how.
struct Mib {
    values: BTreeMap<Vec<u32>, V>,
    community: &'static str,
    /// It answers SNMPv1 only, and drops SNMPv2c's messages.
    v1_only: bool,
    /// It answers nothing.
    silent: bool,
    /// Requests that reached it.
    asked: usize,
    /// GetBulkRequests answered with `tooBig`.
    too_big: usize,
}

/// Bindings at most in one answer: more is `tooBig`, as some agents do
/// with a GetBulkRequest.
const MAX_ANSWER_BINDINGS: usize = 30;

fn oid(s: &str) -> Vec<u32> {
    s.split('.').map(|a| a.parse().unwrap()).collect()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn ber(tag: u8, content: &[u8]) -> Vec<u8> {
    let n = content.len();
    let mut out = vec![tag];
    if n < 0x80 {
        out.push(n as u8);
    } else if n < 0x100 {
        out.extend([0x81, n as u8]);
    } else {
        out.extend([0x82, (n >> 8) as u8, n as u8]);
    }
    out.extend(content);
    out
}

fn ber_int(tag: u8, v: i64) -> Vec<u8> {
    let b = v.to_be_bytes();
    let mut i = 0;
    while i < 7 && ((b[i] == 0 && b[i + 1] < 0x80) || (b[i] == 0xFF && b[i + 1] >= 0x80)) {
        i += 1;
    }
    ber(tag, &b[i..])
}

fn ber_oid(o: &[u32]) -> Vec<u8> {
    let mut c = vec![(o[0] * 40 + o[1]) as u8];
    for &a in &o[2..] {
        let mut groups = vec![(a & 0x7F) as u8];
        let mut v = a >> 7;
        while v > 0 {
            groups.push((v & 0x7F) as u8 | 0x80);
            v >>= 7;
        }
        groups.reverse();
        c.extend(groups);
    }
    ber(0x06, &c)
}

fn ber_value(v: &V) -> Vec<u8> {
    match v {
        V::Int(n) => ber_int(0x02, *n),
        V::Str(b) => ber(0x04, b),
        V::Oid(o) => ber_oid(o),
        V::Counter(n) => ber_int(0x41, i64::from(*n)),
    }
}

/// One element: its tag, its content, and what follows it.
fn take(p: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *p.first()?;
    let first = *p.get(1)?;
    let (len, at) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let n = usize::from(first & 0x7F);
        let mut l = 0usize;
        for i in 0..n {
            l = l << 8 | usize::from(*p.get(2 + i)?);
        }
        (l, 2 + n)
    };
    Some((tag, p.get(at..at + len)?, p.get(at + len..)?))
}

fn int_of(c: &[u8]) -> i64 {
    let mut v: i64 = if c[0] & 0x80 != 0 { -1 } else { 0 };
    for &b in c {
        v = v << 8 | i64::from(b);
    }
    v
}

fn oid_of(c: &[u8]) -> Vec<u32> {
    let mut o = vec![u32::from(c[0] / 40), u32::from(c[0] % 40)];
    let mut v = 0u32;
    for &b in &c[1..] {
        v = v << 7 | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            o.push(v);
            v = 0;
        }
    }
    o
}

/// A request: version, community, PDU tag, request-id, the two numbers
/// after it, and the names asked.
struct Asked {
    version: i64,
    community: Vec<u8>,
    pdu: u8,
    id: i64,
    a: i64,
    b: i64,
    oids: Vec<Vec<u32>>,
}

fn asked(p: &[u8]) -> Option<Asked> {
    let (0x30, msg, _) = take(p)? else { return None };
    let (_, version, rest) = take(msg)?;
    let (_, community, rest) = take(rest)?;
    let (pdu, body, _) = take(rest)?;
    let (_, id, rest) = take(body)?;
    let (_, a, rest) = take(rest)?;
    let (_, b, rest) = take(rest)?;
    let (_, mut list, _) = take(rest)?;
    let mut oids = Vec::new();
    while !list.is_empty() {
        let (_, vb, r) = take(list)?;
        list = r;
        let (_, o, _) = take(vb)?;
        oids.push(oid_of(o));
    }
    Some(Asked {
        version: int_of(version),
        community: community.to_vec(),
        pdu,
        id: int_of(id),
        a: int_of(a),
        b: int_of(b),
        oids,
    })
}

fn response(r: &Asked, status: i64, index: i64, bindings: &[(Vec<u32>, Vec<u8>)]) -> Vec<u8> {
    let mut list = Vec::new();
    for (o, v) in bindings {
        let mut vb = ber_oid(o);
        vb.extend(v);
        list.extend(ber(0x30, &vb));
    }
    let mut body = ber_int(0x02, r.id);
    body.extend(ber_int(0x02, status));
    body.extend(ber_int(0x02, index));
    body.extend(ber(0x30, &list));
    let mut msg = ber_int(0x02, r.version);
    msg.extend(ber(0x04, &r.community));
    msg.extend(ber(0xA2, &body));
    ber(0x30, &msg)
}

impl Mib {
    fn next(&self, o: &[u32]) -> Option<(Vec<u32>, V)> {
        self.values
            .range((Excluded(o.to_vec()), Unbounded))
            .next()
            .map(|(k, v)| (k.clone(), v.clone()))
    }

    /// The answer to one datagram, as RFC 3416 (and RFC 1157 for SNMPv1)
    /// has it; none for a message it drops.
    fn answer(&mut self, p: &[u8]) -> Option<Vec<u8>> {
        let r = asked(p)?;
        self.asked += 1;
        if self.silent
            || r.community != self.community.as_bytes()
            || r.version > 1
            || (r.version == 1 && self.v1_only)
        {
            return None;
        }
        let v1 = r.version == 0;
        let null = vec![0x05, 0x00];
        let echo: Vec<(Vec<u32>, Vec<u8>)> = r.oids.iter().map(|o| (o.clone(), null.clone())).collect();
        // SNMPv1's noSuchName names the binding at fault.
        let no_such_name = |i: usize| Some(response(&r, 2, i as i64 + 1, &echo));
        let mut out = Vec::new();
        match r.pdu {
            0xA0 => {
                for (i, o) in r.oids.iter().enumerate() {
                    match self.values.get(o) {
                        Some(v) => out.push((o.clone(), ber_value(v))),
                        None if v1 => return no_such_name(i),
                        None => out.push((o.clone(), vec![0x80, 0x00])),
                    }
                }
            }
            0xA1 => {
                for (i, o) in r.oids.iter().enumerate() {
                    match self.next(o) {
                        Some((k, v)) => out.push((k, ber_value(&v))),
                        None if v1 => return no_such_name(i),
                        None => out.push((o.clone(), vec![0x82, 0x00])),
                    }
                }
            }
            0xA5 if !v1 => {
                let n = r.a.max(0) as usize;
                for o in r.oids.iter().take(n) {
                    match self.next(o) {
                        Some((k, v)) => out.push((k, ber_value(&v))),
                        None => out.push((o.clone(), vec![0x82, 0x00])),
                    }
                }
                let mut at: Vec<Vec<u32>> = r.oids.iter().skip(n).cloned().collect();
                for _ in 0..r.b.max(0) {
                    for c in at.iter_mut() {
                        match self.next(c) {
                            Some((k, v)) => {
                                out.push((k.clone(), ber_value(&v)));
                                *c = k;
                            }
                            None => out.push((c.clone(), vec![0x82, 0x00])),
                        }
                    }
                }
                if out.len() > MAX_ANSWER_BINDINGS {
                    self.too_big += 1;
                    return Some(response(&r, 1, 0, &echo));
                }
            }
            _ => return None,
        }
        Some(response(&r, 0, 0, &out))
    }
}

/// A fake agent at `ip` on `port` (0: any).
async fn agent(ip: &'static str, port: u16, mib: Arc<Mutex<Mib>>) -> (u16, JoinHandle<()>) {
    let socket = UdpSocket::bind((ip, port)).await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                return;
            };
            let answer = mib.lock().unwrap().answer(&buf[..n]);
            if let Some(a) = answer {
                let _ = socket.send_to(&a, from).await;
            }
        }
    });
    (port, task)
}

/// One row of the Printer MIB's supplies table: class, type, description,
/// max capacity, level.
fn supply(
    values: &mut BTreeMap<Vec<u32>, V>,
    index: u32,
    class: i64,
    kind: i64,
    name: &str,
    max: i64,
    level: i64,
) {
    let col = |c: u32| oid(&format!("1.3.6.1.2.1.43.11.1.1.{c}.1.{index}"));
    values.insert(col(4), V::Int(class));
    values.insert(col(5), V::Int(kind));
    values.insert(col(6), V::Str(name.as_bytes().to_vec()));
    values.insert(col(8), V::Int(max));
    values.insert(col(9), V::Int(level));
}

fn marker(values: &mut BTreeMap<Vec<u32>, V>, unit: i64, life: u32) {
    values.insert(oid("1.3.6.1.2.1.43.10.2.1.3.1.1"), V::Int(unit));
    values.insert(oid("1.3.6.1.2.1.43.10.2.1.4.1.1"), V::Counter(life));
}

/// A Brother HL-L2340DW's answers: its counters and maintenance values as
/// the `brother` library recorded them (`hl-l2340dw.json`), with the
/// closing 0xFF; the Printer MIB's toner and drum.
fn brother_agent() -> Arc<Mutex<Mib>> {
    let mut values = BTreeMap::new();
    values.insert(oid("1.3.6.1.2.1.1.2.0"), V::Oid(oid("1.3.6.1.4.1.2435.2.3.9.1")));
    marker(&mut values, 7, 1279);
    supply(&mut values, 1, 3, 21, "Black Toner Cartridge", 100, -3);
    supply(&mut values, 2, 3, 9, "Drum Unit", 12000, 11040);
    values.insert(
        oid("1.3.6.1.4.1.2435.2.3.9.4.2.1.5.5.10.0"),
        V::Str(hex("000104000003daff")),
    );
    values.insert(
        oid("1.3.6.1.4.1.2435.2.3.9.4.2.1.5.5.8.0"),
        V::Str(hex(concat!(
            "63010400000001",
            "110104000003da",
            "410104000023f0",
            "31010400000001",
            "6f010400001d4c",
            "81010400000050",
            "8601040000000a",
            "ff"
        ))),
    );
    Arc::new(Mutex::new(Mib {
        values,
        community: "public",
        v1_only: false,
        silent: false,
        asked: 0,
        too_big: 0,
    }))
}

/// An inkjet with the Printer MIB alone, over SNMPv1 with the community
/// `office`: its four inks, its waste ink, its printhead.
fn inkjet_agent() -> Arc<Mutex<Mib>> {
    let mut values = BTreeMap::new();
    values.insert(oid("1.3.6.1.2.1.1.2.0"), V::Oid(oid("1.3.6.1.4.1.11.2.3.9.1")));
    marker(&mut values, 7, 4321);
    for (i, name) in [
        "Black Cartridge",
        "Cyan Cartridge",
        "Magenta Cartridge",
        "Yellow Cartridge",
    ]
    .iter()
    .enumerate()
    {
        supply(&mut values, i as u32 + 1, 3, 6, name, 100, 50);
    }
    supply(&mut values, 5, 4, 8, "Waste Ink", 100, 20);
    supply(&mut values, 6, 3, 1, "Printhead", -2, -3);
    Arc::new(Mutex::new(Mib {
        values,
        community: "office",
        v1_only: true,
        silent: false,
        asked: 0,
        too_big: 0,
    }))
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
}

impl Core {
    async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                return Core {
                    ws: ws_client(s).await.unwrap(),
                    next: 1,
                    seen: Vec::new(),
                    unread: VecDeque::new(),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
            .await
            .expect("a message within 15 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
            self.seen.push((method.clone(), params.clone()));
            self.unread.push_back(self.seen.len() - 1);
        }
        m
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            match self.read().await {
                Incoming::Response { id: got, result } if got == id => return Ok(result),
                Incoming::Error { id: Some(got), error } if got == id => return Err(error),
                _ => {}
            }
        }
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return self.seen[i].1.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    async fn moved(&mut self, flow: &Value) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == *flow).await["step"].clone()
    }

    async fn step(&mut self, flow: &Value, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// The `add` conversation by address; returns the step it ends with.
    async fn add(&mut self, input: Value) -> Value {
        let s = self.ok("setup.start", json!({"flow": "add"})).await;
        let flow = s["flow_id"].clone();
        let pick = self.moved(&flow).await;
        assert_eq!(pick["kind"], "choice", "{pick}");
        let form = self.step(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["kind"], "form", "{form}");
        let s = self.step(&flow, input).await;
        assert_eq!(s["kind"], "progress", "{s}");
        self.moved(&flow).await
    }
}

fn reading<'a>(params: &'a Value, device: &str, part: &str, value: &str) -> Option<&'a Value> {
    params["readings"]
        .as_array()?
        .iter()
        .find(|r| r["device"] == device && r["part"] == part && r["value"] == value)
}

/// The module, asking agents over SNMP on `snmp_port`.
fn start(dir: &Path, snmp_port: u16, more: &[&str]) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "printer");
    let port = snmp_port.to_string();
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--discovery-ms",
            "300",
            "--interval-ms",
            "300",
            "--snmp-port",
            &port,
        ]
        .iter()
        .chain(more)
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_printer::run(args)))
}

/// A UDP port nothing listens on.
fn closed_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "printer");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-printer-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_printers_and_reads_them() {
    let ink = inkjet();
    let (ink_port, ink_task) = printer("127.0.0.1", 0, "/ipp/print", None, ink.clone()).await;
    let dir = temp();
    // No agent answers SNMP: the printers are read over IPP alone.
    let no_snmp = closed_port();
    let (endpoint, module) = start(&dir, no_snmp, &[]);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // ------------------------------------------------ an inkjet over IPP
    // A path that is not the printer's is said so.
    let s = core
        .add(json!({"address": format!("127.0.0.1:{ink_port}"), "path": "printers/none"}))
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        s["text"].as_str().unwrap().contains("No printer answered IPP"),
        "{s}"
    );
    // Without a path the usual one is found.
    let s = core
        .add(json!({"address": format!("127.0.0.1:{ink_port}")}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(s["title"], "Added HP OfficeJet Pro 9010 series [office]");
    assert_eq!(
        s["text"],
        format!(
            "Reached at 127.0.0.1:{ink_port} over IPP; its state and supplies are read every 60 seconds."
        )
    );
    assert_eq!(
        ink.lock().unwrap().asked.last().unwrap(),
        &format!("ipp://127.0.0.1:{ink_port}/ipp/print")
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == INKJET)
        .await;
    let dev = &added["added"][0];
    assert_eq!(dev["kind"], "printer");
    assert_eq!(dev["maker"], "HP");
    assert_eq!(dev["model"], "OfficeJet Pro 9010 series");
    assert_eq!(dev["versions"]["software"], "2311A");
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(
        parts,
        vec!["main", "supply_0", "supply_1", "supply_2", "supply_3"]
    );
    assert_eq!(dev["parts"][2]["label"], "Cyan Cartridge");
    // No page count without SNMP.
    assert_eq!(dev["parts"][0]["capabilities"][0].get("values"), None);
    let p = core
        .wait("values.changed", |p| {
            reading(p, INKJET, "main", "state").is_some()
        })
        .await;
    assert_eq!(reading(&p, INKJET, "main", "state").unwrap()["data"], "idle");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(reading(&values, INKJET, "main", "reasons").unwrap()["data"], "");
    assert_eq!(
        reading(&values, INKJET, "supply_1", "level").unwrap()["data"],
        8.0
    );
    assert_eq!(
        reading(&values, INKJET, "supply_1", "state").unwrap()["data"],
        "low"
    );
    assert_eq!(
        reading(&values, INKJET, "supply_0", "state").unwrap()["data"],
        "ok"
    );

    // ------------------------------------------------ read on its timer
    {
        let mut st = ink.lock().unwrap();
        st.state = 5;
        st.reasons = vec!["media-empty-error", "marker-supply-low-warning"];
        st.levels[2] = 0;
    }
    core.wait("values.changed", |p| {
        reading(p, INKJET, "main", "state").is_some_and(|r| r["data"] == "stopped")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, INKJET, "main", "reasons").unwrap()["data"],
        "Out of paper; Ink or toner low"
    );
    assert_eq!(
        reading(&values, INKJET, "supply_2", "state").unwrap()["data"],
        "empty"
    );
    assert!(reading(&values, INKJET, "main", "pages").is_none());
    // A command is refused: a printer takes none here.
    let e = core
        .call(
            "command",
            json!({"op": "op_1", "device": INKJET, "part": "main", "capability": "printer",
                "command": "print", "args": {}, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);

    // ------------------------------------------------ switched off and on again
    ink_task.abort();
    let _ = ink_task.await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == INKJET && p["updated"][0]["availability"] == "offline"
    })
    .await;
    let (_, ink_task) = printer("127.0.0.1", ink_port, "/ipp/print", None, ink.clone()).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == INKJET && p["updated"][0]["availability"] == "online"
    })
    .await;

    // ------------------------------------------------ a laser over IPPS only
    let toner = laser();
    let (tls_port, tls_task) = printer("127.0.0.1", 0, "/ipp/print", Some((EC, EC_KEY)), toner.clone()).await;
    let s = core
        .add(json!({"address": format!("127.0.0.1:{tls_port}")}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().contains("over IPP over TLS"), "{s}");
    assert_eq!(
        toner.lock().unwrap().asked.last().unwrap(),
        &format!("ipps://127.0.0.1:{tls_port}/ipp/print")
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == LASER)
        .await;
    // Its toner says only that some is left: a state, no level.
    assert_eq!(
        added["added"][0]["parts"][1]["capabilities"][0].get("values"),
        None
    );
    core.wait("values.changed", |p| {
        reading(p, LASER, "supply_0", "state").is_some_and(|r| r["data"] == "ok")
    })
    .await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(text.contains("\"pin\""), "{text}");
    // It shows another certificate: not trusted, and offline.
    tls_task.abort();
    let _ = tls_task.await;
    let (_, tls_task) = printer(
        "127.0.0.1",
        tls_port,
        "/ipp/print",
        Some((RSA, RSA_KEY)),
        toner.clone(),
    )
    .await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["device"] == LASER && p["updated"][0]["availability"] == "offline"
    })
    .await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "degraded", "{h}");
    assert!(h["detail"].as_str().unwrap().contains(LASER), "{h}");

    // ------------------------------------------------ a restart, removal
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let asked = ink.lock().unwrap().asked.len();
    let (endpoint, module) = start(&dir, no_snmp, &[]);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 2);
    core.wait("values.changed", |p| {
        reading(p, INKJET, "main", "state").is_some()
    })
    .await;
    assert!(ink.lock().unwrap().asked.len() > asked);
    core.ok("device.remove", json!({"device": LASER})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == LASER).await;
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(!text.contains(LASER) && text.contains(INKJET));
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    assert!(
        b["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "devices.json")
    );
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    ink_task.abort();
    tls_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

fn parts(dev: &Value) -> Vec<&str> {
    dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect()
}

fn device<'a>(inv: &'a Value, id: &str) -> &'a Value {
    inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == id)
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn snmp_adds_the_page_count_and_the_units_ipp_does_not_list() {
    // A Brother laser at 127.0.0.1 and an inkjet at 127.0.0.2, each
    // answering IPP and SNMP on its own address; the agents on one port.
    let toner = laser();
    let (laser_port, laser_task) = printer("127.0.0.1", 0, "/ipp/print", None, toner.clone()).await;
    let ink = inkjet();
    let (ink_port, ink_task) = printer("127.0.0.2", 0, "/ipp/print", None, ink.clone()).await;
    let brother = brother_agent();
    let (snmp_port, brother_task) = agent("127.0.0.1", 0, brother.clone()).await;
    let hp = inkjet_agent();
    let (_, hp_task) = agent("127.0.0.2", snmp_port, hp.clone()).await;
    let dir = temp();
    let (endpoint, module) = start(&dir, snmp_port, &["--snmp-retry-ms", "3000"]);
    let (mut core, _) = begin(&endpoint).await;

    // ------------------------------------------------ a Brother over SNMPv2c
    let s = core
        .add(json!({"address": format!("127.0.0.1:{laser_port}")}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(
        s["text"],
        format!(
            "Reached at 127.0.0.1:{laser_port} over IPP and SNMP; its state, supplies and page count are read every 60 seconds."
        )
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == LASER)
        .await;
    let dev = &added["added"][0];
    // Its toner as IPP lists it; its drum from Brother's maintenance
    // values, in place of the Printer MIB's.
    assert_eq!(parts(dev), vec!["main", "supply_0", "drum"]);
    assert_eq!(dev["parts"][0]["capabilities"][0]["values"], json!(["pages"]));
    assert_eq!(dev["parts"][1]["label"], "Black Toner");
    assert_eq!(dev["parts"][2]["label"], "Drum Unit");
    assert_eq!(dev["parts"][2]["capabilities"][0]["capability"], "supply_level");
    assert_eq!(dev["parts"][2]["capabilities"][0]["values"], json!(["level"]));
    core.wait("values.changed", |p| {
        reading(p, LASER, "drum", "level").is_some_and(|r| r["data"] == 92.0)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    // Brother's own count, not the Printer MIB's life count (1279).
    assert_eq!(reading(&values, LASER, "main", "pages").unwrap()["data"], 986.0);
    assert_eq!(reading(&values, LASER, "drum", "state").unwrap()["data"], "ok");
    assert_eq!(reading(&values, LASER, "main", "state").unwrap()["data"], "idle");

    // ------------------------------------------------ the Printer MIB over SNMPv1
    let s = core
        .add(json!({"address": format!("127.0.0.2:{ink_port}"), "community": "office"}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().contains("over IPP and SNMP"), "{s}");
    assert!(!s["text"].as_str().unwrap().contains("office"), "{s}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == INKJET)
        .await;
    let dev = &added["added"][0];
    // The inks as IPP lists them; the waste ink is a container; the
    // printhead is the Printer MIB's alone, with "some left".
    assert_eq!(
        parts(dev),
        vec![
            "main",
            "supply_0",
            "supply_1",
            "supply_2",
            "supply_3",
            "supply_mib_6"
        ]
    );
    assert_eq!(dev["parts"][5]["label"], "Printhead");
    assert_eq!(dev["parts"][5]["capabilities"][0].get("values"), None);
    core.wait("values.changed", |p| {
        reading(p, INKJET, "main", "pages").is_some_and(|r| r["data"] == 4321.0)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(
        reading(&values, INKJET, "supply_mib_6", "state").unwrap()["data"],
        "ok"
    );
    let text = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(text.contains("\"community\": \"office\""), "{text}");
    assert_eq!(text.matches("\"community\"").count(), 1, "public is not written");

    // ------------------------------------------------ the Brother stops answering SNMP
    brother.lock().unwrap().silent = true;
    core.wait("values.changed", |p| {
        reading(p, LASER, "drum", "level").is_some_and(|r| r["data"].is_null())
    })
    .await;
    // What came before is not waited for again.
    core.unread.clear();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    let drum = reading(&values, LASER, "drum", "level").unwrap();
    assert_eq!(drum["quality"], "unavailable", "{drum}");
    assert!(reading(&values, LASER, "main", "pages").unwrap()["data"].is_null());
    // Still read over IPP, and online.
    core.wait("values.changed", |p| {
        reading(p, LASER, "main", "state").is_some_and(|r| r["data"] == "idle")
    })
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(device(&inv, LASER)["availability"], "online");
    assert_eq!(parts(device(&inv, LASER)), vec!["main", "supply_0", "drum"]);
    // Not asked over SNMP for a while.
    let asked = brother.lock().unwrap().asked;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(brother.lock().unwrap().asked, asked);
    // Asked again once the pause is over; it answers.
    brother.lock().unwrap().silent = false;
    core.wait("values.changed", |p| {
        reading(p, LASER, "drum", "level").is_some_and(|r| r["data"] == 92.0)
    })
    .await;
    assert!(brother.lock().unwrap().asked > asked);

    // ------------------------------------------------ described the same after a restart
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (endpoint, module) = start(&dir, snmp_port, &[]);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(parts(device(&inv, LASER)), vec!["main", "supply_0", "drum"]);
    assert_eq!(parts(device(&inv, INKJET)).last(), Some(&"supply_mib_6"));
    core.wait("values.changed", |p| {
        reading(p, INKJET, "supply_mib_6", "state").is_some()
    })
    .await;

    // ------------------------------------------------ the Printer MIB alone over SNMPv2c
    // Without Brother's own values (its counters, its maintenance) the
    // supplies table walked with GetBulkRequest gives the drum, named as
    // the printer names it, and the life count the pages.
    brother
        .lock()
        .unwrap()
        .values
        .retain(|k, _| !k.starts_with(&[1, 3, 6, 1, 4, 1, 2435, 2, 3, 9, 4]));
    let up = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["device"] == LASER
                && p["updated"][0]["parts"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x["part"] == "supply_mib_2"))
        })
        .await;
    let dev = &up["updated"][0];
    assert_eq!(parts(dev), vec!["main", "supply_0", "supply_mib_2"]);
    assert_eq!(dev["parts"][2]["label"], "Drum Unit");
    core.wait("values.changed", |p| {
        reading(p, LASER, "supply_mib_2", "level").is_some_and(|r| r["data"] == 92.0)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let values = core.ok("values.snapshot", json!({})).await;
    assert_eq!(reading(&values, LASER, "main", "pages").unwrap()["data"], 1279.0);
    // It asked for fewer rows at a time when the agent found the answer too big.
    assert!(brother.lock().unwrap().too_big > 0);
    core.ok("shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    for t in [laser_task, ink_task, brother_task, hp_task] {
        t.abort();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
