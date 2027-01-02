//! Reaching the other home's core: plain HTTP/1.1 (one connection per
//! request, with a time and a size limit) and its event connection, a
//! WebSocket. Both carry the link's token; neither ever logs it.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The time the other home has to accept a connection.
const CONNECT: Duration = Duration::from_secs(5);
/// The largest answer read, and the largest frame of its event connection.
pub const ANSWER: usize = 1024 * 1024;

/// `host:port` of an address `http://host:port`.
pub fn authority(address: &str) -> Option<String> {
    let a = address.strip_prefix("http://")?.trim_end_matches('/');
    let (host, port) = a.rsplit_once(':')?;
    (!host.is_empty() && port.parse::<u16>().is_ok() && !a.contains(['/', '@', '?'])).then(|| a.to_owned())
}

async fn connect(authority: &str) -> Result<TcpStream, Fault> {
    let s = tokio::time::timeout(CONNECT, TcpStream::connect(authority))
        .await
        .map_err(|_| Fault::Unreachable(format!("{authority} did not answer")))?
        .map_err(|e| Fault::Unreachable(format!("{authority} cannot be reached: {e}")))?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// Why the other home gave no usable answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// It cannot be reached now.
    Unreachable(String),
    /// It refused the link (401): the link was cut there.
    Refused,
}

/// An answer: its status and its body as JSON (null when it has none).
pub struct Answer {
    pub status: u16,
    pub json: Value,
}

/// Sends `method path` with the link's token and an optional JSON body,
/// within `timeout`.
pub async fn request(
    address: &str,
    token: &str,
    method: hyper::Method,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Answer, Fault> {
    let auth = authority(address).ok_or_else(|| Fault::Unreachable("the address cannot be read".into()))?;
    let work = async {
        let stream = connect(&auth).await?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| Fault::Unreachable(e.to_string()))?;
        let driver = tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut b = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, auth.as_str())
            .header(CONNECTION, "close")
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, format!("Bearer {token}"));
        let bytes = match body {
            Some(v) => {
                b = b.header(CONTENT_TYPE, "application/json");
                Bytes::from(v.to_string())
            }
            None => Bytes::new(),
        };
        let req = b
            .body(Full::new(bytes))
            .map_err(|e| Fault::Unreachable(e.to_string()))?;
        let result = async {
            let res = sender
                .send_request(req)
                .await
                .map_err(|e| Fault::Unreachable(e.to_string()))?;
            let status = res.status().as_u16();
            let body = Limited::new(res.into_body(), ANSWER)
                .collect()
                .await
                .map_err(|e| Fault::Unreachable(format!("its answer broke off: {e}")))?
                .to_bytes();
            if status == 401 {
                return Err(Fault::Refused);
            }
            Ok(Answer {
                status,
                json: serde_json::from_slice(&body).unwrap_or(Value::Null),
            })
        }
        .await;
        driver.abort();
        result
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| Fault::Unreachable(format!("{auth} did not answer in time")))?
}

pub type Events = WebSocketStream<TcpStream>;

/// Opens the other home's event connection with the link's token.
pub async fn events(address: &str, token: &str) -> Result<Events, Fault> {
    let auth = authority(address).ok_or_else(|| Fault::Unreachable("the address cannot be read".into()))?;
    let stream = connect(&auth).await?;
    let mut req = format!("ws://{auth}/ws/v1/events")
        .into_client_request()
        .map_err(|e| Fault::Unreachable(e.to_string()))?;
    let value = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| Fault::Unreachable("the link's token cannot be sent".into()))?;
    req.headers_mut().insert(AUTHORIZATION, value);
    let config = WebSocketConfig::default()
        .max_message_size(Some(ANSWER))
        .max_frame_size(Some(ANSWER));
    let open = tokio_tungstenite::client_async_with_config(req, stream, Some(config));
    match tokio::time::timeout(CONNECT * 2, open).await {
        Err(_) => Err(Fault::Unreachable(format!("{auth} did not answer"))),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(res))) if res.status().as_u16() == 401 => {
            Err(Fault::Refused)
        }
        Ok(Err(e)) => Err(Fault::Unreachable(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorities() {
        assert_eq!(
            authority("http://192.168.1.20:8080").as_deref(),
            Some("192.168.1.20:8080")
        );
        assert_eq!(
            authority("http://home-1.local:8080/").as_deref(),
            Some("home-1.local:8080")
        );
        assert_eq!(authority("https://h:8080"), None);
        assert_eq!(authority("http://h"), None);
        assert_eq!(authority("http://u@h:80"), None);
    }
}
