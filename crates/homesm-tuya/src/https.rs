//! HTTPS to Tuya's device-sharing API: rustls with homesm-tls's rules for the internet
//! and the machine's
//! own root certificates, HTTP/1.1, JSON bodies. A client keeps one
//! connection open for the requests of one round (the device list after a
//! start), so that its TLS handshake is made once, and closes it when the
//! round ends. Plain HTTP is taken only for an address on this machine: the
//! fakes the tests start.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;

/// The time a server has to accept a connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time one request may take in all.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The largest answer taken: a home's device list, encrypted.
pub const LIMIT: usize = 2 * 1024 * 1024;

pub fn user_agent() -> String {
    format!("homesm/{} +https://home-sm.com", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The path and query.
    pub target: String,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("{url} is not an https address"));
        };
        let (authority, target) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (
                h,
                p.parse::<u16>().map_err(|_| format!("{url} has no valid port"))?,
            ),
            None => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(format!("{url} has no valid host"));
        }
        if !tls && !is_local(host) {
            return Err(format!("{host} must be reached over HTTPS"));
        }
        Ok(Url {
            tls,
            host: host.to_ascii_lowercase(),
            port,
            target: target.to_owned(),
        })
    }

    pub fn origin(&self) -> String {
        format!(
            "{}://{}:{}",
            if self.tls { "https" } else { "http" },
            self.host,
            self.port
        )
    }
}

/// An address on this machine: plain connections are allowed only there.
pub fn is_local(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

/// The TLS set-up with the machine's roots; read when a client is made.
pub fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    if added == 0 {
        return Err(match found.errors.first() {
            Some(e) => format!("no root certificates could be read on this machine ({e})"),
            None => "this machine has no root certificates (a package such as ca-certificates gives them)"
                .to_owned(),
        });
    }
    homesm_tls::Link::Outside
        .client()
        .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
        .map_err(|e| format!("TLS cannot be set up: {e}"))
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// A client for one round of requests.
pub struct Client {
    tls: Option<Result<Arc<rustls::ClientConfig>, String>>,
    conn: Option<(String, SendRequest<Full<Bytes>>, tokio::task::JoinHandle<()>)>,
}

impl Default for Client {
    fn default() -> Self {
        Client::new()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some((_, _, task)) = self.conn.take() {
            task.abort();
        }
    }
}

impl Client {
    pub fn new() -> Client {
        Client {
            tls: None,
            conn: None,
        }
    }

    async fn connect(&mut self, url: &Url) -> Result<(), String> {
        if let Some((_, _, old)) = self.conn.take() {
            old.abort();
        }
        let addr = format!("{}:{}", url.host, url.port);
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| format!("{} did not answer", url.host))?
            .map_err(|e| format!("{} cannot be reached: {e}", url.host))?;
        let _ = tcp.set_nodelay(true);
        let (sender, task) = if url.tls {
            let config = self.tls.get_or_insert_with(tls_config).clone()?;
            let name = ServerName::try_from(url.host.clone())
                .map_err(|_| format!("{} is not a host name", url.host))?;
            let stream = tokio_rustls::TlsConnector::from(config)
                .connect(name, tcp)
                .await
                .map_err(|e| format!("a secure connection to {} failed: {e}", url.host))?;
            let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
                .await
                .map_err(|e| format!("{}: {e}", url.host))?;
            (
                s,
                tokio::spawn(async move {
                    let _ = conn.await;
                }),
            )
        } else {
            let (s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp))
                .await
                .map_err(|e| format!("{}: {e}", url.host))?;
            (
                s,
                tokio::spawn(async move {
                    let _ = conn.await;
                }),
            )
        };
        self.conn = Some((url.origin(), sender, task));
        Ok(())
    }

    /// Sends one request; `body` is JSON. Answers of any status are given
    /// back; only a failed connection is an error.
    pub async fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<Response, String> {
        let u = Url::parse(url)?;
        let host = u.host.clone();
        tokio::time::timeout(TIMEOUT, self.once(method, &u, headers, body))
            .await
            .map_err(|_| format!("{host} did not answer within {} s", TIMEOUT.as_secs()))?
    }

    async fn once(
        &mut self,
        method: &str,
        u: &Url,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<Response, String> {
        // The open connection is used again when it is to the same server
        // and still open; a GET that fails on it is sent once more on a new
        // one (the server may have closed it). Anything else is not sent
        // twice.
        let reused = matches!(&self.conn, Some((o, s, _)) if *o == u.origin() && !s.is_closed());
        if !reused {
            self.connect(u).await?;
        }
        match self.exchange(method, u, headers, body).await {
            Err(_) if reused && method == "GET" => {
                self.connect(u).await?;
                self.exchange(method, u, headers, body).await
            }
            r => r,
        }
    }

    async fn exchange(
        &mut self,
        method: &str,
        u: &Url,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<Response, String> {
        let Some((_, sender, _)) = self.conn.as_mut() else {
            return Err(format!("{} cannot be reached", u.host));
        };
        sender.ready().await.map_err(|e| format!("{}: {e}", u.host))?;
        let host = if (u.tls && u.port == 443) || (!u.tls && u.port == 80) {
            u.host.clone()
        } else {
            format!("{}:{}", u.host, u.port)
        };
        let mut b = Request::builder()
            .method(method)
            .uri(u.target.as_str())
            .header(HOST, host)
            .header(USER_AGENT, user_agent())
            .header(ACCEPT, "application/json");
        if body.is_some() {
            b = b.header(CONTENT_TYPE, "application/json");
        }
        for (n, v) in headers {
            b = b.header(*n, v.as_str());
        }
        let req = b
            .body(Full::new(Bytes::copy_from_slice(body.unwrap_or_default())))
            .map_err(|_| format!("{}: the request could not be built", u.host))?;
        let res = sender
            .send_request(req)
            .await
            .map_err(|e| format!("{}: {e}", u.host))?;
        let status = res.status().as_u16();
        let body = Limited::new(res.into_body(), LIMIT)
            .collect()
            .await
            .map_err(|_| {
                format!(
                    "{}: the answer is larger than {} KiB or broke off",
                    u.host,
                    LIMIT / 1024
                )
            })?
            .to_bytes()
            .to_vec();
        Ok(Response { status, body })
    }
}

/// A value for a URL's query: letters, digits and `-._~` as they are,
/// everything else percent-encoded.
pub fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn addresses() {
        let u = Url::parse("https://apigw.iotbing.com/v1.0/m/life/x?a=1").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.target.as_str()),
            ("apigw.iotbing.com", 443, "/v1.0/m/life/x?a=1")
        );
        assert!(Url::parse("http://127.0.0.1:8080/x").is_ok());
        assert!(
            Url::parse("http://apigw.iotbing.com/x").is_err(),
            "plain HTTP only on this machine"
        );
        assert!(Url::parse("ftp://x").is_err());
        assert_eq!(encode_query("a+b/c=="), "a%2Bb%2Fc%3D%3D");
    }
}
