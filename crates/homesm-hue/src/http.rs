//! HTTPS to a Hue Bridge: requests on one connection that is kept open
//! (and opened again when the bridge closed it), and the event stream on a
//! connection of its own. Every request has a time limit and a size limit.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST};
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::store::AppKey;

/// The time a bridge has to accept a connection, and to finish the TLS
/// handshake.
pub const CONNECT: Duration = Duration::from_secs(3);
pub const HANDSHAKE: Duration = Duration::from_secs(5);
/// The time a bridge has to answer one request, whole.
pub const REQUEST: Duration = Duration::from_secs(6);
/// TCP keep-alive on every connection to a bridge: the system sends a
/// probe after 60 s without traffic, then every 15 s, and closes the
/// connection when 4 probes in a row get no answer. The bridge sends
/// nothing on a quiet event stream, so this is how a bridge that lost power
/// is noticed.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const KEEPALIVE_PROBES: u32 = 4;
/// The header that carries the application key.
const KEY_HEADER: &str = "hue-application-key";

/// Where and how a bridge is reached.
#[derive(Clone)]
pub struct Target {
    /// `ip` or `ip:port`, port 443 when left out.
    pub host: String,
    pub name: ServerName<'static>,
    pub tls: Arc<ClientConfig>,
}

/// `host:port`, port 443 when left out.
pub fn authority(host: &str) -> String {
    let h = host.trim();
    let h = h.strip_prefix("https://").unwrap_or(h).trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port {
        h.to_owned()
    } else {
        format!("{h}:443")
    }
}

/// Why a request did not give an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// No connection: the address, the network, a time limit.
    Unreachable(String),
    /// The bridge's certificate was refused, with the reason.
    Certificate(String),
    /// The bridge refused the application key (401 or 403).
    Key,
    /// The bridge answered with this status and its description.
    Status(u16, String),
    /// The answer could not be read.
    Data(String),
    /// A command's deadline passed while it waited for its turn.
    Late,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Unreachable(why) => write!(f, "The bridge could not be reached ({why})."),
            Fault::Certificate(why) => write!(f, "The bridge's certificate was refused: {why}."),
            Fault::Key => write!(f, "The bridge does not accept this module's application key."),
            Fault::Status(code, why) if why.is_empty() => write!(f, "The bridge answered HTTP {code}."),
            Fault::Status(code, why) => write!(f, "The bridge answered HTTP {code}: {why}."),
            Fault::Data(why) => write!(f, "The bridge's answer could not be read ({why})."),
            Fault::Late => write!(f, "The deadline passed while the command waited for its turn."),
        }
    }
}

fn keepalive(tcp: &TcpStream) {
    let ka = socket2::TcpKeepalive::new()
        .with_time(KEEPALIVE_IDLE)
        .with_interval(KEEPALIVE_INTERVAL)
        .with_retries(KEEPALIVE_PROBES);
    if let Err(e) = socket2::SockRef::from(tcp).set_tcp_keepalive(&ka) {
        tracing::debug!("TCP keep-alive was not set: {e}");
    }
}

async fn open(t: &Target) -> Result<TlsStream<TcpStream>, Fault> {
    let addr = authority(&t.host);
    let tcp = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| Fault::Unreachable(format!("{addr} did not answer")))?
        .map_err(|e| Fault::Unreachable(format!("{addr}: {e}")))?;
    let _ = tcp.set_nodelay(true);
    keepalive(&tcp);
    let tls = TlsConnector::from(t.tls.clone());
    match tokio::time::timeout(HANDSHAKE, tls.connect(t.name.clone(), tcp)).await {
        Err(_) => Err(Fault::Unreachable(format!("{addr}: no TLS handshake"))),
        Ok(Err(e)) => Err(match crate::tls::refusal(&e) {
            Some(why) => Fault::Certificate(why),
            None => Fault::Unreachable(format!("{addr}: {e}")),
        }),
        Ok(Ok(s)) => Ok(s),
    }
}

/// One HTTP/1.1 connection to a bridge.
struct Conn {
    sender: SendRequest<Full<Bytes>>,
    driver: JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

impl Conn {
    async fn open(t: &Target) -> Result<Conn, Fault> {
        let stream = open(t).await?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| Fault::Unreachable(e.to_string()))?;
        let driver = tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(Conn { sender, driver })
    }

    async fn send(&mut self, req: Request<Full<Bytes>>) -> Result<Response<Incoming>, hyper::Error> {
        self.sender.ready().await?;
        self.sender.send_request(req).await
    }
}

fn request(
    host: &str,
    method: &Method,
    path: &str,
    key: Option<&AppKey>,
    body: &Bytes,
) -> Result<Request<Full<Bytes>>, Fault> {
    let mut b = Request::builder()
        .method(method.clone())
        .uri(path)
        .header(HOST, authority(host).trim_end_matches(":443"));
    if let Some(k) = key {
        b = b.header(KEY_HEADER, k.expose());
    }
    if !body.is_empty() {
        b = b.header(CONTENT_TYPE, "application/json");
    }
    b.body(Full::new(body.clone()))
        .map_err(|e| Fault::Data(e.to_string()))
}

