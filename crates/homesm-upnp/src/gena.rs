//! GENA, UPnP's events (UDA 2.0, section 4): subscribing to a service's
//! changes, renewing and ending a subscription, and the small HTTP server
//! the devices send their changes to.
//!
//! Each subscription has a callback address of its own,
//! `http://<this machine>:<port>/e/<token>`, with a random token. A change
//! is taken only from the device's own address, for a known token, with
//! the subscription's id (`SID`) once it is known; anything else is
//! answered 412, which makes a device drop a subscription it should not
//! have. Limits: [`MAX_CONNECTIONS`] connections at once, a request head of
//! 8 KiB, a body of [`MAX_BODY`], [`TIMEOUT`] per request, one request per
//! connection, [`MAX_ROUTES`] subscriptions, [`MAX_PROPERTIES`] variables
//! per change.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc};

use crate::http;
use crate::url::Url;
use homesm_modkit::xml::{self, Item};

pub const MAX_CONNECTIONS: usize = 8;
pub const MAX_BODY: usize = 128 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_ROUTES: usize = 256;
pub const MAX_PROPERTIES: usize = 64;
/// The subscription time asked for; renewed when half of what the device
/// granted has passed.
pub const ASK: Duration = Duration::from_secs(1800);
/// The shortest and the longest subscription time taken from a device.
const SHORTEST: Duration = Duration::from_secs(10);
const LONGEST: Duration = Duration::from_secs(86_400);

/// A change a device sent.
#[derive(Debug, Clone)]
pub struct Notice {
    pub token: String,
    pub sid: String,
    pub seq: u32,
    pub props: Vec<(String, String)>,
}

struct Route {
    tx: mpsc::Sender<Notice>,
    from: IpAddr,
    sid: Option<String>,
}

/// The subscriptions the server takes changes for. Cheap to clone.
#[derive(Clone, Default)]
pub struct Routes(Arc<Mutex<HashMap<String, Route>>>);

impl Routes {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Route>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new token whose changes go to `tx`, taken only from `from`;
    /// `None` when [`MAX_ROUTES`] are in use.
    pub fn open(&self, from: IpAddr, tx: mpsc::Sender<Notice>) -> Option<String> {
        let mut m = self.lock();
        if m.len() >= MAX_ROUTES {
            return None;
        }
        let token = homesm_base::ids::random(16);
        m.insert(token.clone(), Route { tx, from, sid: None });
        Some(token)
    }

    pub fn set_sid(&self, token: &str, sid: &str) {
        if let Some(r) = self.lock().get_mut(token) {
            r.sid = Some(sid.to_owned());
        }
    }

    pub fn close(&self, token: &str) {
        self.lock().remove(token);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Checks a change against its route and passes it on. The status to
    /// answer with.
    fn deliver(&self, token: &str, peer: IpAddr, n: Notice) -> StatusCode {
        let m = self.lock();
        let Some(r) = m.get(token) else {
            return StatusCode::PRECONDITION_FAILED;
        };
        if r.from != peer || r.sid.as_ref().is_some_and(|s| *s != n.sid) {
            return StatusCode::PRECONDITION_FAILED;
        }
        // A full queue loses the change; the gap in its sequence number
        // makes the device's task subscribe anew.
        let _ = r.tx.try_send(n);
        StatusCode::OK
    }
}

/// Serves GENA callbacks on `listener` until the task is stopped.
pub async fn serve(listener: TcpListener, routes: Routes) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::debug!("events: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let routes = routes.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let routes = routes.clone();
                async move { Ok::<_, Infallible>(handle(req, peer, &routes).await) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(8 * 1024)
                .timer(TokioTimer::new())
                .header_read_timeout(TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(TIMEOUT * 2, conn).await;
            drop(permit);
        });
    }
}

