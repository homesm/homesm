//! Fake TVs on this machine, each answering as its protocol's descriptions
//! say: an LG TV on 127.0.0.2, a Samsung TV on 127.0.0.3, an Android TV on
//! 127.0.0.4, and an SSDP responder for the first two. Each records what it
//! was sent; the tests read and change their state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_tv::identity::Identity;
use homesm_tv::proto::{self, PairingMessage, RemoteMessage};
use prost::Message as _;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

pub const LG_HOST: &str = "127.0.0.2";
pub const SAMSUNG_HOST: &str = "127.0.0.3";
pub const ANDROID_HOST: &str = "127.0.0.4";
pub const LG_MAC: &str = "a8:23:7f:12:34:56";
pub const SAMSUNG_MAC: &str = "64:1c:b0:12:34:56";

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Debug)]
struct AnyClient {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A TLS acceptor with this identity; asking for a client certificate when
/// `clients`.
pub fn acceptor(id: &Identity, clients: bool) -> TlsAcceptor {
    let provider = homesm_tls::Link::Outside.provider();
    let b = homesm_tls::Link::Outside.server().unwrap();
    let b = if clients {
        b.with_client_cert_verifier(Arc::new(AnyClient { provider }))
    } else {
        b.with_no_client_auth()
    };
    let config = b
        .with_single_cert(
            vec![CertificateDer::from(id.cert.clone())],
            PrivateKeyDer::Pkcs8(id.key.clone().into()),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// A port on `host` where nothing listens.
pub async fn free_port(host: &str) -> u16 {
    let l = TcpListener::bind((host, 0)).await.unwrap();
    l.local_addr().unwrap().port()
}

/// Answers one plain HTTP request with `body` from `answer`, or drops it.
async fn http_once<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, answer: impl FnOnce(&str) -> Option<String>) {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
        if s.read_exact(&mut b).await.is_err() {
            return;
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let Some(body) = answer(&path) else { return };
    let r = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(r.as_bytes()).await;
    let _ = s.shutdown().await;
}

// ---------------------------------------------------------------- LG

#[derive(Debug, Default)]
pub struct LgState {
    /// Off: connections are dropped at once.
    pub on: bool,
    pub prompts: usize,
    pub keys: Vec<String>,
    pub buttons: Vec<String>,
    pub requests: Vec<String>,
    pub volume: i64,
    pub muted: bool,
    pub app: String,
}

pub struct Lg {
    pub tls_port: u16,
    pub plain_port: u16,
    pub desc_port: u16,
    pub state: Arc<Mutex<LgState>>,
}

type Ws<S> = tokio_tungstenite::WebSocketStream<S>;

async fn send<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut Ws<S>, v: Value) {
    let _ = ws.send(Message::text(v.to_string())).await;
}

impl Lg {
    pub async fn start(id: &Identity) -> Lg {
        let tls = TcpListener::bind((LG_HOST, 0)).await.unwrap();
        let desc = TcpListener::bind((LG_HOST, 0)).await.unwrap();
        let tls_port = tls.local_addr().unwrap().port();
        let desc_port = desc.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(LgState {
            on: true,
            volume: 12,
            app: "com.webos.app.livetv".into(),
            ..Default::default()
        }));
        let acc = acceptor(id, false);
        let st = state.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = tls.accept().await {
                tokio::spawn(lg_conn(tcp, acc.clone(), st.clone(), tls_port));
            }
        });
        tokio::spawn(async move {
            while let Ok((tcp, _)) = desc.accept().await {
                tokio::spawn(http_once(tcp, |_| {
                    Some(
                        "<?xml version=\"1.0\"?><root><device><friendlyName>Living room TV</friendlyName>\
                         <manufacturer>LG Electronics</manufacturer><modelName>OLED55C9PLA</modelName></device></root>"
                            .into(),
                    )
                }));
            }
        });
        Lg {
            tls_port,
            plain_port: free_port(LG_HOST).await,
            desc_port,
            state,
        }
    }
}

