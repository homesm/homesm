//! A small HTTP/1.1 client for UPnP: descriptions, SOAP actions and GENA
//! subscriptions. One connection per request, with a time limit and a size
//! limit on each, and header names sent in title case (`Soapaction`,
//! `Callback`), which small devices read most reliably.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONNECTION, HOST, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use crate::url::Url;

/// The time a device has to accept a connection.
pub const CONNECT: Duration = Duration::from_secs(3);
/// The time one request may take in all.
pub const TOTAL: Duration = Duration::from_secs(6);

/// A device's answer.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Sends one request to `url` and reads the answer, whatever its status,
/// up to `limit` bytes. `headers` is called with this side's address of the
/// connection, which a GENA callback needs.
pub async fn exchange(
    url: &Url,
    method: &str,
    body: Option<String>,
    limit: usize,
    headers: impl FnOnce(SocketAddr) -> Vec<(&'static str, String)>,
) -> io::Result<Answer> {
    tokio::time::timeout(TOTAL, exchange_inner(url, method, body, limit, headers))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{url} took too long")))?
}

async fn exchange_inner(
    url: &Url,
    method: &str,
    body: Option<String>,
    limit: usize,
    headers: impl FnOnce(SocketAddr) -> Vec<(&'static str, String)>,
) -> io::Result<Answer> {
    let addr = url.authority();
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = stream.set_nodelay(true);
    let local = stream.local_addr()?;
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .title_case_headers(true)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request and ends with it: the
    // request asks the device to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let method = Method::from_bytes(method.as_bytes()).map_err(io::Error::other)?;
    let mut req = Request::builder()
        .method(method)
        .uri(url.path.as_str())
        .header(HOST, url.host_header())
        .header(CONNECTION, "close");
    for (name, value) in headers(local) {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(io::Error::other)?;
        let value = HeaderValue::from_str(&value).map_err(io::Error::other)?;
        req = req.header(name, value);
    }
    let req = req
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let body = Limited::new(res.into_body(), limit)
            .collect()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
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

/// `GET url`, its body as text, at most `limit` bytes; an error unless the
/// status is 2xx.
pub async fn get(url: &Url, limit: usize) -> io::Result<String> {
    let a = exchange(url, "GET", None, limit, |_| Vec::new()).await?;
    if !(200..300).contains(&a.status) {
        return Err(io::Error::other(format!("{url}: HTTP {}", a.status)));
    }
    Ok(a.text())
}
