//! HTTPS for the link's two kinds of calls: to the account service and to a
//! certificate authority. hyper's client on rustls (aws-lc-rs), HTTP/1.1, one
//! connection per request, the machine's own root certificates and the ones
//! `--extra-roots` names. Every response header is kept: ACME reads
//! `Replay-Nonce`, `Location`, `Link` and `Retry-After`.
//!
//! The machine's root certificates are read when a request is due and let
//! go with it, as the module kit's client does: the link calls out once a
//! day, when someone looks at the Remote Link page and while a certificate is
//! ordered, and holds no list of roots in between.
//!
//! Plain HTTP is spoken to this machine only (a Remote Link of one's own behind a
//! proxy on the same machine).

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONNECTION, HOST, HeaderValue, USER_AGENT};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::limits::CONNECT_TIMEOUT;

/// Why a request has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// No connection: the name is not found, the server does not accept, or
    /// TLS fails.
    Unreachable(String),
    /// A connection, and no answer that can be read.
    Failed(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Unreachable(why) | HttpError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for HttpError {}

/// The client. It holds the certificates `--extra-roots` named, and reads the
/// machine's own for each request. Its TLS follows one kind of link
/// (`homesm_tls::Link`): `Own` to the account service, `Outside` to a
/// certificate authority.
pub struct Http {
    extra: Vec<CertificateDer<'static>>,
    agent: HeaderValue,
    link: homesm_tls::Link,
}

impl Http {
    /// `extra`: the roots `--extra-roots` names, trusted beside the machine's
    /// own. `version` is HomeSM's, for the `User-Agent`. `link`: the rules
    /// of its TLS.
    pub fn new(extra: Vec<CertificateDer<'static>>, version: &str, link: homesm_tls::Link) -> Http {
        let agent = HeaderValue::from_str(&format!("homesm/{version}"))
            .unwrap_or_else(|_| HeaderValue::from_static("homesm"));
        Http { extra, agent, link }
    }

    /// TLS for one request: the machine's root certificates, read now, and
    /// the ones `--extra-roots` named.
    fn connector(&self) -> Result<tokio_rustls::TlsConnector, String> {
        let mut certs = rustls_native_certs::load_native_certs().certs;
        certs.extend(self.extra.iter().cloned());
        let mut roots = rustls::RootCertStore::empty();
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(
                "this machine has no root certificates (a package such as ca-certificates gives them)"
                    .to_owned(),
            );
        }
        self.link
            .client()
            .map(|b| {
                let config = b.with_root_certificates(roots).with_no_client_auth();
                tokio_rustls::TlsConnector::from(Arc::new(config))
            })
            .map_err(|e| format!("TLS cannot be set up: {e}"))
    }

    /// Sends a request whose address is whole (`https://host/path`) and
    /// reads the answer, at most `limit` bytes of it, within `timeout`.
    pub async fn request(
        &self,
        req: Request<Full<Bytes>>,
        timeout: Duration,
        limit: usize,
    ) -> Result<Response<Bytes>, HttpError> {
        let host = req.uri().host().unwrap_or_default().to_owned();
        match tokio::time::timeout(timeout, self.once(req, limit)).await {
            Ok(answer) => answer,
            Err(_) => Err(HttpError::Failed(format!(
                "{host} did not answer within {} s",
                timeout.as_secs()
            ))),
        }
    }

    async fn once(&self, req: Request<Full<Bytes>>, limit: usize) -> Result<Response<Bytes>, HttpError> {
        let uri = req.uri().clone();
        let Some(named) = uri.host() else {
            return Err(HttpError::Failed("an address without a host".into()));
        };
        // An IPv6 address stands in brackets in an address.
        let host = named.trim_start_matches('[').trim_end_matches(']').to_owned();
        let https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") if is_this_machine(&host) => false,
            _ => {
                return Err(HttpError::Failed(format!(
                    "{host}: only https addresses are called"
                )));
            }
        };
        let port = uri.port_u16().unwrap_or(if https { 443 } else { 80 });
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| HttpError::Unreachable(format!("{host} did not accept a connection")))?
            .map_err(|e| HttpError::Unreachable(format!("{host} cannot be reached: {e}")))?;
        let _ = tcp.set_nodelay(true);
        if !https {
            return exchange(tcp, req, &self.agent, limit).await;
        }
        let connector = self.connector().map_err(HttpError::Unreachable)?;
        let name = ServerName::try_from(host.clone())
            .map_err(|_| HttpError::Failed(format!("{host} is not a host name")))?;
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp))
            .await
            .map_err(|_| HttpError::Unreachable(format!("{host} did not finish the secure connection")))?
            .map_err(|e| HttpError::Unreachable(format!("a secure connection to {host} failed: {e}")))?;
        exchange(tls, req, &self.agent, limit).await
    }
}

/// Whether the link calls an address: `https://`, or `http://` on this
/// machine. The reason when it does not.
pub fn check_address(address: &str) -> Result<(), String> {
    let uri: hyper::Uri = address.parse().map_err(|_| "not an address".to_owned())?;
    let host = uri.host().ok_or("an address without a host")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match uri.scheme_str() {
        Some("https") => Ok(()),
        Some("http") if is_this_machine(host) => Ok(()),
        _ => Err("only https addresses are called".into()),
    }
}

fn is_this_machine(host: &str) -> bool {
    host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
}

async fn exchange<S>(
    io: S,
    req: Request<Full<Bytes>>,
    agent: &HeaderValue,
    limit: usize,
) -> Result<Response<Bytes>, HttpError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let failed = |e: &dyn std::fmt::Display| HttpError::Failed(e.to_string());
    let (mut parts, body) = req.into_parts();
    let authority = parts
        .uri
        .authority()
        .map(|a| a.as_str().to_owned())
        .unwrap_or_default();
    let target = parts.uri.path_and_query().map_or("/", |p| p.as_str()).to_owned();
    parts.uri = target.parse().map_err(|e| failed(&e))?;
    parts
        .headers
        .insert(HOST, HeaderValue::from_str(&authority).map_err(|e| failed(&e))?);
    parts
        .headers
        .insert(CONNECTION, HeaderValue::from_static("close"));
    parts.headers.insert(USER_AGENT, agent.clone());
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| failed(&e))?;
    // The connection is driven beside the request and ends with the answer.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let answer = async {
        let res = sender
            .send_request(Request::from_parts(parts, body))
            .await
            .map_err(|e| failed(&e))?;
        let (head, body) = res.into_parts();
        let body = Limited::new(body, limit)
            .collect()
            .await
            .map_err(|e| HttpError::Failed(format!("{authority}: {e}")))?
            .to_bytes();
        Ok(Response::from_parts(head, body))
    }
    .await;
    driver.abort();
    answer
}