async fn lg_conn(tcp: TcpStream, acc: TlsAcceptor, st: Arc<Mutex<LgState>>, port: u16) {
    if !lock(&st).on {
        return;
    }
    let Ok(tls) = acc.accept(tcp).await else { return };
    let path = Arc::new(Mutex::new(String::new()));
    let p = path.clone();
    let cb = move |req: &Request, resp: Response| {
        *lock(&p) = req.uri().path().to_owned();
        Ok(resp)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tls, cb).await else {
        return;
    };
    if lock(&path).ends_with("netinput.pointer.sock") {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m
                && let Some(name) = t.as_str().lines().find_map(|l| l.strip_prefix("name:"))
            {
                lock(&st).buttons.push(name.to_owned());
            }
        }
        return;
    }
    let mut subs: HashMap<String, Value> = HashMap::new();
    let push = |subs: &HashMap<String, Value>, uri: &str, payload: Value| {
        subs.get(&format!("ssap://{uri}"))
            .map(|id| json!({"type": "response", "id": id, "payload": payload}))
    };
    let volume = |s: &LgState| json!({"volumeStatus": {"volume": s.volume, "muteStatus": s.muted}, "returnValue": true});
    loop {
        let Some(Ok(msg)) = ws.next().await else { return };
        let Message::Text(t) = msg else { continue };
        let v: Value = serde_json::from_str(t.as_str()).unwrap();
        let id = v["id"].clone();
        let uri = v["uri"].as_str().unwrap_or_default().to_owned();
        match v["type"].as_str().unwrap_or_default() {
            "hello" => {
                send(&mut ws, json!({"type": "hello", "id": id, "payload": {"protocolVersion": 1, "deviceUUID": "lg-uuid-1"}})).await;
            }
            "register" => {
                let given = v["payload"]["client-key"].as_str().map(str::to_owned);
                let known = given.as_ref().is_some_and(|k| lock(&st).keys.contains(k));
                let key = if known {
                    given.unwrap_or_default()
                } else {
                    lock(&st).prompts += 1;
                    send(&mut ws, json!({"type": "response", "id": id, "payload": {"pairingType": "PROMPT", "returnValue": true}})).await;
                    if given.is_some() {
                        // A kept key the TV no longer knows: it waits for the person.
                        continue;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let k = format!("LGKEY-{}", lock(&st).prompts);
                    lock(&st).keys.push(k.clone());
                    k
                };
                send(
                    &mut ws,
                    json!({"type": "registered", "id": id, "payload": {"client-key": key}}),
                )
                .await;
            }
            "subscribe" => {
                subs.insert(uri.clone(), id.clone());
                let payload = {
                    let s = lock(&st);
                    match uri.trim_start_matches("ssap://") {
                        "com.webos.service.tvpower/power/getPowerState" => {
                            json!({"state": "Active", "returnValue": true})
                        }
                        "audio/getVolume" => volume(&s),
                        "audio/getStatus" => {
                            json!({"mute": s.muted, "volume": s.volume, "returnValue": true})
                        }
                        "com.webos.applicationManager/getForegroundAppInfo" => {
                            json!({"appId": s.app, "returnValue": true})
                        }
                        "com.webos.applicationManager/listLaunchPoints" => json!({"launchPoints": [
                        {"id": "com.webos.app.livetv", "title": "Live TV"},
                        {"id": "netflix", "title": "Netflix"},
                        {"id": "youtube.leanback.v4", "title": "YouTube"}
                    ], "returnValue": true}),
                        "tv/getExternalInputList" => json!({"devices": [
                        {"id": "HDMI_1", "label": "HDMI 1", "appId": "com.webos.app.hdmi1"},
                        {"id": "HDMI_2", "label": "PlayStation", "appId": "com.webos.app.hdmi2"}
                    ], "returnValue": true}),
                        "com.webos.media/getForegroundAppInfo" => {
                            json!({"foregroundAppInfo": [], "returnValue": true})
                        }
                        _ => json!({"returnValue": false, "errorText": "no such subscription"}),
                    }
                };
                send(&mut ws, json!({"type": "response", "id": id, "payload": payload})).await;
            }
            "request" => {
                let short = uri.trim_start_matches("ssap://").to_owned();
                lock(&st).requests.push(short.clone());
                let p = &v["payload"];
                let ok = json!({"returnValue": true});
                let (answer, pushes): (Value, Vec<Option<Value>>) = match short.as_str() {
                    "system/getSystemInfo" => {
                        (json!({"modelName": "OLED55C9PLA", "returnValue": true}), vec![])
                    }
                    "com.webos.service.update/getCurrentSWInformation" => (
                        json!({"product_name": "webOSTV 4.5", "major_ver": "05", "minor_ver": "30.25", "returnValue": true}),
                        vec![],
                    ),
                    "com.webos.service.connectionmanager/getinfo" => (
                        json!({"wiredInfo": {"macAddress": LG_MAC}, "wifiInfo": {"macAddress": "a8:23:7f:12:34:57"}, "returnValue": true}),
                        vec![],
                    ),
                    "com.webos.service.networkinput/getPointerInputSocket" => (
                        json!({"socketPath": format!("wss://{LG_HOST}:{port}/resources/f00d/netinput.pointer.sock"), "returnValue": true}),
                        vec![],
                    ),
                    "audio/setVolume" => {
                        let mut s = lock(&st);
                        s.volume = p["volume"].as_i64().unwrap_or(0);
                        (ok, vec![push(&subs, "audio/getVolume", volume(&s))])
                    }
                    "audio/setMute" => {
                        let mut s = lock(&st);
                        s.muted = p["mute"].as_bool().unwrap_or(false);
                        (ok, vec![push(&subs, "audio/getVolume", volume(&s))])
                    }
                    "system.launcher/launch" => {
                        let app = p["id"].as_str().unwrap_or_default().to_owned();
                        lock(&st).app = app.clone();
                        (
                            ok,
                            vec![push(
                                &subs,
                                "com.webos.applicationManager/getForegroundAppInfo",
                                json!({"appId": app, "returnValue": true}),
                            )],
                        )
                    }
                    "tv/switchInput" => {
                        let app = match p["inputId"].as_str() {
                            Some("HDMI_2") => "com.webos.app.hdmi2",
                            _ => "com.webos.app.hdmi1",
                        };
                        lock(&st).app = app.into();
                        (
                            ok,
                            vec![push(
                                &subs,
                                "com.webos.applicationManager/getForegroundAppInfo",
                                json!({"appId": app, "returnValue": true}),
                            )],
                        )
                    }
                    "media.controls/play" => (
                        ok,
                        vec![push(
                            &subs,
                            "com.webos.media/getForegroundAppInfo",
                            json!({"foregroundAppInfo": [{"appId": "netflix", "playState": "playing"}], "returnValue": true}),
                        )],
                    ),
                    "system/turnOff" => {
                        send(&mut ws, json!({"type": "response", "id": id, "payload": ok})).await;
                        if let Some(m) = push(
                            &subs,
                            "com.webos.service.tvpower/power/getPowerState",
                            json!({"state": "Suspend", "returnValue": true}),
                        ) {
                            send(&mut ws, m).await;
                        }
                        lock(&st).on = false;
                        let _ = ws.close(None).await;
                        return;
                    }
                    _ => (
                        json!({"returnValue": false, "errorText": "404 no such service or method"}),
                        vec![],
                    ),
                };
                send(&mut ws, json!({"type": "response", "id": id, "payload": answer})).await;
                for m in pushes.into_iter().flatten() {
                    send(&mut ws, m).await;
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- SSDP

/// Answers searches for LG and Samsung TVs.
pub async fn ssdp(lg_desc: u16, samsung_rest: u16) -> u16 {
    let s = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let port = s.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        loop {
            let Ok((n, from)) = s.recv_from(&mut buf).await else {
                return;
            };
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            let answer = if text.contains("ST: urn:lge-com:service:webos-second-screen:1") {
                format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: http://{LG_HOST}:{lg_desc}/desc.xml\r\n\
                     SERVER: WebOS/4.1.0 UPnP/1.0\r\nST: urn:lge-com:service:webos-second-screen:1\r\n\
                     USN: uuid:lg-tv-1::urn:lge-com:service:webos-second-screen:1\r\n\r\n"
                )
            } else if text.contains("ST: urn:samsung.com:device:RemoteControlReceiver:1") {
                format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: http://{SAMSUNG_HOST}:{samsung_rest}/smp_2_\r\n\
                     ST: urn:samsung.com:device:RemoteControlReceiver:1\r\n\
                     USN: uuid:samsung-tv-1::urn:samsung.com:device:RemoteControlReceiver:1\r\n\r\n"
                )
            } else {
                continue;
            };
            let _ = s.send_to(answer.as_bytes(), from).await;
        }
    });
    port
}

// ---------------------------------------------------------------- Samsung

#[derive(Debug, Default)]
pub struct SamsungState {
    pub on: bool,
    pub prompts: usize,
    pub tokens: Vec<String>,
    pub keys: Vec<String>,
    pub launched: Vec<String>,
    /// The name each remote connection gave.
    pub names: Vec<String>,
}

pub struct Samsung {
    pub rest_port: u16,
    pub tls_port: u16,
    pub state: Arc<Mutex<SamsungState>>,
}

fn samsung_info(on: bool, rest: u16) -> String {
    json!({
        "device": {
            "FrameTVSupport": "false", "OS": "Tizen", "PowerState": if on { "on" } else { "standby" },
            "TokenAuthSupport": "true", "id": "uuid:samsung-tv-1", "modelName": "QE55Q80TATXZG",
            "name": "[TV] Samsung Q80 Series (55)", "networkType": "wired", "type": "Samsung SmartTV",
            "wifiMac": SAMSUNG_MAC.to_uppercase()
        },
        "id": "uuid:samsung-tv-1", "name": "[TV] Samsung Q80 Series (55)", "type": "Samsung SmartTV",
        "uri": format!("http://{SAMSUNG_HOST}:{rest}/api/v2/"), "version": "2.0.25"
    })
    .to_string()
}

impl Samsung {
    pub async fn start(id: &Identity) -> Samsung {
        let rest = TcpListener::bind((SAMSUNG_HOST, 0)).await.unwrap();
        let tls = TcpListener::bind((SAMSUNG_HOST, 0)).await.unwrap();
        let rest_port = rest.local_addr().unwrap().port();
        let tls_port = tls.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(SamsungState {
            on: true,
            ..Default::default()
        }));
        let st = state.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = rest.accept().await {
                let st = st.clone();
                tokio::spawn(http_once(tcp, move |path| {
                    (path == "/api/v2/").then(|| samsung_info(lock(&st).on, rest_port))
                }));
            }
        });
        let acc = acceptor(id, false);
        let st = state.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = tls.accept().await {
                tokio::spawn(samsung_conn(tcp, acc.clone(), st.clone()));
            }
        });
        Samsung {
            rest_port,
            tls_port,
            state,
        }
    }
}

