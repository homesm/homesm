//! A small HTTP/1.1 client: Samsung's device information and the UPnP
//! descriptions TVs answer searches with. One connection per request, a
//! time limit and a size limit on each.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::Request;
use hyper::header::{CONNECTION, HOST};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

/// The time to connect, and the time for the whole request.
const CONNECT: Duration = Duration::from_secs(3);
const REQUEST: Duration = Duration::from_secs(6);

/// `GET http://host:port/path`, at most `limit` bytes of body.
pub async fn get(host: &str, port: u16, path: &str, limit: usize) -> io::Result<Bytes> {
    tokio::time::timeout(REQUEST, fetch(host, port, path, limit))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{host}:{port}{path} took too long"),
            )
        })?
}

async fn fetch(host: &str, port: u16, path: &str, limit: usize) -> io::Result<Bytes> {
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{host}:{port} did not answer")))??;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request; it ends with the
    // response, as the request asks the TV to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let result = async {
        let req = Request::get(path)
            .header(HOST, authority)
            .header(CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(io::Error::other)?;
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

/// `http://host:port/path` split; port 80 when left out.
pub fn split(url: &str) -> Option<(String, u16, String)> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("HTTP://"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (h, p.parse().ok()?),
        _ => (authority, 80),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| (host.to_owned(), port, path.to_owned()))
}

/// The text of the first `<name>…</name>` in a small XML document, with
/// the five predefined entities read; enough for a description's
/// `friendlyName` and `modelName`.
pub fn xml_text(doc: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = doc.find(&open)? + open.len();
    let end = start + doc[start..].find(&format!("</{name}>"))?;
    let raw = &doc[start..end];
    Some(
        raw.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn urls_and_texts() {
        assert_eq!(
            split("http://192.168.1.30:1528/desc.xml"),
            Some(("192.168.1.30".into(), 1528, "/desc.xml".into()))
        );
        assert_eq!(
            split("http://tv.local"),
            Some(("tv.local".into(), 80, "/".into()))
        );
        assert_eq!(split("https://x:1/"), None);
        let d = "<root><device><friendlyName>Living &amp; room</friendlyName><modelName>OLED55C9</modelName></device></root>";
        assert_eq!(xml_text(d, "friendlyName").as_deref(), Some("Living & room"));
        assert_eq!(xml_text(d, "modelName").as_deref(), Some("OLED55C9"));
        assert_eq!(xml_text(d, "UDN"), None);
    }
}
