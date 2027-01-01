//! This core asking another home's core: plain HTTP/1.1 on the home network
//! or a VPN, one connection per request, a time limit and a size limit on
//! each; and its event connection, a WebSocket with the link's token.

use std::fmt;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use serde_json::Value as Json;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The time the other home has to accept a connection.
const CONNECT: Duration = Duration::from_secs(5);
/// HomeSM's own port, when an address names none.
const DEFAULT_PORT: u16 = 8080;

/// Another home's address: `http://host:port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http://{}:{}", self.host, self.port)
    }
}

impl Address {
    fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Reads an address a person typed: `http://192.168.1.20:8080`,
/// `192.168.1.20:8080`, `home-1.local` (port 8080). A host name or an IPv4
/// address; plain HTTP, as HomeSM answers at home.
pub fn parse_address(s: &str) -> Result<Address, &'static str> {
    let s = s.trim();
    if s.starts_with("https://") {
        return Err("HomeSM answers plain HTTP at home: the address begins with http://");
    }
    let rest = s.strip_prefix("http://").unwrap_or(s);
    let rest = rest.trim_end_matches('/');
    if rest.contains(['/', '?', '#', '@']) {
        return Err("only a host and a port, without a path");
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "the port is not a number")?),
        None => (rest, DEFAULT_PORT),
    };
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("a host name or an IPv4 address is needed");
    }
    if port == 0 {
        return Err("the port is not a number");
    }
    Ok(Address {
        host: host.to_ascii_lowercase(),
        port,
    })
}

/// A request to another home.
pub struct Req {
    method: Method,
    target: String,
    token: Option<String>,
    headers: Vec<(header::HeaderName, HeaderValue)>,
    body: Bytes,
    limit: usize,
    timeout: Duration,
}

impl Req {
    pub fn new(method: Method, target: &str) -> Req {
        Req {
            method,
            target: target.to_owned(),
            token: None,
            headers: Vec::new(),
            body: Bytes::new(),
            limit: 64 * 1024,
            timeout: Duration::from_secs(10),
        }
    }
    pub fn token(mut self, token: &str) -> Req {
        self.token = Some(token.to_owned());
        self
    }
    pub fn header(mut self, name: header::HeaderName, value: HeaderValue) -> Req {
        self.headers.push((name, value));
        self
    }
    pub fn json(mut self, v: &Json) -> Req {
        self.body = Bytes::from(v.to_string());
        self.headers
            .push((header::CONTENT_TYPE, HeaderValue::from_static("application/json")));
        self
    }
    pub fn body(mut self, body: Bytes) -> Req {
        self.body = body;
        self
    }
    pub fn limit(mut self, limit: usize) -> Req {
        self.limit = limit;
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Req {
        self.timeout = timeout;
        self
    }
}

/// The other home's answer.
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

async fn connect(addr: &Address) -> Result<TcpStream, String> {
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(addr.authority()))
        .await
        .map_err(|_| format!("{} did not answer", addr.host))?
        .map_err(|e| format!("{} cannot be reached: {e}", addr.host))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Sends a request and reads the whole answer, within its limits. The
/// error says, in English, why the other home was not reached.
pub async fn send(addr: &Address, req: Req) -> Result<Answer, String> {
    let timeout = req.timeout;
    tokio::time::timeout(timeout, send_now(addr, req))
        .await
        .map_err(|_| format!("{} did not answer within {} s", addr.host, timeout.as_secs()))?
}

async fn send_now(addr: &Address, req: Req) -> Result<Answer, String> {
    let stream = connect(addr).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| format!("{}: {e}", addr.host))?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = hyper::Request::builder()
        .method(req.method)
        .uri(&req.target)
        .header(header::HOST, addr.authority())
        .header(header::CONNECTION, "close")
        .header(header::ACCEPT, "application/json");
    if let Some(t) = &req.token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    for (k, v) in req.headers {
        b = b.header(k, v);
    }
    let request = b.body(Full::new(req.body)).map_err(|e| e.to_string())?;
    let limit = req.limit;
    let result = async {
        let res = sender
            .send_request(request)
            .await
            .map_err(|e| format!("{}: {e}", addr.host))?;
        let status = res.status();
        let headers = res.headers().clone();
        let body = Limited::new(res.into_body(), limit)
            .collect()
            .await
            .map_err(|e| format!("its answer is larger than {limit} bytes or broke off: {e}"))?
            .to_bytes();
        Ok(Answer {
            status,
            headers,
            body,
        })
    }
    .await;
    driver.abort();
    result
}

pub type Events = WebSocketStream<TcpStream>;

/// Why an event connection to the other home did not open.
pub enum EventsError {
    /// It refused the link (401): it was cut there.
    Refused,
    /// It answered with another status: a limit (429), a refusal (403).
    Status(StatusCode),
    Unreachable(String),
}

/// Opens the other home's event connection with the link's token, frames
/// of at most `frame` bytes.
pub async fn events(addr: &Address, token: &str, frame: usize) -> Result<Events, EventsError> {
    let stream = connect(addr).await.map_err(EventsError::Unreachable)?;
    let mut req = format!("ws://{}/ws/v1/events", addr.authority())
        .into_client_request()
        .map_err(|e| EventsError::Unreachable(e.to_string()))?;
    let auth = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| EventsError::Unreachable("the link's token cannot be sent".into()))?;
    req.headers_mut().insert(header::AUTHORIZATION, auth);
    let config = WebSocketConfig::default()
        .max_message_size(Some(frame))
        .max_frame_size(Some(frame));
    let open = tokio_tungstenite::client_async_with_config(req, stream, Some(config));
    match tokio::time::timeout(CONNECT * 2, open).await {
        Err(_) => Err(EventsError::Unreachable(format!("{} did not answer", addr.host))),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(res))) => {
            if res.status() == StatusCode::UNAUTHORIZED {
                Err(EventsError::Refused)
            } else {
                Err(EventsError::Status(res.status()))
            }
        }
        Ok(Err(e)) => Err(EventsError::Unreachable(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = parse_address("http://192.168.1.20:8080").unwrap();
        assert_eq!(a.to_string(), "http://192.168.1.20:8080");
        assert_eq!(parse_address(" 192.168.1.20:9000/ ").unwrap().port, 9000);
        assert_eq!(
            parse_address("Home-1.local").unwrap().to_string(),
            "http://home-1.local:8080"
        );
        for bad in [
            "https://h:8080",
            "http://h:8080/api",
            "http://user@h",
            "h:port",
            "",
            "http://",
            "h:0",
            "[::1]:8080",
        ] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }
}
