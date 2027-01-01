//! The phone's end of the link: pairing with a code, opening a link, and
//! HTTP/1.1 through it. The test program (`tools/link-client`) and the
//! core's tests use it; the Android app's library will.
//!
//! What a phone keeps ([`Phone`]): the pinned fingerprint, its id, the
//! generation of its secret and the secret. When the secret moves forward
//! ([`Session::advance`]) the phone computes the next secret first and
//! keeps it beside the old one (`next`) until it knows which the home
//! holds: the answer, or, when the answer was lost, its next link, which
//! tries the next one first ([`Phone::candidate`]) and the old one when the
//! home does not know it.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::client::TlsStream;

use crate::code::Code;
use crate::framed::Framed;
use crate::inside::{self, FIRST_GENERATION, Hello, Preface, Welcome};
use crate::{Error, Exporter, Secret};

/// The longest answer the client reads through the link.
pub const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// What a paired phone keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    /// The link key's fingerprint, pinned.
    pub fingerprint: String,
    /// The phone's id at its home.
    pub id: String,
    /// The generation of `secret`.
    pub generation: u64,
    pub secret: Secret,
    /// The home's addresses: the home network's from the code, then the
    /// list the home's answer to the pairing gave.
    pub addresses: Vec<String>,
    /// The secret of `generation + 1`, computed when a move forward was
    /// asked and its answer did not arrive: the home may hold it.
    pub next: Option<Secret>,
}

impl Phone {
    /// The phone as it would be with its next secret, when it holds one
    /// whose answer it never got: the next link tries it first.
    pub fn candidate(&self) -> Option<Phone> {
        self.next.as_ref().map(|next| Phone {
            generation: self.generation + 1,
            secret: next.clone(),
            next: None,
            ..self.clone()
        })
    }

    /// A link with the next secret was completed: the home holds it; the
    /// old one is forgotten.
    pub fn take_next(&mut self) {
        if let Some(next) = self.next.take() {
            self.secret = next;
            self.generation += 1;
        }
    }

    /// A link with the old secret was completed while the home did not
    /// know the next: the next one is forgotten.
    pub fn drop_next(&mut self) {
        self.next = None;
    }
}

/// A link that is open: the connection inside, and the TLS connection's
/// exporter value.
pub struct Opened<S> {
    pub stream: Framed<TlsStream<S>>,
    pub exporter: Exporter,
}

fn server_name(name: &str) -> Result<ServerName<'static>, Error> {
    ServerName::try_from(name.to_owned()).map_err(|_| Error::Tls(format!("{name:?} is no server name")))
}

/// The outside layer over `io`: TLS with the link's rules, the certificate
/// pinned by `pin`. `name` is the name the TLS asks for: the home's public
/// name through the relay, its address at home (an address sends none).
///
/// # Errors
/// TLS failed, or the certificate is not the pinned one ([`Error::Pin`]).
pub async fn outside<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    pin: &str,
    name: &str,
) -> Result<(TlsStream<S>, Exporter), Error> {
    let config = crate::tls::client_config(pin)?;
    let tls = tokio_rustls::TlsConnector::from(config)
        .connect(server_name(name)?, io)
        .await
        .map_err(|e| {
            let pin = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>())
                == Some(&rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ));
            if pin {
                Error::Pin
            } else {
                Error::Tls(e.to_string())
            }
        })?;
    let exporter = crate::exporter(tls.get_ref().1)?;
    Ok((tls, exporter))
}

/// Opens a link over `io` for `preface`, with `key` as the inside layer's
/// key.
async fn open<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    pin: &str,
    name: &str,
    preface: &Preface,
    key: &Secret,
) -> Result<Opened<S>, Error> {
    let (tls, exporter) = outside(io, pin, name).await?;
    let prologue = crate::prologue(preface.pairing(), &exporter);
    let stream = inside::initiate(tls, preface, key, &prologue).await?;
    Ok(Opened { stream, exporter })
}

