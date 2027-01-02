//! A small HTTP/1.1 client for SLZB devices and SMHUBs: one connection per
//! request, over TCP (an SLZB, which serves HTTP on port 80 only; the hub
//! HomeSM runs on, on `127.0.0.1:8000`) or over TLS with a hub's pinned
//! certificate, with a time limit and a size limit on each. It also opens
//! the connection a WebSocket runs on.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST, HeaderName, HeaderValue, SET_COOKIE};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::tls::{self, Expect};

/// The time a device has to accept a connection.
pub const CONNECT: Duration = Duration::from_secs(3);
/// The time one request may take in all.
pub const TOTAL: Duration = Duration::from_secs(6);
/// Headers of an answer kept, at most, and the length of each.
const MAX_HEADERS: usize = 8;
const MAX_HEADER: usize = 4096;

/// `host:port` of an address a person typed or a device announced, with
/// `port` when it names none.
pub fn authority(host: &str, port: u16) -> String {
    let h = host.trim();
    let h = h
        .strip_prefix("http://")
        .or_else(|| h.strip_prefix("https://"))
        .unwrap_or(h)
        .trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port {
        h.to_owned()
    } else {
        format!("{h}:{port}")
    }
}

/// The host of `host:port`.
pub fn host_of(authority: &str) -> &str {
    match authority.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => h,
        _ => authority,
    }
}

/// Where a request goes.
#[derive(Debug, Clone)]
pub enum Target {
    /// `host:port` over TCP.
    Plain(String),
    /// `host:port` over TLS, with the certificate it must show.
    Tls(String, Expect),
}

impl Target {
    pub fn authority(&self) -> &str {
        match self {
            Target::Plain(a) | Target::Tls(a, _) => a,
        }
    }
}

/// A connection: plain, or with TLS.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Opens a connection to the target, within [`CONNECT`].
pub async fn open(target: &Target) -> io::Result<Stream> {
    let addr = target.authority();
    let tcp = tokio::time::timeout(CONNECT, TcpStream::connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = tcp.set_nodelay(true);
    match target {
        Target::Plain(_) => Ok(Stream::Plain(tcp)),
        Target::Tls(a, expect) => {
            let tls = tokio::time::timeout(CONNECT, tls::wrap(tcp, host_of(a), expect.clone()))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{a} did not finish TLS")))??;
            Ok(Stream::Tls(Box::new(tls)))
        }
    }
}

/// One request.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub path: String,
    pub json: Option<Value>,
    /// Further headers. Their values (a cookie, a token) are never logged.
    pub headers: Vec<(&'static str, String)>,
    /// The largest body read.
    pub limit: usize,
    pub total: Duration,
}

impl Call {
    pub fn get(path: impl Into<String>, limit: usize) -> Call {
        Call {
            method: Method::GET,
            path: path.into(),
            json: None,
            headers: Vec::new(),
            limit,
            total: TOTAL,
        }
    }
    /// A change, always with a JSON body (`{}` when there is nothing to
    /// say): SLZB-OS takes a change that does not come from its own page
    /// only with one.
    pub fn send(method: Method, path: impl Into<String>, body: Value, limit: usize) -> Call {
        Call {
            method,
            path: path.into(),
            json: Some(body),
            headers: Vec::new(),
            limit,
            total: TOTAL,
        }
    }
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Call {
        self.headers.push((name, value.into()));
        self
    }
    pub fn total(mut self, total: Duration) -> Call {
        self.total = total;
        self
    }
}

/// An answer, whatever its status.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Bytes,
    /// The cookies the answer sets (`name=value`, without attributes).
    pub cookies: Vec<String>,
    /// The JSON an old SLZB-OS sends in its header `respValuesArr`.
    pub resp_values: Option<String>,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
    /// `error.code` of an error answer.
    pub fn error_code(&self) -> Option<String> {
        self.json()?["error"]["code"].as_str().map(str::to_owned)
    }
    /// The value of the cookie `name`.
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.iter().find_map(|c| {
            let (n, v) = c.split_once('=')?;
            (n.trim() == name && !v.is_empty()).then(|| v.trim().to_owned())
        })
    }
}

/// Sends a request and reads its answer, within its time limit.
pub async fn send(target: &Target, call: &Call) -> io::Result<Answer> {
    tokio::time::timeout(call.total, async {
        let stream = open(target).await?;
        exchange(stream, target, call).await
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{}{} took too long", target.authority(), call.path),
        )
    })?
}

/// The `Host` header: without the usual port of the scheme.
fn host_header(target: &Target) -> String {
    match target {
        Target::Plain(a) => a.strip_suffix(":80").unwrap_or(a).to_owned(),
        Target::Tls(a, _) => a.strip_suffix(":443").unwrap_or(a).to_owned(),
    }
}

async fn exchange(stream: Stream, target: &Target, call: &Call) -> io::Result<Answer> {
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(64 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request and ends with it: the
    // request asks the device to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let host = host_header(target);
    let mut req = Request::builder()
        .method(call.method.clone())
        .uri(call.path.as_str())
        .header(HOST, host)
        .header(CONNECTION, "close");
    for (name, value) in &call.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(io::Error::other)?;
        let value = HeaderValue::from_str(value).map_err(io::Error::other)?;
        req = req.header(name, value);
    }
    let body = match &call.json {
        Some(v) => {
            req = req.header(CONTENT_TYPE, "application/json");
            Bytes::from(v.to_string())
        }
        None => Bytes::new(),
    };
    let req = req.body(Full::new(body)).map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        let status = res.status().as_u16();
        let cookies = res
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .take(MAX_HEADERS)
            .filter_map(|v| v.to_str().ok())
            .filter(|v| v.len() <= MAX_HEADER)
            .filter_map(|v| v.split(';').next())
            .map(str::to_owned)
            .collect();
        let resp_values = res
            .headers()
            .get("respValuesArr")
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= MAX_HEADER)
            .map(str::to_owned);
        let body = Limited::new(res.into_body(), call.limit)
            .collect()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_bytes();
        Ok(Answer {
            status,
            body,
            cookies,
            resp_values,
        })
    }
    .await;
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn authorities() {
        assert_eq!(authority("192.168.1.13", 80), "192.168.1.13:80");
        assert_eq!(authority("slzb-06.local", 80), "slzb-06.local:80");
        assert_eq!(authority("127.0.0.1:8080", 80), "127.0.0.1:8080");
        assert_eq!(authority(" http://10.0.0.2/ ", 80), "10.0.0.2:80");
        assert_eq!(authority("https://smhub.local", 443), "smhub.local:443");
        assert_eq!(host_of("192.168.1.13:80"), "192.168.1.13");
        assert_eq!(host_of("smhub.local"), "smhub.local");
        assert_eq!(host_header(&Target::Plain("10.0.0.2:80".into())), "10.0.0.2");
        assert_eq!(
            host_header(&Target::Plain("10.0.0.2:8080".into())),
            "10.0.0.2:8080"
        );
    }

    #[test]
    fn cookies_and_errors_are_read() {
        let a = Answer {
            status: 401,
            body: Bytes::from_static(br#"{"error":{"code":"wrong_credentials"}}"#),
            cookies: vec!["SLZB_SID3=abc123".into(), "other=x".into()],
            resp_values: None,
        };
        assert!(!a.ok());
        assert_eq!(a.error_code().as_deref(), Some("wrong_credentials"));
        assert_eq!(a.cookie("SLZB_SID3").as_deref(), Some("abc123"));
        assert_eq!(a.cookie("missing"), None);
    }
}
