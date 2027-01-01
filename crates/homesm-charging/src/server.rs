//! The central system's WebSocket server: charge points connect to
//! `ws://<this machine>:<port>/ocpp/<charge point id>` with the
//! subprotocol `ocpp1.6`. A charge point that is added signs in with HTTP
//! Basic authentication (OCPP's security profile 1): its id and the
//! password HomeSM made for it. One that is not added connects without a
//! password and waits until a person adds it.
//!
//! Each connection is a pipe: its task passes every text frame to the
//! module and writes what the module sends, pings a charge point that is
//! quiet, and closes when either side goes.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::ocpp;

/// A frame from a charge point, at most (a StopTransaction with the
/// session's meter values may be long).
pub const MAX_FRAME: usize = 256 * 1024;
/// Connections open at once, at most, waiting ones included.
pub const MAX_CONNECTIONS: usize = 32;
/// Frames queued for one connection, at most.
pub const QUEUE: usize = 16;
/// The time a connection has to finish its handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// A ping when nothing came for this long, and how long its pong may take.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(20);
/// The time a frame may take to go out.
const SEND_WITHIN: Duration = Duration::from_secs(10);
/// A charge point id: letters, digits, `.`, `-` and `_`, at most this long.
pub const MAX_CHARGER_ID: usize = 48;

/// Who may connect: the added charge points and their passwords. Shared
/// with the handshakes, which read it while the module changes it.
#[derive(Default)]
pub struct Access {
    pub passwords: HashMap<String, String>,
}

pub type Shared = Arc<Mutex<Access>>;

/// What a connection tells the module.
#[derive(Debug)]
pub enum FromConn {
    Opened {
        charger: String,
        session: u64,
        peer: IpAddr,
        /// It signed in with its password.
        signed_in: bool,
        tx: mpsc::Sender<String>,
    },
    Text {
        charger: String,
        session: u64,
        text: String,
    },
    Closed {
        charger: String,
        session: u64,
        why: String,
    },
}

/// A charge point id from the address it connects to, percent-decoded.
pub fn charger_id(path: &str) -> Option<String> {
    let raw = path.strip_prefix("/ocpp/")?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            let s = std::str::from_utf8(&hex).ok()?;
            bytes.push(u8::from_str_radix(s, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let id = String::from_utf8(bytes).ok()?;
    let ok = !id.is_empty()
        && id.len() <= MAX_CHARGER_ID
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'));
    ok.then_some(id)
}

/// Whether a password given matches: the 40 hexadecimal digits as written,
/// or the 20 bytes they stand for, as some charge points send OCPP's
/// `AuthorizationKey`.
pub fn password_matches(given: &[u8], password: &str) -> bool {
    let raw: Option<Vec<u8>> = password
        .len()
        .is_multiple_of(2)
        .then(|| {
            (0..password.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(password.get(i..i + 2)?, 16).ok())
                .collect()
        })
        .flatten();
    let eq = |a: &[u8], b: &[u8]| {
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    };
    eq(given, password.as_bytes()) || raw.is_some_and(|r| eq(given, &r))
}

/// The user and the password of a Basic `Authorization` header.
pub fn basic(header: &str) -> Option<(String, Vec<u8>)> {
    let b64 = header
        .strip_prefix("Basic ")
        .or_else(|| header.strip_prefix("basic "))?;
    let bytes = BASE64_STANDARD.decode(b64.trim()).ok()?;
    let at = bytes.iter().position(|&b| b == b':')?;
    let user = String::from_utf8(bytes[..at].to_vec()).ok()?;
    Some((user, bytes[at + 1..].to_vec()))
}

fn refused(status: StatusCode, text: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(text.to_owned()));
    *r.status_mut() = status;
    if status == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(
            "WWW-Authenticate",
            HeaderValue::from_static("Basic realm=\"HomeSM\""),
        );
    }
    r
}

/// What the handshake decided.
struct Admitted {
    charger: String,
    signed_in: bool,
}

/// Checks a handshake: the address, the subprotocol and, for a charge
/// point that is added, its password.
// The error is tungstenite's own response type.
#[allow(clippy::result_large_err)]
fn admit(req: &Request, mut resp: Response, access: &Shared) -> Result<(Response, Admitted), ErrorResponse> {
    let charger = charger_id(req.uri().path()).ok_or_else(|| {
        refused(
            StatusCode::NOT_FOUND,
            "Connect to /ocpp/<charge point id>: letters, digits, '.', '-' and '_'.",
        )
    })?;
    if let Some(offered) = req.headers().get("Sec-WebSocket-Protocol") {
        let ours = offered
            .to_str()
            .unwrap_or_default()
            .split(',')
            .any(|p| p.trim().eq_ignore_ascii_case(ocpp::SUBPROTOCOL));
        if !ours {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "This central system speaks ocpp1.6.",
            ));
        }
        resp.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(ocpp::SUBPROTOCOL),
        );
    }
    let password = access
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .passwords
        .get(&charger)
        .cloned();
    let Some(password) = password else {
        return Ok((
            resp,
            Admitted {
                charger,
                signed_in: false,
            },
        ));
    };
    let given = req
        .headers()
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(basic);
    match given {
        Some((user, pw)) if user == charger && password_matches(&pw, &password) => Ok((
            resp,
            Admitted {
                charger,
                signed_in: true,
            },
        )),
        _ => Err(refused(
            StatusCode::UNAUTHORIZED,
            "This charge point signs in with its id and the password HomeSM made for it.",
        )),
    }
}

