//! A small HTTP/1.1 client for WLED's JSON files: one connection per
//! request, a time limit and a size limit on each.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::Request;
use hyper::header::{CONNECTION, HOST};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;

/// The time a light has to answer one request.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// `host` or `host:port`, port 80 when left out.
pub fn authority(host: &str) -> String {
    let h = host.trim();
    let h = h.strip_prefix("http://").unwrap_or(h).trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port { h.to_owned() } else { format!("{h}:80") }
}

/// Opens a TCP connection to a light, within the time limit.
pub async fn connect(host: &str) -> io::Result<TcpStream> {
    let addr = authority(host);
    let stream = tokio::time::timeout(TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// `GET path` and the body read as JSON, at most `limit` bytes.
pub async fn get_json(host: &str, path: &str, limit: usize) -> io::Result<Value> {
    let body = tokio::time::timeout(TIMEOUT * 2, get(host, path, limit))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{host}{path} took too long")))??;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

async fn get(host: &str, path: &str, limit: usize) -> io::Result<Bytes> {
    let stream = connect(host).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request; it ends with the
    // response, as the request asks the light to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::get(path)
        .header(HOST, authority(host).trim_end_matches(":80"))
        .header(CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        if !res.status().is_success() {
            return Err(io::Error::other(format!("{path}: HTTP {}", res.status())));
        }
        let body = Limited::new(res.into_body(), limit)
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
    fn authorities() {
        assert_eq!(authority("192.168.1.5"), "192.168.1.5:80");
        assert_eq!(authority("wled-kitchen.local"), "wled-kitchen.local:80");
        assert_eq!(authority("127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(authority(" http://10.0.0.2/ "), "10.0.0.2:80");
    }
}
