//! HTTP/1.1 `POST` to a device, for KLAP and Tapo's secure passthrough:
//! one connection per request, with a time limit and a size limit, and the
//! header names written in title case (`Content-Type`), as the devices'
//! own web server expects them.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use hyper::header::{CONNECTION, CONTENT_TYPE, COOKIE, HOST, SET_COOKIE};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

/// The time a device has to accept a connection; and to answer in all.
pub const CONNECT: Duration = Duration::from_secs(3);
pub const TIMEOUT: Duration = Duration::from_secs(6);
/// The largest answer read: a power strip's list of outlets.
pub const MAX_ANSWER: usize = 64 * 1024;
/// The session's cookie.
pub const SESSION: &str = "TP_SESSIONID";

/// A device's answer.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Bytes,
    /// `TP_SESSIONID=…`, when it set the session's cookie.
    pub cookie: Option<String>,
    /// How long the session lasts, in seconds, when the cookie says
    /// (`TIMEOUT=`).
    pub lasts: Option<u64>,
}

/// The session's cookie and its `TIMEOUT` from `Set-Cookie` headers.
pub fn session_cookie<'a>(headers: impl Iterator<Item = &'a str>) -> (Option<String>, Option<u64>) {
    let mut cookie = None;
    let mut lasts = None;
    for h in headers {
        for item in h.split(';') {
            let Some((k, v)) = item.trim().split_once('=') else {
                continue;
            };
            if k.trim() == SESSION && !v.trim().is_empty() {
                cookie = Some(format!("{SESSION}={}", v.trim()));
            } else if k.trim().eq_ignore_ascii_case("timeout") {
                lasts = v.trim().parse().ok();
            }
        }
    }
    (cookie, lasts)
}

/// `host:port`.
pub fn authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Sends one `POST` and reads the answer, whatever its status.
/// `kind` is the body's content type: `application/octet-stream` for KLAP,
/// `application/json` for the passthrough.
pub async fn post(
    host: &str,
    port: u16,
    path: &str,
    kind: &str,
    body: Vec<u8>,
    cookie: Option<&str>,
) -> io::Result<Answer> {
    tokio::time::timeout(TIMEOUT, send(host, port, path, kind, body, cookie))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device took too long to answer"))?
}

async fn send(
    host: &str,
    port: u16,
    path: &str,
    kind: &str,
    body: Vec<u8>,
    cookie: Option<&str>,
) -> io::Result<Answer> {
    let addr = authority(host, port);
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = stream.set_nodelay(true);
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .title_case_headers(true)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut req = Request::post(path)
        .header(HOST, addr.as_str())
        .header(CONTENT_TYPE, kind)
        .header(CONNECTION, "close");
    if let Some(c) = cookie {
        req = req.header(COOKIE, c);
    }
    let req = req.body(Full::new(Bytes::from(body))).map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        let status = res.status().as_u16();
        let (cookie, lasts) = session_cookie(
            res.headers()
                .get_all(SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok()),
        );
        let body = Limited::new(res.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_bytes();
        Ok(Answer {
            status,
            body,
            cookie,
            lasts,
        })
    }
    .await;
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_cookie_is_read_with_its_timeout() {
        let (c, t) = session_cookie(["TP_SESSIONID=5A8F31C2;TIMEOUT=86400"].into_iter());
        assert_eq!(c.as_deref(), Some("TP_SESSIONID=5A8F31C2"));
        assert_eq!(t, Some(86400));
        let (c, t) = session_cookie(["other=1", "TP_SESSIONID=AB; Path=/"].into_iter());
        assert_eq!(c.as_deref(), Some("TP_SESSIONID=AB"));
        assert_eq!(t, None);
        assert_eq!(session_cookie(std::iter::empty()).0, None);
        assert_eq!(authority("192.168.1.20", 80), "192.168.1.20:80");
    }
}