/// The listening server: its task, and the port it took.
pub struct Server {
    pub port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Listens on every IPv4 address of this machine, on `port`.
    pub fn start(port: u16, access: Shared, to_module: mpsc::Sender<FromConn>) -> std::io::Result<Server> {
        let std = std::net::TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))?;
        std.set_nonblocking(true)?;
        let listener = TcpListener::from_std(std)?;
        let port = listener.local_addr()?.port();
        let open = Arc::new(AtomicUsize::new(0));
        let sessions = Arc::new(AtomicU64::new(1));
        let task = tokio::spawn(async move {
            loop {
                let (stream, peer) = match listener.accept().await {
                    Ok(x) => x,
                    Err(e) => {
                        tracing::warn!("accepting a charge point failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                if open.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                    tracing::warn!("{peer}: refused, {MAX_CONNECTIONS} connections are open");
                    continue;
                }
                open.fetch_add(1, Ordering::Relaxed);
                let session = sessions.fetch_add(1, Ordering::Relaxed);
                let (access, to_module, open) = (access.clone(), to_module.clone(), open.clone());
                tokio::spawn(async move {
                    connection(stream, peer, session, access, to_module).await;
                    open.fetch_sub(1, Ordering::Relaxed);
                });
            }
        });
        Ok(Server { port, task })
    }

    pub fn stop(self) {
        self.task.abort();
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    session: u64,
    access: Shared,
    to_module: mpsc::Sender<FromConn>,
) {
    let _ = stream.set_nodelay(true);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    let mut admitted = None;
    #[allow(clippy::result_large_err)]
    let cb = |req: &Request, resp: Response| {
        let (resp, a) = admit(req, resp, &access)?;
        admitted = Some(a);
        Ok(resp)
    };
    let ws = tokio::time::timeout(
        HANDSHAKE,
        tokio_tungstenite::accept_hdr_async_with_config(stream, cb, Some(config)),
    )
    .await;
    let mut ws = match ws {
        Ok(Ok(ws)) => ws,
        Ok(Err(e)) => {
            tracing::info!("{peer}: the handshake failed: {e}");
            return;
        }
        Err(_) => {
            tracing::info!("{peer}: the handshake took too long");
            return;
        }
    };
    let Some(Admitted { charger, signed_in }) = admitted else {
        return;
    };
    // The module closes a connection it replaces or no longer wants by
    // letting go of its sender.
    let (tx, mut rx) = mpsc::channel::<String>(QUEUE);
    let opened = FromConn::Opened {
        charger: charger.clone(),
        session,
        peer: peer.ip(),
        signed_in,
        tx,
    };
    if to_module.send(opened).await.is_err() {
        return;
    }
    let mut ping_at = Some(Instant::now() + PING_AFTER);
    let mut pong_by: Option<Instant> = None;
    let why = loop {
        tokio::select! {
            m = ws.next() => {
                ping_at = Some(Instant::now() + PING_AFTER);
                pong_by = None;
                match m {
                    Some(Ok(Message::Text(t))) => {
                        let text = t.as_str().to_owned();
                        let note = FromConn::Text { charger: charger.clone(), session, text };
                        if to_module.send(note).await.is_err() {
                            break "the module stopped".to_owned();
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break "the charge point closed the connection".to_owned(),
                    Some(Err(e)) => break format!("the connection broke: {e}"),
                    Some(Ok(_)) => {}
                }
            }
            out = rx.recv() => match out {
                Some(text) => match tokio::time::timeout(SEND_WITHIN, ws.send(Message::text(text))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => break format!("sending failed: {e}"),
                    Err(_) => break "the charge point reads nothing".to_owned(),
                },
                None => {
                    let _ = ws.close(None).await;
                    break "closed by HomeSM".to_owned();
                }
            },
            _ = sleep_opt(ping_at) => {
                ping_at = None;
                pong_by = Some(Instant::now() + PONG_WITHIN);
                if ws.send(Message::Ping(Default::default())).await.is_err() {
                    break "the connection broke".to_owned();
                }
            }
            _ = sleep_opt(pong_by) => break "no answer to a ping".to_owned(),
        }
    };
    let _ = to_module
        .send(FromConn::Closed {
            charger,
            session,
            why,
        })
        .await;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn charger_ids_are_read_from_the_address() {
        assert_eq!(charger_id("/ocpp/CP-1").as_deref(), Some("CP-1"));
        assert_eq!(charger_id("/ocpp/ab%2Ecd_9").as_deref(), Some("ab.cd_9"));
        assert_eq!(charger_id("/ocpp/"), None);
        assert_eq!(charger_id("/ocpp/a/b"), None);
        assert_eq!(charger_id("/ocpp/a%20b"), None);
        assert_eq!(charger_id("/other/CP1"), None);
        assert_eq!(charger_id(&format!("/ocpp/{}", "x".repeat(49))), None);
    }

    #[test]
    fn passwords_match_as_text_or_as_their_bytes() {
        let pw = "00ff10".to_owned() + &"ab".repeat(17);
        assert!(password_matches(pw.as_bytes(), &pw));
        let mut raw = vec![0x00, 0xff, 0x10];
        raw.extend(std::iter::repeat_n(0xab, 17));
        assert!(password_matches(&raw, &pw));
        assert!(!password_matches(b"wrong", &pw));
        assert!(!password_matches(b"", &pw));
        let h = format!("Basic {}", BASE64_STANDARD.encode(b"CP-1:se:cret"));
        assert_eq!(basic(&h), Some(("CP-1".into(), b"se:cret".to_vec())));
        assert_eq!(basic("Bearer x"), None);
    }
}
