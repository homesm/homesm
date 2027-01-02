//! Tasmota's HTTP API: `GET /cm?cmnd=<command>`, with `user=admin` and the
//! web password where one is set. One connection per request, with a time
//! limit and a size limit on each.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::header::{CONNECTION, HOST};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;

/// The time a device has to accept a connection; and to answer in all.
pub const CONNECT: Duration = Duration::from_secs(3);
pub const TIMEOUT: Duration = Duration::from_secs(6);
/// The largest answer read: `Status 0` of a device with many sensors.
pub const MAX_ANSWER: usize = 16 * 1024;
/// The user name of Tasmota's web password.
const USER: &str = "admin";

/// `host` or `host:port`, port 80 when left out.
pub fn authority(host: &str) -> String {
    let h = host.trim();
    let h = h.strip_prefix("http://").unwrap_or(h).trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port { h.to_owned() } else { format!("{h}:80") }
}

/// Percent-encodes a query value: everything but letters, digits and
/// `-_.~`.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path of a command, with the password when there is one.
pub fn path(command: &str, password: Option<&str>) -> String {
    match password {
        Some(pw) => format!("/cm?user={USER}&password={}&cmnd={}", encode(pw), encode(command)),
        None => format!("/cm?cmnd={}", encode(command)),
    }
}

/// Sends one command and reads its JSON answer. A refused password is an
/// error of kind `PermissionDenied`; an answer that is not Tasmota's JSON
/// one of kind `InvalidData`.
pub async fn command(host: &str, password: Option<&str>, command: &str) -> io::Result<Value> {
    let body = tokio::time::timeout(TIMEOUT, get(host, &path(command, password)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device took too long to answer"))??;
    let v: Value =
        serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    // Older firmware answers a missing password with a warning.
    if v["WARNING"].as_str().is_some_and(|w| w.contains("password")) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "HTTP 401"));
    }
    Ok(v)
}

async fn get(host: &str, path: &str) -> io::Result<Bytes> {
    let addr = authority(host);
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = stream.set_nodelay(true);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::get(path)
        .header(HOST, addr.trim_end_matches(":80"))
        .header(CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        match res.status() {
            StatusCode::UNAUTHORIZED => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "HTTP 401"));
            }
            StatusCode::NOT_FOUND => return Err(io::Error::new(io::ErrorKind::NotFound, "HTTP 404")),
            s if !s.is_success() => return Err(io::Error::other(format!("HTTP {}", s.as_u16()))),
            _ => {}
        }
        let body = Limited::new(res.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(body.to_bytes())
    }
    .await;
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_encoded() {
        assert_eq!(path("Status 0", None), "/cm?cmnd=Status%200");
        assert_eq!(
            path("Power1 ON", Some("a&b#c d%")),
            "/cm?user=admin&password=a%26b%23c%20d%25&cmnd=Power1%20ON"
        );
        assert_eq!(
            path("HSBColor 120,100,50", None),
            "/cm?cmnd=HSBColor%20120%2C100%2C50"
        );
        assert_eq!(authority("192.168.1.40"), "192.168.1.40:80");
        assert_eq!(authority("127.0.0.1:8080"), "127.0.0.1:8080");
    }
}