fn answer(status: StatusCode) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::new()));
    *r.status_mut() = status;
    r.headers_mut().insert(
        hyper::header::CONNECTION,
        hyper::header::HeaderValue::from_static("close"),
    );
    r
}

async fn handle(req: Request<Incoming>, peer: SocketAddr, routes: &Routes) -> Response<Full<Bytes>> {
    if req.method().as_str() != "NOTIFY" {
        return answer(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Some(token) = req.uri().path().strip_prefix("/e/").map(str::to_owned) else {
        return answer(StatusCode::NOT_FOUND);
    };
    let h = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim().to_owned())
    };
    if !h("nt").is_some_and(|v| v.eq_ignore_ascii_case("upnp:event"))
        || !h("nts").is_some_and(|v| v.eq_ignore_ascii_case("upnp:propchange"))
    {
        return answer(StatusCode::BAD_REQUEST);
    }
    let (Some(sid), Some(seq)) = (h("sid"), h("seq").and_then(|s| s.parse::<u32>().ok())) else {
        return answer(StatusCode::PRECONDITION_FAILED);
    };
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return answer(StatusCode::PAYLOAD_TOO_LARGE),
    };
    let Ok(text) = std::str::from_utf8(&body) else {
        return answer(StatusCode::BAD_REQUEST);
    };
    let Ok(props) = propertyset(text) else {
        return answer(StatusCode::BAD_REQUEST);
    };
    answer(routes.deliver(
        &token,
        peer.ip(),
        Notice {
            token: token.clone(),
            sid,
            seq,
            props,
        },
    ))
}

/// The variables of an event's `propertyset`, by name.
pub fn propertyset(doc: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    xml::walk(doc, |path, item| {
        if path.len() == 3 && path[0] == "propertyset" && path[1] == "property" {
            match item {
                Item::Open(_) if out.len() < MAX_PROPERTIES => out.push((path[2].clone(), String::new())),
                Item::Text(t) => {
                    if let Some(last) = out.last_mut()
                        && last.0 == path[2]
                    {
                        last.1 = t.to_owned();
                    }
                }
                _ => {}
            }
        }
        true
    })?;
    Ok(out)
}

/// Why a subscription failed.
#[derive(Debug)]
pub enum SubError {
    /// The device could not be reached.
    Net(std::io::Error),
    /// The device answered, but not with a subscription (412 for one it
    /// no longer knows).
    Refused(u16),
}

impl std::fmt::Display for SubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubError::Net(e) => write!(f, "{e}"),
            SubError::Refused(s) => write!(f, "the device refused the subscription (HTTP {s})"),
        }
    }
}

/// The time a device granted: `Second-1800`, or `infinite`, which is
/// renewed like the time asked for.
fn granted(a: &http::Answer) -> Duration {
    let t = a.header("timeout").unwrap_or("");
    let secs = t
        .strip_prefix("Second-")
        .or_else(|| t.strip_prefix("second-"))
        .and_then(|s| s.trim().parse::<u64>().ok());
    secs.map(Duration::from_secs)
        .unwrap_or(ASK)
        .clamp(SHORTEST, LONGEST)
}

/// Subscribes to `event`, with changes to `port` on this machine's address
/// towards the device and `token`. Returns the subscription's id and time.
pub async fn subscribe(event: &Url, port: u16, token: &str) -> Result<(String, Duration), SubError> {
    let token = token.to_owned();
    let a = http::exchange(event, "SUBSCRIBE", None, 4096, move |local| {
        let ip = match local {
            SocketAddr::V4(a) => a.ip().to_string(),
            SocketAddr::V6(a) => format!("[{}]", a.ip()),
        };
        vec![
            ("callback", format!("<http://{ip}:{port}/e/{token}>")),
            ("nt", "upnp:event".into()),
            ("timeout", format!("Second-{}", ASK.as_secs())),
        ]
    })
    .await
    .map_err(SubError::Net)?;
    let sid = a.header("sid").map(str::to_owned);
    match (a.status, sid) {
        (200, Some(sid)) if !sid.is_empty() => Ok((sid, granted(&a))),
        (s, _) => Err(SubError::Refused(s)),
    }
}

