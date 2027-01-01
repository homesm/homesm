//! A small HTTP/1.1 client for cameras: Reolink's JSON API, ONVIF's SOAP
//! services, and the picture address of a camera added by it. One
//! connection per request, over TCP or over TLS with the camera's pinned
//! certificate (or one the machine's authorities vouch for), with a time
//! limit and a size limit on each, and HTTP digest authentication where the
//! camera asks for it. HTTP Basic is answered only for a login made for it
//! ([`DigestLogin::with_basic`]), and only when the camera asks for it and
//! offers no digest. The body of a video stream (`multipart/x-mixed-replace`,
//! MJPEG) is not read: it never ends.

use std::io;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{
    AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue, WWW_AUTHENTICATE,
};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::digest::{self, Challenge};
use crate::tls::{self, Expect};
use crate::url::Url;

/// The time a camera has to accept a connection.
pub const CONNECT: Duration = Duration::from_secs(3);
/// The time one ordinary request may take in all.
pub const TOTAL: Duration = Duration::from_secs(10);

/// A camera's answer.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn challenge(&self) -> Option<Challenge> {
        digest::best_challenge(
            self.headers
                .get_all(WWW_AUTHENTICATE)
                .iter()
                .filter_map(|v| v.to_str().ok()),
        )
    }
    /// Whether the answer asks for HTTP Basic (the password in the clear).
    pub fn asks_basic(&self) -> bool {
        self.headers.get_all(WWW_AUTHENTICATE).iter().any(|v| {
            v.to_str()
                .is_ok_and(|v| v.trim_start().to_ascii_lowercase().starts_with("basic"))
        })
    }
    /// The answer's media type, lower case, without its parameters.
    pub fn media_type(&self) -> String {
        media_type(&self.headers)
    }
}

fn media_type(headers: &HeaderMap) -> String {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// A video stream's media type: its body never ends and is not read.
pub const STREAM_TYPE: &str = "multipart/x-mixed-replace";

/// An answer's body over its limit, in bytes.
#[derive(Debug)]
struct TooLarge(usize);

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the answer is larger than {} bytes", self.0)
    }
}

impl std::error::Error for TooLarge {}

/// Whether a request failed because the answer's body was over its limit.
pub fn too_large(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<TooLarge>())
}

/// One request.
pub struct Call<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    /// The certificate an `https` address must show.
    pub expect: Option<&'a Expect>,
    pub headers: Vec<(&'static str, String)>,
    pub body: Bytes,
    /// The largest body read.
    pub limit: usize,
    /// The time it may take in all.
    pub total: Duration,
}

/// Sends `call` and reads the answer, whatever its status.
pub async fn exchange(call: &Call<'_>, authorization: Option<String>) -> io::Result<Answer> {
    tokio::time::timeout(call.total, exchange_inner(call, authorization))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{} took too long", call.url)))?
}

async fn exchange_inner(call: &Call<'_>, authorization: Option<String>) -> io::Result<Answer> {
    let addr = call.url.authority();
    let tcp = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = tcp.set_nodelay(true);
    if call.url.https {
        let expect = call
            .expect
            .cloned()
            .ok_or_else(|| io::Error::other("an https address needs a pinned certificate"))?;
        let tls = tls::wrap(tcp, &call.url.host, expect, CONNECT).await?;
        send(tls, call, authorization).await
    } else {
        send(tcp, call, authorization).await
    }
}

