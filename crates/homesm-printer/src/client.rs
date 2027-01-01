//! IPP over HTTP (`ipp://`, port 631) and over TLS (`ipps://`): one POST
//! of `application/ipp` per request, one connection each, with a time
//! limit and a size limit.
//!
//! A printer shows a certificate it made itself, which no authority vouches
//! for. Over IPPS the module checks that the printer holds the
//! certificate's key (the handshake, with the signature algorithms of homesm-tls) and
//! that it is the very certificate (its SHA-256) the printer showed when it
//! was added; while it is added, any certificate is accepted and recorded.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::ipp::{self, Answer};

/// The time a printer has to accept a connection, and to answer in all.
pub const CONNECT: Duration = Duration::from_secs(3);
pub const TIMEOUT: Duration = Duration::from_secs(8);
/// The largest answer read: a printer that sends more than it was asked
/// for (its media, its colour profiles) is cut off here.
pub const MAX_ANSWER: usize = 64 * 1024;
pub const PORT: u16 = 631;

/// What a TLS connection accepts.
#[derive(Debug, Clone)]
pub enum Trust {
    /// Any certificate, recorded here: while a printer is added.
    Learn(Arc<Mutex<Option<String>>>),
    /// Only the certificate with this SHA-256.
    Pin(String),
}

/// Where a printer answers.
#[derive(Debug, Clone)]
pub struct Target {
    /// `host` or `host:port`, 631 when left out.
    pub host: String,
    /// The resource path without its leading `/`: `ipp/print`.
    pub path: String,
    /// IPPS, and what certificate it accepts.
    pub tls: Option<Trust>,
}

/// `host:port`, port 631 when left out.
pub fn authority(host: &str) -> String {
    let h = host.trim().trim_end_matches('/');
    let has_port = h.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    if has_port {
        h.to_owned()
    } else {
        format!("{h}:{PORT}")
    }
}

impl Target {
    /// The printer's URI, as the request names it.
    pub fn uri(&self) -> String {
        let scheme = if self.tls.is_some() { "ipps" } else { "ipp" };
        format!(
            "{scheme}://{}/{}",
            authority(&self.host),
            self.path.trim_start_matches('/')
        )
    }
}

pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
struct Verifier {
    trust: Trust,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let sha256 = fingerprint(end_entity);
        match &self.trust {
            Trust::Learn(slot) => {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(sha256);
                }
                Ok(ServerCertVerified::assertion())
            }
            Trust::Pin(pin) if *pin == sha256 => Ok(ServerCertVerified::assertion()),
            Trust::Pin(_) => Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn config(trust: Trust) -> io::Result<Arc<ClientConfig>> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Arc::new(Verifier {
        trust,
        provider: provider.clone(),
    });
    let c = homesm_tls::Link::DeviceClient
        .client()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(c))
}

async fn post<S>(stream: S, host: &str, path: &str, body: Vec<u8>) -> io::Result<Bytes>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::post(format!("/{}", path.trim_start_matches('/')))
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/ipp")
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::from(body)))
        .map_err(io::Error::other)?;
    let result = async {
        let res = sender.send_request(req).await.map_err(io::Error::other)?;
        match res.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the printer asks for a user name and password (HTTP 401)",
                ));
            }
            StatusCode::NOT_FOUND => return Err(io::Error::new(io::ErrorKind::NotFound, "HTTP 404")),
            StatusCode::UPGRADE_REQUIRED => {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    "the printer takes IPP only over TLS (HTTP 426)",
                ));
            }
            s => return Err(io::Error::other(format!("HTTP {}", s.as_u16()))),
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

async fn exchange(t: &Target, body: Vec<u8>) -> io::Result<Bytes> {
    let addr = authority(&t.host);
    let tcp = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = tcp.set_nodelay(true);
    let path = t.path.clone();
    match &t.tls {
        None => post(tcp, &addr, &path, body).await,
        Some(trust) => {
            let host = addr.rsplit_once(':').map_or(addr.as_str(), |(h, _)| h);
            let name = match host.parse::<std::net::IpAddr>() {
                Ok(ip) => ServerName::IpAddress(ip.into()),
                Err(_) => ServerName::try_from(host.to_owned())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
            };
            let tls = TlsConnector::from(config(trust.clone())?)
                .connect(name, tcp)
                .await?;
            post(tls, &addr, &path, body).await
        }
    }
}

/// Asks a printer for its state and supplies.
pub async fn attributes(t: &Target, id: u32) -> io::Result<Answer> {
    let body = ipp::request(&t.uri(), id);
    let bytes = tokio::time::timeout(TIMEOUT, exchange(t, body))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the printer took too long to answer"))??;
    let a = ipp::parse(&bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the answer is not IPP"))?;
    if !a.ok() {
        let kind = if a.status == 0x0406 {
            io::ErrorKind::NotFound
        } else {
            io::ErrorKind::Other
        };
        return Err(io::Error::new(
            kind,
            format!("the printer answered with IPP status 0x{:04x}", a.status),
        ));
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_name_the_printer() {
        let t = Target {
            host: "192.168.1.30".into(),
            path: "ipp/print".into(),
            tls: None,
        };
        assert_eq!(t.uri(), "ipp://192.168.1.30:631/ipp/print");
        let t = Target {
            host: "printer.local:8631".into(),
            path: "/printers/office".into(),
            tls: Some(Trust::Pin("ab".into())),
        };
        assert_eq!(t.uri(), "ipps://printer.local:8631/printers/office");
    }
}