/// The description of the first error in a CLIP answer, or of the v1
/// answer `[{"error": {...}}]`.
pub fn first_error(v: &Value) -> Option<String> {
    v["errors"][0]["description"]
        .as_str()
        .or_else(|| v[0]["error"]["description"].as_str())
        .map(|s| s.chars().take(200).collect())
}

/// Requests to one bridge, one at a time on a connection kept open.
pub struct Client {
    target: Target,
    key: Option<AppKey>,
    conn: Option<Conn>,
}

impl Client {
    pub fn new(target: Target, key: Option<AppKey>) -> Client {
        Client {
            target,
            key,
            conn: None,
        }
    }

    /// Sends a request and reads the answer as JSON, at most `limit` bytes,
    /// within `within`. A connection the bridge closed while it was idle is
    /// opened again, once.
    pub async fn call(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        limit: usize,
        within: Duration,
    ) -> Result<Value, Fault> {
        let bytes = self.call_bytes(method, path, body, limit, within).await?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| Fault::Data(e.to_string()))
    }

    /// The same, with the answer's bytes as they came.
    pub async fn call_bytes(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        limit: usize,
        within: Duration,
    ) -> Result<Bytes, Fault> {
        let body = match body {
            Some(v) => Bytes::from(serde_json::to_vec(v).map_err(|e| Fault::Data(e.to_string()))?),
            None => Bytes::new(),
        };
        tokio::time::timeout(within, self.call_once(&method, path, &body, limit))
            .await
            .map_err(|_| Fault::Unreachable(format!("{path} took too long")))?
    }

    async fn call_once(
        &mut self,
        method: &Method,
        path: &str,
        body: &Bytes,
        limit: usize,
    ) -> Result<Bytes, Fault> {
        // The connection is taken for the request and put back once the
        // answer is read whole; a request cut short leaves none.
        let kept = self.conn.take().filter(|c| !c.sender.is_closed());
        let reused = kept.is_some();
        let mut conn = match kept {
            Some(c) => c,
            None => Conn::open(&self.target).await?,
        };
        let req = request(&self.target.host, method, path, self.key.as_ref(), body)?;
        let res = match conn.send(req).await {
            Ok(res) => res,
            Err(_) if reused => {
                // The bridge closed the idle connection: once more on a new one.
                conn = Conn::open(&self.target).await?;
                let req = request(&self.target.host, method, path, self.key.as_ref(), body)?;
                conn.send(req)
                    .await
                    .map_err(|e| Fault::Unreachable(e.to_string()))?
            }
            Err(e) => return Err(Fault::Unreachable(e.to_string())),
        };
        let status = res.status().as_u16();
        let bytes = Limited::new(res.into_body(), limit)
            .collect()
            .await
            .map_err(|e| Fault::Data(e.to_string()))?
            .to_bytes();
        self.conn = Some(conn);
        match status {
            200..=299 => Ok(bytes),
            401 | 403 => Err(Fault::Key),
            _ => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                Err(Fault::Status(status, first_error(&v).unwrap_or_default()))
            }
        }
    }
}

/// The bridge's event stream, open.
pub struct Events {
    body: Incoming,
    _conn: Conn,
}

impl Events {
    /// Opens `/eventstream/clip/v2` on a connection of its own.
    pub async fn open(t: &Target, key: &AppKey) -> Result<Events, Fault> {
        let mut conn = Conn::open(t).await?;
        let mut req = request(
            &t.host,
            &Method::GET,
            "/eventstream/clip/v2",
            Some(key),
            &Bytes::new(),
        )?;
        req.headers_mut().insert(
            ACCEPT,
            hyper::header::HeaderValue::from_static("text/event-stream"),
        );
        let res = tokio::time::timeout(REQUEST, conn.send(req))
            .await
            .map_err(|_| Fault::Unreachable("the event stream did not open".into()))?
            .map_err(|e| Fault::Unreachable(e.to_string()))?;
        match res.status().as_u16() {
            200 => Ok(Events {
                body: res.into_body(),
                _conn: conn,
            }),
            401 | 403 => Err(Fault::Key),
            404 => Err(Fault::Status(
                404,
                "it has no event stream (its software is too old)".into(),
            )),
            s => Err(Fault::Status(s, String::new())),
        }
    }

    /// The next bytes of the stream; `None` when the bridge closed it.
    pub async fn next(&mut self) -> Option<Result<Bytes, Fault>> {
        loop {
            match self.body.frame().await? {
                Ok(frame) => {
                    if let Ok(data) = frame.into_data() {
                        return Some(Ok(data));
                    }
                }
                Err(e) => return Some(Err(Fault::Unreachable(e.to_string()))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn authorities() {
        assert_eq!(authority("192.168.1.20"), "192.168.1.20:443");
        assert_eq!(authority("127.0.0.1:8443"), "127.0.0.1:8443");
        assert_eq!(authority(" https://10.0.0.2/ "), "10.0.0.2:443");
    }

    #[test]
    fn errors_are_read_from_both_forms() {
        let v2 = json!({"errors": [{"description": "invalid value"}], "data": []});
        assert_eq!(first_error(&v2).as_deref(), Some("invalid value"));
        let v1 = json!([{"error": {"type": 101, "description": "link button not pressed"}}]);
        assert_eq!(first_error(&v1).as_deref(), Some("link button not pressed"));
        assert_eq!(first_error(&json!({"data": []})), None);
    }
}
