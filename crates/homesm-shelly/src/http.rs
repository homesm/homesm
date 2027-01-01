//! A small HTTP/1.1 client for looking a device up and for the first
//! generation's requests: one connection per request, a time limit and a
//! size limit on each.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::header::{AUTHORIZATION, CONNECTION, HOST};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;

/// The time a device has to answer one request, and to accept a connection.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// `host` or `host:port`, port 80 when left out.
pub fn authority(host: &str) -> String {
    let h = host.trim();
    let h = h.strip_prefix("http://").unwrap_or(h).trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port { h.to_owned() } else { format!("{h}:80") }
}

/// Opens a TCP connection to a device, within the time limit.
pub async fn connect(host: &str) -> io::Result<TcpStream> {
    let addr = authority(host);
    let stream = tokio::time::timeout(TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// `GET path` and the body read as JSON, at most `limit` bytes. An answer
/// of 404 is an error of kind `NotFound`.
pub async fn get_json(host: &str, path: &str, limit: usize) -> io::Result<Value> {
    get_json_as(host, path, limit, None).await
}

/// The same with an `Authorization` header (a first-generation device's
/// basic authentication). An answer of 401 is an error of kind
/// `PermissionDenied`; another error answer carries the start of what the
/// device said.
pub async fn get_json_as(host: &str, path: &str, limit: usize, auth: Option<&str>) -> io::Result<Value> {
    let body = tokio::time::timeout(TIMEOUT * 2, get(host, path, limit, auth))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{path} took too long")))??;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The address of this machine that a device sees: the local end of a
/// connection to it.
pub async fn local_ip(host: &str) -> io::Result<std::net::IpAddr> {
    let s = connect(host).await?;
    Ok(s.local_addr()?.ip())
}

/// What an error answer says, cut short.
const MAX_ERROR_TEXT: usize = 120;

async fn get(host: &str, path: &str, limit: usize, auth: Option<&str>) -> io::Result<Bytes> {
    let stream = connect(host).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request; it ends with the
    // response, as the request asks the device to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut req = Request::get(path)
        .header(HOST, authority(host).trim_end_matches(":80"))
        .header(CONNECTION, "close");
    if let Some(a) = auth {
        req = req.header(AUTHORIZATION, a);
    }
    let req = req.body(Empty::<Bytes>::new()).map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        let status = res.status();
        if status == StatusCode::NOT_FOUND {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{path}: HTTP 404"),
            ));
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{path}: HTTP 401"),
            ));
        }
        let body = Limited::new(res.into_body(), limit)
            .collect()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_bytes();
        if !status.is_success() {
            let said: String = String::from_utf8_lossy(&body)
                .trim()
                .chars()
                .take(MAX_ERROR_TEXT)
                .collect();
            let said = if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            };
            return Err(io::Error::other(format!("HTTP {}{said}", status.as_u16())));
        }
        Ok(body)
    }
    .await;
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorities() {
        assert_eq!(authority("192.168.1.5"), "192.168.1.5:80");
        assert_eq!(
            authority("shellyplus1pm-441793d69718.local"),
            "shellyplus1pm-441793d69718.local:80"
        );
        assert_eq!(authority("127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(authority(" http://10.0.0.2/ "), "10.0.0.2:80");
    }
}