/// Pairs with `code` over `io`, at home: the outside layer pinned to the
/// code's fingerprint, the inside layer keyed with the code's secret, the
/// comparison code shown (`show`, with its six digits: the phone shows them
/// and the person checks that the page shows the same before confirming),
/// the phone's name and model; waits for the person to confirm (the code's
/// five minutes at most). Gives what the phone keeps, its first secret
/// derived from the code's secret and this connection's exporter value.
///
/// # Errors
/// The link failed, or the home refused ([`Error::Refused`]): `taken` means
/// another device tried the same code; the person starts again, and checks
/// who is on their network.
pub async fn pair<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    name: &str,
    code: &Code,
    hello: &Hello,
    show: impl FnOnce(&str),
) -> Result<Phone, Error> {
    let preface = Preface::Pair {
        code: code.phone.clone(),
    };
    let mut opened = open(io, &code.fingerprint, name, &preface, &code.secret).await?;
    show(&inside::comparison(opened.stream.handshake_hash())?);
    inside::write_json(&mut opened.stream, hello).await?;
    let welcome: Welcome = inside::read_json(&mut opened.stream)
        .await
        .map_err(|_| Error::Refused("the home ended the pairing".into()))?;
    if let Some(why) = welcome.refused {
        return Err(Error::Refused(why));
    }
    match (welcome.phone, welcome.generation) {
        (Some(id), Some(FIRST_GENERATION)) if id == code.phone => Ok(Phone {
            fingerprint: code.fingerprint.clone(),
            id,
            generation: FIRST_GENERATION,
            secret: crate::pairing_secret(&code.secret, &opened.exporter)?,
            addresses: welcome
                .addresses
                .filter(|a| !a.is_empty() && a.iter().all(|x| crate::code::split_address(x).is_some()))
                .unwrap_or_else(|| code.addresses.clone()),
            next: None,
        }),
        _ => Err(Error::Refused("the home's answer is not one".into())),
    }
}

/// Opens a paired phone's link over `io` with the generation it holds.
///
/// # Errors
/// The link failed: a removed phone, a generation the home no longer
/// holds, another key are all [`Error::Refused`] or [`Error::Inside`].
pub async fn link<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    name: &str,
    phone: &Phone,
) -> Result<Opened<S>, Error> {
    let preface = Preface::Phone {
        id: phone.id.clone(),
        generation: phone.generation,
    };
    open(
        io,
        &phone.fingerprint,
        name,
        &preface,
        &crate::link_key(&phone.secret)?,
    )
    .await
}

/// HTTP/1.1 through an open link.
pub struct Session {
    sender: http1::SendRequest<Full<Bytes>>,
    exporter: Exporter,
}

/// An answer: its status and body.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

impl Session {
    /// Starts HTTP/1.1 over an open link.
    ///
    /// # Errors
    /// The connection broke.
    pub async fn start<S>(opened: Opened<S>) -> Result<Session, Error>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (sender, connection) = http1::handshake(TokioIo::new(opened.stream))
            .await
            .map_err(|e| Error::Io(e.to_string()))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(Session {
            sender,
            exporter: opened.exporter,
        })
    }

    /// Sends a request; `body` as JSON when given.
    ///
    /// # Errors
    /// The connection broke, or the answer is longer than [`MAX_ANSWER`].
    pub async fn request(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Answer, Error> {
        let mut builder = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "home");
        let bytes = match body {
            Some(b) => {
                builder = builder.header("content-type", "application/json");
                Bytes::from(serde_json::to_vec(b).map_err(|e| Error::Io(e.to_string()))?)
            }
            None => Bytes::new(),
        };
        let request = builder
            .body(Full::new(bytes))
            .map_err(|e| Error::Io(e.to_string()))?;
        self.sender.ready().await.map_err(|e| Error::Io(e.to_string()))?;
        let answer = self
            .sender
            .send_request(request)
            .await
            .map_err(|e| Error::Io(e.to_string()))?;
        let status = answer.status().as_u16();
        let body = http_body_util::Limited::new(answer.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(|e| Error::Io(e.to_string()))?
            .to_bytes()
            .to_vec();
        Ok(Answer { status, body })
    }

    /// Moves the phone's secret forward on this link (`POST
    /// /api/v1/phones/advance`): the phone computes the next secret and keeps
    /// it beside the old one (`next`); the home answers the new generation
    /// once it has written it, and only then does the phone take the new
    /// secret and forget the old. Without an answer the phone keeps both,
    /// and its next link tries the new one first. `lose_answer` (tests
    /// only): the answer is read and not taken, as when it was lost.
    ///
    /// # Errors
    /// The home refused (`409`: this link's generation is older than the
    /// one the home holds; the phone links again), or the connection broke.
    pub async fn advance(&mut self, phone: &mut Phone, lose_answer: bool) -> Result<(), Error> {
        phone.next = Some(crate::advance(&phone.secret, &self.exporter)?);
        let answer = self.request("POST", "/api/v1/phones/advance", None).await?;
        if lose_answer {
            return Ok(());
        }
        let generation = answer
            .json()
            .and_then(|v| v.get("generation").and_then(serde_json::Value::as_u64));
        match (answer.status, generation) {
            (200, Some(g)) if g == phone.generation + 1 => {
                phone.take_next();
                Ok(())
            }
            (status, _) => {
                // Refused: the home did not take this move; what it holds is
                // the old secret or one moved from another link.
                if status == 409 {
                    phone.drop_next();
                }
                Err(Error::Refused(format!(
                    "the home did not move the secret forward ({status})"
                )))
            }
        }
    }
}