async fn samsung_conn(tcp: TcpStream, acc: TlsAcceptor, st: Arc<Mutex<SamsungState>>) {
    let Ok(tls) = acc.accept(tcp).await else { return };
    let query = Arc::new(Mutex::new(String::new()));
    let q = query.clone();
    let cb = move |req: &Request, resp: Response| {
        *lock(&q) = req.uri().query().unwrap_or_default().to_owned();
        Ok(resp)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tls, cb).await else {
        return;
    };
    let query = lock(&query).clone();
    let param = |k: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .map(str::to_owned)
    };
    lock(&st).names.push(param("name").unwrap_or_default());
    let given = param("token");
    let known = given.as_ref().is_some_and(|t| lock(&st).tokens.contains(t));
    if known {
        send(
            &mut ws,
            json!({"event": "ms.channel.connect", "data": {"id": "c1", "clients": []}}),
        )
        .await;
    } else {
        lock(&st).prompts += 1;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let token = format!("5123456{}", lock(&st).prompts);
        lock(&st).tokens.push(token.clone());
        send(
            &mut ws,
            json!({"event": "ms.channel.connect", "data": {"id": "c1", "clients": [], "token": token}}),
        )
        .await;
    }
    while let Some(Ok(m)) = ws.next().await {
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(t.as_str()).unwrap();
        match (v["method"].as_str(), v["params"]["event"].as_str()) {
            (Some("ms.remote.control"), _) => {
                let key = v["params"]["DataOfCmd"].as_str().unwrap_or_default().to_owned();
                let mut s = lock(&st);
                if key == "KEY_POWER" {
                    s.on = !s.on;
                }
                s.keys.push(key);
            }
            (Some("ms.channel.emit"), Some("ed.installedApp.get")) => {
                send(
                    &mut ws,
                    json!({"event": "ed.installedApp.get", "from": "host", "data": {"data": [
                        {"appId": "3201907018807", "app_type": 2, "name": "Netflix", "icon": "/opt/x.png"},
                        {"appId": "111299001912", "app_type": 2, "name": "YouTube", "icon": "/opt/y.png"}
                    ]}}),
                )
                .await;
            }
            (Some("ms.channel.emit"), Some("ed.apps.launch")) => {
                let app = v["params"]["data"]["appId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                lock(&st).launched.push(app);
                send(
                    &mut ws,
                    json!({"event": "ed.apps.launch", "from": "host", "data": 200}),
                )
                .await;
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- Android

#[derive(Debug, Default)]
pub struct AndroidState {
    /// The code it shows while pairing, and the secret it expects.
    pub code: Option<String>,
    secret: Option<Vec<u8>>,
    /// The certificate it was paired with.
    pub paired: Option<Vec<u8>>,
    pub keys: Vec<i32>,
    pub links: Vec<String>,
    pub started: bool,
    pub level: u32,
    pub muted: bool,
    pub app: String,
    pub pongs: Vec<i32>,
    /// What the remote said about itself in its configuration.
    pub configured: Option<i32>,
}

pub struct Android {
    pub remote_port: u16,
    pub pairing_port: u16,
    pub state: Arc<Mutex<AndroidState>>,
}

async fn read_msg<S: AsyncRead + Unpin>(s: &mut S) -> Option<Vec<u8>> {
    let mut len = 0usize;
    for i in 0..5 {
        let b = s.read_u8().await.ok()?;
        len |= ((b & 0x7f) as usize) << (7 * i);
        if b & 0x80 == 0 {
            break;
        }
    }
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

async fn write_msg<S: AsyncWrite + Unpin, M: prost::Message>(s: &mut S, m: &M) {
    let _ = s.write_all(&m.encode_length_delimited_to_vec()).await;
    let _ = s.flush().await;
}

impl Android {
    pub async fn start(id: &Identity) -> Android {
        let pairing = TcpListener::bind((ANDROID_HOST, 0)).await.unwrap();
        let remote = TcpListener::bind((ANDROID_HOST, 0)).await.unwrap();
        let state = Arc::new(Mutex::new(AndroidState {
            started: true,
            level: 20,
            app: "com.google.android.youtube.tv".into(),
            ..Default::default()
        }));
        let pairing_port = pairing.local_addr().unwrap().port();
        let remote_port = remote.local_addr().unwrap().port();
        let acc = acceptor(id, true);
        let own = homesm_tv::testing::rsa_key(&id.cert).unwrap();
        let (st, a) = (state.clone(), acc.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = pairing.accept().await {
                tokio::spawn(android_pairing(tcp, a.clone(), st.clone(), own.clone()));
            }
        });
        let st = state.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = remote.accept().await {
                tokio::spawn(android_remote(tcp, acc.clone(), st.clone()));
            }
        });
        Android {
            remote_port,
            pairing_port,
            state,
        }
    }
}

async fn android_pairing(
    tcp: TcpStream,
    acc: TlsAcceptor,
    st: Arc<Mutex<AndroidState>>,
    own: (Vec<u8>, Vec<u8>),
) {
    let Ok(mut tls) = acc.accept(tcp).await else {
        return;
    };
    let client = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.to_vec())
        .unwrap();
    let ok = PairingMessage::ok;
    while let Some(raw) = read_msg(&mut tls).await {
        let m = PairingMessage::decode(raw.as_slice()).unwrap();
        assert_eq!(m.protocol_version, 2);
        let reply = if let Some(r) = m.pairing_request {
            assert_eq!(r.service_name, "atvremote");
            PairingMessage {
                pairing_request_ack: Some(proto::PairingRequestAck {
                    server_name: Some("Chromecast".into()),
                }),
                ..ok()
            }
        } else if let Some(o) = m.options {
            assert_eq!(o.input_encodings[0].symbol_length, 6);
            PairingMessage {
                options: Some(o),
                ..ok()
            }
        } else if m.configuration.is_some() {
            // The code: the hash over both keys and two random bytes; its
            // first byte leads the code.
            let c = homesm_tv::testing::rsa_key(&client).unwrap();
            let tail = [0xab, 0xcd];
            let mut h = Sha256::new();
            for part in [&c.0, &c.1, &own.0, &own.1] {
                h.update(part);
            }
            h.update(tail);
            let hash = h.finalize().to_vec();
            let mut s = lock(&st);
            s.code = Some(format!("{:02X}ABCD", hash[0]));
            s.secret = Some(hash);
            PairingMessage {
                configuration_ack: Some(proto::ConfigurationAck {}),
                ..ok()
            }
        } else if let Some(sec) = m.secret {
            let good = lock(&st).secret.as_deref() == Some(sec.secret.as_slice());
            if good {
                lock(&st).paired = Some(client.clone());
                PairingMessage {
                    secret_ack: Some(proto::SecretAck { secret: sec.secret }),
                    ..ok()
                }
            } else {
                PairingMessage {
                    status: proto::Status::BadSecret as i32,
                    ..ok()
                }
            }
        } else {
            return;
        };
        write_msg(&mut tls, &reply).await;
    }
}

fn volume_msg(s: &AndroidState) -> RemoteMessage {
    RemoteMessage {
        remote_set_volume_level: Some(proto::RemoteSetVolumeLevel {
            player_model: "Chromecast".into(),
            volume_max: 100,
            volume_level: s.level,
            volume_muted: s.muted,
        }),
        ..Default::default()
    }
}

fn app_msg(app: &str) -> RemoteMessage {
    RemoteMessage {
        remote_ime_key_inject: Some(proto::RemoteImeKeyInject {
            app_info: Some(proto::RemoteAppInfo {
                app_package: app.into(),
            }),
        }),
        ..Default::default()
    }
}

fn start_msg(on: bool) -> RemoteMessage {
    RemoteMessage {
        remote_start: Some(proto::RemoteStart { started: on }),
        ..Default::default()
    }
}

async fn android_remote(tcp: TcpStream, acc: TlsAcceptor, st: Arc<Mutex<AndroidState>>) {
    let Ok(mut tls) = acc.accept(tcp).await else {
        return;
    };
    let client = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.to_vec());
    if client.is_none() || client != lock(&st).paired {
        return;
    }
    write_msg(
        &mut tls,
        &RemoteMessage {
            remote_configure: Some(proto::RemoteConfigure {
                code1: 622 | 1,
                device_info: Some(proto::RemoteDeviceInfo {
                    model: "Chromecast".into(),
                    vendor: "Google".into(),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        },
    )
    .await;
    let reply = RemoteMessage::decode(read_msg(&mut tls).await.unwrap_or_default().as_slice()).unwrap();
    lock(&st).configured = reply.remote_configure.map(|c| c.code1);
    write_msg(
        &mut tls,
        &RemoteMessage {
            remote_set_active: Some(proto::RemoteSetActive { active: 622 }),
            ..Default::default()
        },
    )
    .await;
    let _ = read_msg(&mut tls).await;
    let (on, vol, app) = {
        let s = lock(&st);
        (start_msg(s.started), volume_msg(&s), app_msg(&s.app))
    };
    for m in [on, vol, app] {
        write_msg(&mut tls, &m).await;
    }
    // It pings every 2 s, as a TV does every 5 s.
    let (mut rd, wr) = tokio::io::split(tls);
    let wr = Arc::new(tokio::sync::Mutex::new(wr));
    let w = wr.clone();
    let pinger = tokio::spawn(async move {
        loop {
            let ping = RemoteMessage {
                remote_ping_request: Some(proto::RemotePingRequest { val1: 7, val2: 0 }),
                ..Default::default()
            };
            write_msg(&mut *w.lock().await, &ping).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    while let Some(raw) = read_msg(&mut rd).await {
        let m = RemoteMessage::decode(raw.as_slice()).unwrap();
        let mut out = Vec::new();
        if let Some(p) = m.remote_ping_response {
            lock(&st).pongs.push(p.val1);
        }
        if let Some(k) = m.remote_key_inject {
            let mut s = lock(&st);
            s.keys.push(k.key_code);
            match k.key_code {
                24 => {
                    s.level = (s.level + 1).min(100);
                    out.push(volume_msg(&s));
                }
                25 => {
                    s.level = s.level.saturating_sub(1);
                    out.push(volume_msg(&s));
                }
                164 => {
                    s.muted = !s.muted;
                    out.push(volume_msg(&s));
                }
                26 => {
                    s.started = !s.started;
                    out.push(start_msg(s.started));
                }
                _ => {}
            }
        }
        if let Some(l) = m.remote_app_link_launch_request {
            let package = l.app_link.rsplit("id=").next().unwrap_or_default().to_owned();
            let mut s = lock(&st);
            s.links.push(l.app_link);
            s.app = package.clone();
            out.push(app_msg(&package));
        }
        for o in out {
            write_msg(&mut *wr.lock().await, &o).await;
        }
    }
    pinger.abort();
}