async fn send<S>(stream: S, call: &Call<'_>, authorization: Option<String>) -> io::Result<Answer>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .title_case_headers(true)
        .max_buf_size(64 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // The connection is driven beside the request and ends with it: the
    // request asks the camera to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let method = Method::from_bytes(call.method.as_bytes()).map_err(io::Error::other)?;
    let mut req = Request::builder()
        .method(method)
        .uri(call.url.path.as_str())
        .header(HOST, call.url.host_header())
        .header(CONNECTION, "close");
    for (name, value) in &call.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(io::Error::other)?;
        let value = HeaderValue::from_str(value).map_err(io::Error::other)?;
        req = req.header(name, value);
    }
    if let Some(a) = authorization {
        req = req.header(
            AUTHORIZATION,
            HeaderValue::from_str(&a).map_err(io::Error::other)?,
        );
    }
    let req = req.body(Full::new(call.body.clone())).map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let body = if media_type(&headers) == STREAM_TYPE {
            Bytes::new()
        } else {
            Limited::new(res.into_body(), call.limit)
                .collect()
                .await
                .map_err(|e| {
                    if e.is::<http_body_util::LengthLimitError>() {
                        io::Error::new(io::ErrorKind::InvalidData, TooLarge(call.limit))
                    } else {
                        io::Error::new(io::ErrorKind::InvalidData, e.to_string())
                    }
                })?
                .to_bytes()
        };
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

/// What a login answers at once on the next request.
enum Kept {
    /// A digest challenge and the last counter sent with it.
    Digest(Challenge, u32),
    /// HTTP Basic, which the camera asked for.
    Basic,
}

/// A camera's account, for HTTP digest authentication (and HTTP Basic, for
/// a login made with [`DigestLogin::with_basic`]). It keeps the last
/// challenge, so that later requests answer it at once, each with the next
/// counter; a new challenge is taken when the camera refuses or calls the
/// kept one stale.
pub struct DigestLogin {
    pub user: String,
    pub password: String,
    /// HTTP Basic may be answered.
    basic: bool,
    kept: Mutex<Option<Kept>>,
}

impl std::fmt::Debug for DigestLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The password is never written anywhere, logs included.
        f.debug_struct("DigestLogin")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl DigestLogin {
    pub fn new(user: &str, password: &str) -> DigestLogin {
        DigestLogin {
            user: user.to_owned(),
            password: password.to_owned(),
            basic: false,
            kept: Mutex::new(None),
        }
    }

    /// A login that also answers HTTP Basic, when the camera asks for it and
    /// offers no digest: for a camera added by its picture address, whose
    /// person entered the login for that address.
    pub fn with_basic(user: &str, password: &str) -> DigestLogin {
        DigestLogin {
            basic: true,
            ..DigestLogin::new(user, password)
        }
    }

    /// Whether the camera asked for HTTP Basic, and got it.
    pub fn uses_basic(&self) -> bool {
        self.kept.lock().is_ok_and(|k| matches!(*k, Some(Kept::Basic)))
    }

    fn next(&self, method: &str, uri: &str) -> Option<String> {
        let mut kept = self.kept.lock().ok()?;
        match kept.as_mut()? {
            Kept::Digest(c, nc) => {
                *nc += 1;
                Some(digest::authorization(
                    c,
                    *nc,
                    &digest::cnonce(),
                    &self.user,
                    &self.password,
                    method,
                    uri,
                ))
            }
            Kept::Basic => Some(basic(&self.user, &self.password)),
        }
    }

    fn keep(&self, k: Kept) {
        if let Ok(mut kept) = self.kept.lock() {
            *kept = Some(k);
        }
    }

    fn forget(&self) {
        if let Ok(mut k) = self.kept.lock() {
            *k = None;
        }
    }
}

/// HTTP Basic's `Authorization` header (RFC 7617): the user name and the
/// password in base64, which is no secret.
pub fn basic(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

/// Sends `call`, answering a digest challenge: with the kept one at once,
/// and once more with the challenge of a `401` (or HTTP Basic, for a login
/// that allows it). A second `401` is the camera's refusal and is returned
/// as it is: a camera counts failures against guessing, so a refused
/// password is not tried again on the same request.
pub async fn with_login(call: &Call<'_>, login: &DigestLogin) -> io::Result<Answer> {
    let a = exchange(call, login.next(call.method, &call.url.path)).await?;
    if a.status != 401 {
        return Ok(a);
    }
    match a.challenge() {
        Some(c) => login.keep(Kept::Digest(c, 0)),
        None if login.basic && a.asks_basic() => login.keep(Kept::Basic),
        None => {
            login.forget();
            return Ok(a);
        }
    }
    let b = exchange(call, login.next(call.method, &call.url.path)).await?;
    if b.status == 401 {
        login.forget();
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_is_answered_only_when_allowed() {
        // RFC 7617's example.
        assert_eq!(
            basic("Aladdin", "open sesame"),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        let digest_only = DigestLogin::new("u", "p");
        assert!(!digest_only.basic && !digest_only.uses_basic());
        let l = DigestLogin::with_basic("Aladdin", "open sesame");
        assert!(
            l.next("GET", "/").is_none(),
            "nothing is sent before the camera asks"
        );
        l.keep(Kept::Basic);
        assert!(l.uses_basic());
        assert_eq!(
            l.next("GET", "/snap.jpg").as_deref(),
            Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
        );
        l.forget();
        assert!(!l.uses_basic());
        let mut headers = HeaderMap::new();
        headers.append(WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"cam\""));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("Image/JPEG; charset=x"));
        let a = Answer {
            status: 401,
            headers,
            body: Bytes::new(),
        };
        assert!(a.asks_basic() && a.challenge().is_none());
        assert_eq!(a.media_type(), "image/jpeg");
    }
}