/// Renews subscription `sid`; returns the new time.
pub async fn renew(event: &Url, sid: &str) -> Result<Duration, SubError> {
    let sid = sid.to_owned();
    let a = http::exchange(event, "SUBSCRIBE", None, 4096, move |_| {
        vec![("sid", sid), ("timeout", format!("Second-{}", ASK.as_secs()))]
    })
    .await
    .map_err(SubError::Net)?;
    if a.status == 200 {
        Ok(granted(&a))
    } else {
        Err(SubError::Refused(a.status))
    }
}

/// Ends subscription `sid`, as far as the device listens.
pub async fn unsubscribe(event: &Url, sid: &str) {
    let sid = sid.to_owned();
    let _ = http::exchange(event, "UNSUBSCRIBE", None, 4096, move |_| vec![("sid", sid)]).await;
}

/// When to renew a subscription granted for `time`: at half of it.
pub fn renew_after(time: Duration) -> Duration {
    time / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_propertyset_is_read() {
        let doc = r#"<?xml version="1.0"?><e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property><ConnectionStatus>Connected</ConnectionStatus></e:property>
            <e:property><ExternalIPAddress>203.0.113.7</ExternalIPAddress></e:property>
            <e:property><LastChange>&lt;Event&gt;&lt;InstanceID val=&quot;0&quot;/&gt;&lt;/Event&gt;</LastChange></e:property>
            <e:property><Empty></Empty></e:property></e:propertyset>"#;
        let p = propertyset(doc).unwrap();
        assert_eq!(p[0], ("ConnectionStatus".into(), "Connected".into()));
        assert_eq!(p[1].1, "203.0.113.7");
        assert_eq!(p[2].1, "<Event><InstanceID val=\"0\"/></Event>");
        assert_eq!(p[3], ("Empty".into(), String::new()));
        assert!(propertyset("<e:propertyset>").is_err());
    }

    #[test]
    fn routes_check_the_sender_and_the_subscription() {
        let routes = Routes::default();
        let (tx, mut rx) = mpsc::channel(4);
        let device: IpAddr = "192.168.1.20".parse().unwrap();
        let token = routes.open(device, tx).unwrap();
        let n = |sid: &str| Notice {
            token: token.clone(),
            sid: sid.into(),
            seq: 0,
            props: Vec::new(),
        };
        let other: IpAddr = "192.168.1.66".parse().unwrap();
        assert_eq!(
            routes.deliver(&token, other, n("uuid:1")),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(
            routes.deliver("nothing", device, n("uuid:1")),
            StatusCode::PRECONDITION_FAILED
        );
        // Before the device's answer names the subscription, its first change is taken.
        assert_eq!(routes.deliver(&token, device, n("uuid:1")), StatusCode::OK);
        routes.set_sid(&token, "uuid:1");
        assert_eq!(
            routes.deliver(&token, device, n("uuid:2")),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(routes.deliver(&token, device, n("uuid:1")), StatusCode::OK);
        assert_eq!(rx.try_recv().unwrap().sid, "uuid:1");
        routes.close(&token);
        assert_eq!(routes.len(), 0);
    }

    #[test]
    fn granted_times() {
        let a = |t: &str| http::Answer {
            status: 200,
            headers: {
                let mut h = hyper::HeaderMap::new();
                h.insert("timeout", t.parse().unwrap());
                h
            },
            body: Bytes::new(),
        };
        assert_eq!(granted(&a("Second-300")), Duration::from_secs(300));
        assert_eq!(granted(&a("infinite")), ASK);
        assert_eq!(granted(&a("Second-1")), SHORTEST);
        assert_eq!(renew_after(Duration::from_secs(1800)), Duration::from_secs(900));
    }
}
