//! The tunnel to one relay (docs/contracts/remote-access-protocol.md, "The
//! tunnel"): TCP, TLS 1.3 with the tunnel's protocol name, a self-signed
//! certificate of the hub key's P-384 half as the client's, yamux with the
//! home as its client, the control stream, and one stream for each visitor.
//!
//! **The pin and the proof.** The signed list of relays names each relay's
//! pair by its thumbprint and its P-384 half. The home's TLS takes from the
//! relay only a certificate of that P-384 key, and checks the handshake's
//! signature with it: any other server fails in the handshake, before the
//! home sends its own certificate or anything else. On the control stream
//! the home then sends `hello` with its pair and its proof (an ML-DSA-65
//! signature bound to this TLS connection's exporter value), and takes the
//! relay only when the relay answers `proof` with a pair whose P-384 half is
//! that key, whose thumbprint is the listed one and whose proof verifies.
//! Only then does the home send its licence token. Whatever arrives before
//! the relay's proof verified is not acted on: a `refused` there ends the
//! connection as a lost one, whatever its reason and its wait.
//!
//! One task for each relay keeps its tunnel open: it connects, speaks, and
//! when the tunnel ends connects again after a pause that starts at 1 s and
//! doubles to 60 s, each shortened by up to half at random.
//!
//! **The keep-alive.** yamux pings go out at the interval `welcome` names.
//! The yamux library takes the interval when a session is made, before
//! `welcome` can be read: a tunnel is opened with the contract's 30 s, and
//! when a relay names another interval the tunnel is opened once more with
//! that one, which the task then remembers for the relay. Once more, and at
//! once, only once: a relay that names another interval again (two relays
//! behind one name, or a fault) is connected to after the growing pause,
//! like a tunnel that was lost. A ping that is not answered within 30 s
//! (the library's own limit) ends the tunnel.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use homesm_remote_link_proto::api::Relay;
use homesm_remote_link_proto::key::{EcPublicKey, SigningPair};
use homesm_remote_link_proto::licence::Token;
use homesm_remote_link_proto::tunnel::{
    self as proto, ALPN, DEFAULT_KEEPALIVE_S, EXPORTER_LABEL, EXPORTER_LEN, Goaway, Hello, MAX_KEEPALIVE_S,
    MAX_LINE, MAX_WITHIN_S, MIN_KEEPALIVE_S, Message, Notice, Refused, RefusedReason, Role, VERSIONS,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_yamux::{Config, Session};

use crate::Host;
use crate::limits::{
    CONNECT_TIMEOUT, HELLO_TIMEOUT, MAX_VISITORS, STEADY_AFTER, STREAM_BACKLOG, VERSION_PAUSE,
};
use crate::state::TunnelState;
use crate::visitor::{self, Gate};

/// The hub key as the tunnel presents it: the certificate of its P-384
/// half in TLS, the pair for the proof.
pub struct Identity {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    pair: SigningPair,
}

impl Identity {
    pub fn new(pair: SigningPair) -> Result<Identity, String> {
        let (certificate, key) = crate::cert::hub_identity(&pair)?;
        Ok(Identity {
            certificate,
            key,
            pair,
        })
    }
}

/// What a tunnel's task tells the link.
#[derive(Debug)]
pub enum Told {
    /// The tunnel's state changed. `reason`: with `Refused` the relay's
    /// reason, with `Waiting` `unreachable`, `lost` or `other_key`.
    State {
        state: TunnelState,
        reason: Option<String>,
    },
    /// The relay presented another P-384 key in TLS, or proved another pair,
    /// than the account service named: the list of relays is asked for again.
    OtherKey,
    /// The relay refused the token, or another tunnel took the name: a
    /// fresh token is asked for.
    NeedToken,
    /// Something the people of the home should be told.
    Notice(Notice),
}

/// The pauses before a relay is connected to again.
#[derive(Debug, Clone, Copy)]
pub struct Pauses {
    pub first: Duration,
    pub max: Duration,
}

/// What a tunnel's task needs.
pub struct Tunnel {
    pub relay: Relay,
    pub identity: Arc<Identity>,
    pub gate: Arc<Gate>,
    pub host: Arc<dyn Host>,
    /// The licence token; a renewed one is sent on as it comes.
    pub token: watch::Receiver<Option<Token>>,
    pub told: mpsc::Sender<(String, Told)>,
    /// What the home calls itself in `hello`: `homesm/0.1.0`.
    pub client: String,
    pub pauses: Pauses,
}

/// How one connection ended.
enum End {
    /// `welcome` named another keep-alive interval than the tunnel was
    /// opened with.
    Again,
    Unreachable(String),
    OtherKey,
    /// The tunnel ended without a word.
    Lost(String),
    Refused(Refused),
    /// The relay said it was going down, and the tunnel has finished.
    Left,
}

/// The task of a relay's tunnel. It ends only when it is stopped.
pub async fn run(tunnel: Tunnel) {
    let mut pause = tunnel.pauses.first;
    let mut keepalive = Duration::from_secs(u64::from(DEFAULT_KEEPALIVE_S));
    // The token the relay was last given, in a `token` message.
    let mut sent: Option<Token> = None;
    // The connection before this one ended with another interval named, and
    // this one was opened at once.
    let mut again = false;
    tunnel.tell(TunnelState::Connecting, None).await;
    loop {
        let (end, up_since) = tunnel.once(&mut keepalive, &mut sent).await;
        if up_since.is_some_and(|since| since.elapsed() >= STEADY_AFTER) {
            pause = tunnel.pauses.first;
        }
        let mut token = tunnel.token.clone();
        let wait = match end {
            // Once more with the interval the relay named, at once.
            End::Again if !again => {
                again = true;
                continue;
            }
            // It named another one again: no faster than a lost tunnel.
            End::Again => {
                tracing::debug!(
                    "Remote Link: relay {} names another keep-alive interval each time",
                    tunnel.relay.id
                );
                tunnel.tell(TunnelState::Waiting, Some("lost")).await;
                Wait::Pause
            }
            End::Unreachable(why) => {
                tracing::debug!("Remote Link: relay {}: {why}", tunnel.relay.id);
                tunnel.tell(TunnelState::Waiting, Some("unreachable")).await;
                Wait::Pause
            }
            End::OtherKey => {
                tracing::warn!(
                    "Remote Link: relay {} presented another key than the account service named",
                    tunnel.relay.id
                );
                tunnel.tell(TunnelState::Waiting, Some("other_key")).await;
                tunnel.send(Told::OtherKey).await;
                Wait::Pause
            }
            End::Lost(why) => {
                tracing::debug!(
                    "Remote Link: the tunnel to relay {} ended: {why}",
                    tunnel.relay.id
                );
                tunnel.tell(TunnelState::Waiting, Some("lost")).await;
                Wait::Pause
            }
            End::Left => {
                tunnel.tell(TunnelState::Waiting, Some("lost")).await;
                pause = tunnel.pauses.first;
                Wait::Pause
            }
            End::Refused(refused) => {
                let reason = reason_text(refused.reason);
                tracing::info!(
                    "Remote Link: relay {} refused the tunnel: {reason}",
                    tunnel.relay.id
                );
                tunnel.tell(TunnelState::Refused, Some(reason)).await;
                let named = refused.retry_after_s.map(|s| Duration::from_secs(u64::from(s)));
                match refused.reason {
                    RefusedReason::Version => Wait::For(named.unwrap_or(VERSION_PAUSE)),
                    // Only a new token changes the answer; with `replaced`
                    // the fresh token also says whether this machine is
                    // still the one that is linked.
                    RefusedReason::TokenExpired | RefusedReason::LicenceEnded | RefusedReason::Replaced => {
                        tunnel.send(Told::NeedToken).await;
                        Wait::NewToken
                    }
                    RefusedReason::TokenInvalid | RefusedReason::KeyMismatch => {
                        tunnel.send(Told::NeedToken).await;
                        Wait::PauseOrToken
                    }
                    // Only before the relay's proof, which is a lost connection.
                    RefusedReason::ProofInvalid => Wait::Pause,
                    RefusedReason::Overloaded => match named {
                        Some(named) => Wait::For(named),
                        None => Wait::Pause,
                    },
                }
            }
        };
        again = false;
        let step = jitter(pause);
        match wait {
            Wait::Pause => {
                tokio::time::sleep(step).await;
                pause = (pause * 2).min(tunnel.pauses.max);
            }
            Wait::For(time) => tokio::time::sleep(time).await,
            Wait::NewToken => {
                if !newer(&mut token, &sent).await {
                    return;
                }
            }
            Wait::PauseOrToken => {
                tokio::select! {
                    _ = tokio::time::sleep(step) => {}
                    _ = newer(&mut token, &sent) => {}
                }
                pause = (pause * 2).min(tunnel.pauses.max);
            }
        }
    }
}

/// Waits until the link holds another token than the one the relay was
/// last given. False when the link has stopped.
async fn newer(token: &mut watch::Receiver<Option<Token>>, sent: &Option<Token>) -> bool {
    loop {
        if *token.borrow_and_update() != *sent {
            return true;
        }
        if token.changed().await.is_err() {
            return false;
        }
    }
}

enum Wait {
    /// The growing pause.
    Pause,
    /// The time the relay named.
    For(Duration),
    /// Until a new token has come.
    NewToken,
    /// The growing pause, or a new token before it.
    PauseOrToken,
}

/// A pause shortened by up to half, at random, so that the homes of a relay
/// that comes back do not all arrive in the same instant.
fn jitter(pause: Duration) -> Duration {
    let mut random = [0u8; 2];
    if getrandom::fill(&mut random).is_err() {
        return pause;
    }
    let part = u32::from(u16::from_le_bytes(random));
    pause / 2 + (pause / 2).mul_f64(f64::from(part) / f64::from(u16::MAX))
}

fn reason_text(reason: RefusedReason) -> &'static str {
    match reason {
        RefusedReason::Version => "version",
        RefusedReason::TokenInvalid => "token_invalid",
        RefusedReason::TokenExpired => "token_expired",
        RefusedReason::KeyMismatch => "key_mismatch",
        RefusedReason::LicenceEnded => "licence_ended",
        RefusedReason::Replaced => "replaced",
        RefusedReason::Overloaded => "overloaded",
        RefusedReason::ProofInvalid => "proof_invalid",
    }
}

/// Ends a task when it is dropped.
pub struct Stop(pub tokio::task::JoinHandle<()>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Tunnel {
    async fn send(&self, told: Told) {
        let _ = self.told.send((self.relay.id.clone(), told)).await;
    }

    async fn tell(&self, state: TunnelState, reason: Option<&str>) {
        self.send(Told::State {
            state,
            reason: reason.map(str::to_owned),
        })
        .await;
    }

    /// One connection, from the first byte to its end. Answers how it ended
    /// and since when the tunnel was open, if it was.
    async fn once(&self, keepalive: &mut Duration, sent: &mut Option<Token>) -> (End, Option<Instant>) {
        let relay = &self.relay;
        let unreachable = |why: String| (End::Unreachable(why), None);
        let tcp = match tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((relay.host.as_str(), relay.port)),
        )
        .await
        {
            Ok(Ok(tcp)) => tcp,
            Ok(Err(e)) => return unreachable(e.to_string()),
            Err(_) => return unreachable("no connection in time".into()),
        };
        let _ = tcp.set_nodelay(true);
        let (config, pinned) = match client_config(&self.identity, &relay.ec) {
            Ok(made) => made,
            Err(why) => return unreachable(why),
        };
        let Ok(name) = ServerName::try_from(relay.host.clone()) else {
            return unreachable("the relay's host is no host name".into());
        };
        let connector = tokio_rustls::TlsConnector::from(config);
        let tls = match tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp)).await {
            Ok(Ok(tls)) => tls,
            Ok(Err(_)) if pinned.other.load(Ordering::Relaxed) => return (End::OtherKey, None),
            Ok(Err(e)) => return unreachable(e.to_string()),
            Err(_) => return unreachable("no TLS handshake in time".into()),
        };
        if tls.get_ref().1.alpn_protocol() != Some(ALPN) {
            return unreachable("the relay did not agree on the tunnel's protocol".into());
        }
        // The value that binds both ends' proofs to this one connection. The
        // relay's P-384 key is the listed one: TLS took no other.
        let exporter =
            match tls
                .get_ref()
                .1
                .export_keying_material([0u8; EXPORTER_LEN], EXPORTER_LABEL, Some(&[]))
            {
                Ok(exporter) => exporter,
                Err(e) => return unreachable(format!("no exporter value: {e}")),
            };
        let mut session = Session::new_client(
            tls,
            Config {
                accept_backlog: STREAM_BACKLOG,
                enable_keepalive: true,
                keepalive_interval: *keepalive,
                // One stream for each visitor's connection the home takes, and the control stream.
                max_stream_count: MAX_VISITORS + 1,
                ..Config::default()
            },
        );
        let control = match session.open_stream() {
            Ok(stream) => stream,
            Err(e) => return (End::Lost(e.to_string()), None),
        };
        // The session moves only while it is asked for its next stream: a
        // task of its own asks, and hands each stream over.
        let (streams_tx, mut streams) = mpsc::channel(STREAM_BACKLOG);
        let _session = Stop(tokio::spawn(async move {
            while let Some(Ok(stream)) = session.next().await {
                // A stream beyond the backlog is dropped, which resets it.
                let _ = streams_tx.try_send(stream);
            }
        }));
        let (mut from_relay, mut to_relay) = tokio::io::split(control);
        let mut token = self.token.clone();
        let lost = |why: String| (End::Lost(why), None);
        let pair = &self.identity.pair;
        let home = pair.thumbprint();
        let proof = match proto::prove(pair, Role::Home, &home, &relay.key, &exporter) {
            Ok(proof) => proof,
            Err(e) => return lost(format!("the hub key cannot prove itself: {e}")),
        };
        let hello = Message::Hello(Hello {
            version: VERSIONS.to_vec(),
            client: self.client.clone(),
            key: pair.public().clone(),
            proof,
        });
        if let Err(why) = write(&mut to_relay, &hello).await {
            return lost(why);
        }
        let mut lines = Lines::default();
        let proved = match tokio::time::timeout(HELLO_TIMEOUT, lines.next(&mut from_relay)).await {
            Ok(Ok(Message::Proof(proved))) => proved,
            // Not acted on: nothing the relay says counts before its proof.
            Ok(Ok(Message::Refused(refused))) => {
                return lost(format!(
                    "`refused` ({}) before the relay proved its pair, which is not acted on",
                    reason_text(refused.reason)
                ));
            }
            Ok(Ok(other)) => return lost(format!("`{}` where `proof` was due", other.kind())),
            Ok(Err(why)) => return lost(why),
            Err(_) => return lost("no answer to hello in time".into()),
        };
        if let Err(why) = relay_proved(&proved, &relay.ec, &home, &relay.key, &exporter) {
            return why;
        }
        // The token goes only to a relay that proved the pair the list names.
        // From here on what the relay says is the relay's: a `refused` it
        // sends right after its proof (for the version, the home's proof, or
        // being full) is acted on, also when it closed the connection before
        // the token could be written.
        *sent = token.borrow_and_update().clone();
        let Some(first) = sent.clone() else {
            return lost("the home holds no licence token".into());
        };
        let written = write(&mut to_relay, &Message::Token(proto::Token { token: first })).await;
        let welcome = match tokio::time::timeout(HELLO_TIMEOUT, lines.next(&mut from_relay)).await {
            Ok(Ok(Message::Refused(refused))) => return (End::Refused(refused), None),
            _ if written.is_err() => return lost(written.err().unwrap_or_default()),
            Ok(Ok(Message::Welcome(welcome))) => welcome,
            Ok(Ok(other)) => return lost(format!("`{}` where `welcome` was due", other.kind())),
            Ok(Err(why)) => return lost(why),
            Err(_) => return lost("no answer to the token in time".into()),
        };
        if !VERSIONS.contains(&welcome.version) {
            return lost(format!(
                "the relay chose version {}, which was not offered",
                welcome.version
            ));
        }
        let asked = Duration::from_secs(u64::from(
            welcome.keepalive_s.clamp(MIN_KEEPALIVE_S, MAX_KEEPALIVE_S),
        ));
        if asked != *keepalive {
            *keepalive = asked;
            return (End::Again, None);
        }
        tracing::info!(
            "Remote Link: a tunnel to relay {} is open (session {})",
            relay.id,
            welcome.session
        );
        self.tell(TunnelState::Connected, None).await;
        let up = Instant::now();
        let ended = |end: End| (end, Some(up));
        // Set by `goaway`: when the tunnel is given up.
        let mut leaving: Option<Instant> = None;
        loop {
            let left = async {
                match leaving {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                line = lines.next(&mut from_relay) => match line {
                    Ok(Message::Notice(notice)) => self.send(Told::Notice(notice)).await,
                    Ok(Message::Goaway(goaway)) => {
                        leaving = Some(Instant::now() + within(&goaway));
                        tracing::info!("Remote Link: relay {} is going down", relay.id);
                        self.tell(TunnelState::Leaving, None).await;
                    }
                    Ok(Message::Refused(refused)) => return ended(End::Refused(refused)),
                    Ok(other) => return ended(End::Lost(format!("`{}`, which a relay does not send", other.kind()))),
                    Err(_) if leaving.is_some() => return ended(End::Left),
                    Err(why) => return ended(End::Lost(why)),
                },
                stream = streams.recv() => match stream {
                    Some(stream) => {
                        let (gate, host) = (self.gate.clone(), self.host.clone());
                        tokio::spawn(async move {
                            match visitor::start(stream, &gate).await {
                                Ok(Some(visitor)) => host.serve(visitor),
                                Ok(None) => {}
                                Err(why) => tracing::debug!("Remote Link: a visitor's connection was not served: {why}"),
                            }
                        });
                    }
                    None if leaving.is_some() => return ended(End::Left),
                    None => return ended(End::Lost("the connection closed".into())),
                },
                changed = token.changed() => {
                    if changed.is_err() {
                        return ended(End::Lost("the link stopped".into()));
                    }
                    *sent = token.borrow_and_update().clone();
                    if let Some(renewed) = sent.clone()
                        && let Err(why) = write(&mut to_relay, &Message::Token(proto::Token { token: renewed })).await
                    {
                        return ended(End::Lost(why));
                    }
                }
                _ = left => return ended(End::Left),
            }
        }
    }
}

/// How long a relay that is going down gives the tunnel's streams.
fn within(goaway: &Goaway) -> Duration {
    Duration::from_secs(u64::from(goaway.within_s.unwrap_or(0).min(MAX_WITHIN_S)))
}

/// The control stream's lines as they arrive: at most one control message
/// (64 KiB, `MAX_LINE`) is held.
#[derive(Default)]
struct Lines {
    held: Vec<u8>,
}

impl Lines {
    /// The next message. What was read of an unfinished line stays held, so
    /// a wait that is given up loses nothing.
    async fn next<R: AsyncRead + Unpin>(&mut self, from: &mut R) -> Result<Message, String> {
        loop {
            if let Some((message, used)) = proto::take_line(&self.held).map_err(|e| e.to_string())? {
                self.held.drain(..used);
                return Ok(message);
            }
            let mut chunk = [0u8; 1024];
            let room = (MAX_LINE - self.held.len()).min(chunk.len());
            let n = from.read(&mut chunk[..room]).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the control stream closed".into());
            }
            self.held.extend_from_slice(&chunk[..n]);
        }
    }
}

/// Writes one control message.
async fn write<W: tokio::io::AsyncWrite + Unpin>(to: &mut W, message: &Message) -> Result<(), String> {
    let line = proto::encode(message).map_err(|e| e.to_string())?;
    to.write_all(&line).await.map_err(|e| e.to_string())
}

/// The P-384 key of a certificate: the only thing the home reads of the
/// relay's.
fn presented_key(certificate: &CertificateDer<'_>) -> Result<EcPublicKey, String> {
    let parsed = rustls::server::ParsedCertificate::try_from(certificate).map_err(|e| e.to_string())?;
    EcPublicKey::from_spki_der(&parsed.subject_public_key_info())
        .map_err(|_| "the relay's certificate holds no P-384 key".to_owned())
}

/// What the home asks of the relay's `proof`: the pair is the one the
/// account service named for the relay (its thumbprint), its P-384 half is
/// the listed key the relay presented in TLS, and its proof verifies for
/// this connection. How the connection ends otherwise.
fn relay_proved(
    proved: &proto::Proof,
    presented: &EcPublicKey,
    home: &homesm_remote_link_proto::key::Thumbprint,
    listed: &homesm_remote_link_proto::key::Thumbprint,
    exporter: &[u8; EXPORTER_LEN],
) -> Result<(), (End, Option<Instant>)> {
    if proved.key.thumbprint() != *listed {
        return Err((End::OtherKey, None));
    }
    proto::check_proof(
        &proved.key,
        presented,
        &proved.proof,
        Role::Relay,
        home,
        listed,
        exporter,
    )
    .map_err(|_| {
        (
            End::Lost("the relay's proof of its pair does not verify".into()),
            None,
        )
    })
}

/// Takes from a relay one certificate only: one whose key is the P-384 half
/// the signed list of relays names for it, and whose TLS 1.3 signature
/// verifies with that key. Its name, dates and issuer are not read. Any
/// other server fails in the handshake, before the home's certificate is
/// sent.
#[derive(Debug)]
struct Pinned {
    ec: EcPublicKey,
    algorithms: WebPkiSupportedAlgorithms,
    /// The relay presented a P-384 key, and it was another one.
    other: AtomicBool,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let key = presented_key(end_entity).map_err(rustls::Error::General)?;
        if key != self.ec {
            self.other.store(true, Ordering::Relaxed);
            return Err(rustls::Error::General(
                "the relay presented another key than the account service named".into(),
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("the tunnel is TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if dss.scheme != SignatureScheme::ECDSA_NISTP384_SHA384 {
            return Err(rustls::Error::General("the tunnel is signed with P-384".into()));
        }
        // The certificate is the one `verify_server_cert` took: its key is
        // the listed one.
        if presented_key(cert).map_err(rustls::Error::General)? != self.ec {
            return Err(rustls::Error::General(
                "the relay signed with another key than the account service named".into(),
            ));
        }
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

fn client_config(
    identity: &Identity,
    ec: &EcPublicKey,
) -> Result<(Arc<rustls::ClientConfig>, Arc<Pinned>), String> {
    // Our own link: TLS 1.3, the hybrid key exchange alone, 256-bit ciphers.
    let pinned = Arc::new(Pinned {
        ec: ec.clone(),
        algorithms: homesm_tls::signature_algorithms(),
        other: AtomicBool::new(false),
    });
    let mut config = homesm_tls::Link::Own
        .client()
        .map_err(|e| format!("TLS cannot be set up: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(pinned.clone())
        .with_client_auth_cert(vec![identity.certificate.clone()], identity.key.clone_key())
        .map_err(|e| format!("the hub key cannot be used: {e}"))?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok((Arc::new(config), pinned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_is_shortened_by_half_at_most() {
        for _ in 0..200 {
            let pause = jitter(Duration::from_secs(8));
            assert!(
                pause >= Duration::from_secs(4) && pause <= Duration::from_secs(8),
                "{pause:?}"
            );
        }
    }

    fn pair(n: u8) -> SigningPair {
        crate::cert::tests::pair(n)
    }

    fn pinned(ec: &EcPublicKey) -> Pinned {
        Pinned {
            ec: ec.clone(),
            algorithms: homesm_tls::signature_algorithms(),
            other: AtomicBool::new(false),
        }
    }

    #[test]
    fn a_relay_certificate_is_taken_only_for_the_listed_key() {
        let relay = pair(3);
        let (certificate, _) = crate::cert::hub_identity(&relay).unwrap();
        let name = ServerName::try_from("a.eu1.relay.brand.example").unwrap();
        let now = UnixTime::since_unix_epoch(Duration::from_secs(1));
        let right = pinned(relay.public().ec());
        right
            .verify_server_cert(&certificate, &[], &name, &[], now)
            .unwrap();
        assert!(!right.other.load(Ordering::Relaxed));
        assert_eq!(presented_key(&certificate).unwrap(), *relay.public().ec());
        assert_eq!(
            right.supported_verify_schemes(),
            vec![SignatureScheme::ECDSA_NISTP384_SHA384]
        );
        // Another P-384 key: refused, and the task learns it was another key.
        let wrong = pinned(pair(4).public().ec());
        assert!(
            wrong
                .verify_server_cert(&certificate, &[], &name, &[], now)
                .is_err()
        );
        assert!(wrong.other.load(Ordering::Relaxed));
        // A certificate of a P-256 key is no relay's.
        let p256 = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let other = rcgen::CertificateParams::new(vec!["r".to_owned()])
            .unwrap()
            .self_signed(&p256)
            .unwrap();
        assert!(
            right
                .verify_server_cert(other.der(), &[], &name, &[], now)
                .is_err()
        );
    }

    const EXPORTER: [u8; EXPORTER_LEN] = [7; EXPORTER_LEN];

    fn relay_proof(relay: &SigningPair, home: &SigningPair, exporter: &[u8; EXPORTER_LEN]) -> proto::Proof {
        proto::Proof {
            key: relay.public().clone(),
            proof: proto::prove(
                relay,
                Role::Relay,
                &home.thumbprint(),
                &relay.thumbprint(),
                exporter,
            )
            .unwrap(),
        }
    }

    fn ends(result: Result<(), (End, Option<Instant>)>) -> &'static str {
        match result {
            Ok(()) => "ok",
            Err((End::OtherKey, _)) => "other_key",
            Err((End::Lost(_), _)) => "lost",
            Err(_) => "else",
        }
    }

    /// The home takes a relay only on its proof: made on this connection, by
    /// the pair whose P-384 half the relay presented, the pair the list names.
    #[test]
    fn a_relay_is_taken_only_on_its_proof_for_this_connection() {
        let (home, relay) = (pair(1), pair(2));
        let (h, r) = (home.thumbprint(), relay.thumbprint());
        let presented = relay.public().ec().clone();
        let good = relay_proof(&relay, &home, &EXPORTER);
        assert_eq!(ends(relay_proved(&good, &presented, &h, &r, &EXPORTER)), "ok");
        // A proof replayed from another connection: another exporter value.
        let replayed = relay_proof(&relay, &home, &[8; EXPORTER_LEN]);
        assert_eq!(
            ends(relay_proved(&replayed, &presented, &h, &r, &EXPORTER)),
            "lost"
        );
        // A pair whose P-384 half is not the key of the relay's certificate.
        let other = pair(4);
        assert_eq!(
            ends(relay_proved(&good, other.public().ec(), &h, &r, &EXPORTER)),
            "lost"
        );
        // Another pair than the list names.
        let another = relay_proof(&other, &home, &EXPORTER);
        assert_eq!(
            ends(relay_proved(&another, other.public().ec(), &h, &r, &EXPORTER)),
            "other_key"
        );
        // Halves of two pairs: the presented P-384 half with another pair's
        // ML-DSA half is a pair of its own, not the one the list names.
        let mixed = homesm_remote_link_proto::key::PublicPair::new(
            relay.public().ec().clone(),
            other.public().ml().clone(),
        )
        .unwrap();
        let forged = proto::Proof {
            key: mixed.clone(),
            proof: proto::prove(&other, Role::Relay, &h, &mixed.thumbprint(), &EXPORTER).unwrap(),
        };
        assert_eq!(
            ends(relay_proved(&forged, &presented, &h, &r, &EXPORTER)),
            "other_key"
        );
        // The listed pair with a proof made for another home.
        let for_other = relay_proof(&relay, &other, &EXPORTER);
        assert_eq!(
            ends(relay_proved(&for_other, &presented, &h, &r, &EXPORTER)),
            "lost"
        );
        // A home's proof is no relay's.
        let as_home = proto::Proof {
            key: relay.public().clone(),
            proof: proto::prove(&relay, Role::Home, &h, &r, &EXPORTER).unwrap(),
        };
        assert_eq!(
            ends(relay_proved(&as_home, &presented, &h, &r, &EXPORTER)),
            "lost"
        );
    }

    // ------------------------------------------- a stand-in relay, in TLS

    /// What a stand-in relay saw of the home.
    #[derive(Default)]
    struct Seen {
        connections: std::sync::atomic::AtomicU32,
        /// The home presented its certificate.
        certificate: AtomicBool,
        /// The first line of the control stream came (the home's `hello`).
        hello: AtomicBool,
        /// A `token` came.
        token: AtomicBool,
    }

    /// The relay's side of client authentication: takes any P-384
    /// certificate and says that one came.
    #[derive(Debug)]
    struct Takes {
        seen: Arc<Seen>,
    }

    impl std::fmt::Debug for Seen {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Seen")
        }
    }

    impl rustls::server::danger::ClientCertVerifier for Takes {
        fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
            &[]
        }

        fn verify_client_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _now: UnixTime,
        ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
            self.seen.certificate.store(true, Ordering::SeqCst);
            Ok(rustls::server::danger::ClientCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("TLS 1.3".into()))
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &homesm_tls::signature_algorithms())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ECDSA_NISTP384_SHA384]
        }
    }

    /// Presents one certificate, signing with whatever key it is given: the
    /// certificate's own, or a borrowed certificate with another key.
    #[derive(Debug)]
    struct Presents(Arc<rustls::sign::CertifiedKey>);

    impl rustls::server::ResolvesServerCert for Presents {
        fn resolve(
            &self,
            _hello: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    /// What the stand-in answers to `hello`.
    #[derive(Clone)]
    enum Answer {
        /// `refused` `overloaded`, asking for a day's wait, with no proof.
        RefusedForADay,
        /// `refused` with this, with no proof before it.
        RefusedAlone(Refused),
        /// Its own pair's proof, made by the pair `n`.
        ProofBy(u8),
        /// The listed pair's proof, then `refused` with this.
        ProofThenRefused(Refused),
    }

    /// A relay on this machine that presents the certificate of `shown`'s
    /// P-384 half and signs the handshake with `signer`'s. Counts what it
    /// sees of the home, and answers `hello` with `answer`.
    async fn stand_in(shown: u8, signer: u8, answer: Answer) -> (u16, Arc<Seen>) {
        let (certificate, _) = crate::cert::hub_identity(&pair(shown)).unwrap();
        let key = PrivateKeyDer::Pkcs8(pair(signer).ec_pkcs8_der().unwrap().to_vec().into());
        let signing = rustls::crypto::aws_lc_rs::sign::any_supported_type(&key).unwrap();
        let certified = Arc::new(rustls::sign::CertifiedKey::new(vec![certificate], signing));
        let seen = Arc::new(Seen::default());
        // The relay's rules: our own link.
        let mut config = homesm_tls::Link::Own
            .server()
            .unwrap()
            .with_client_cert_verifier(Arc::new(Takes { seen: seen.clone() }))
            .with_cert_resolver(Arc::new(Presents(certified)));
        config.alpn_protocols = vec![ALPN.to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let counted = seen.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                counted.connections.fetch_add(1, Ordering::SeqCst);
                let (acceptor, seen, answer) = (acceptor.clone(), counted.clone(), answer.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let exporter = tls
                        .get_ref()
                        .1
                        .export_keying_material([0u8; EXPORTER_LEN], EXPORTER_LABEL, Some(&[]))
                        .unwrap();
                    let mut session = Session::new_server(tls, Config::default());
                    let (tx, mut rx) = mpsc::channel(4);
                    let _driver = Stop(tokio::spawn(async move {
                        while let Some(Ok(stream)) = session.next().await {
                            let _ = tx.send(stream).await;
                        }
                    }));
                    let Some(control) = rx.recv().await else {
                        return;
                    };
                    let (mut from, mut to) = tokio::io::split(control);
                    let mut lines = Lines::default();
                    let Ok(Message::Hello(hello)) = lines.next(&mut from).await else {
                        return;
                    };
                    seen.hello.store(true, Ordering::SeqCst);
                    let proof =
                        |n: u8| Message::Proof(relay_proof_on(&pair(n), &hello.key.thumbprint(), &exporter));
                    let replies = match answer {
                        Answer::RefusedForADay => vec![Message::Refused(Refused {
                            reason: RefusedReason::Overloaded,
                            retry_after_s: Some(86_400),
                            try_relays: None,
                        })],
                        Answer::RefusedAlone(refused) => vec![Message::Refused(refused)],
                        Answer::ProofBy(n) => vec![proof(n)],
                        Answer::ProofThenRefused(refused) => vec![proof(2), Message::Refused(refused)],
                    };
                    let closes = replies.len() > 1 || matches!(replies[0], Message::Refused(_));
                    for reply in &replies {
                        let _ = write(&mut to, reply).await;
                    }
                    if closes {
                        // As a relay does: a moment for the line to leave, then closed.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        return;
                    }
                    if let Ok(Message::Token(_)) = lines.next(&mut from).await {
                        seen.token.store(true, Ordering::SeqCst);
                    }
                });
            }
        });
        (port, seen)
    }

    fn relay_proof_on(
        relay: &SigningPair,
        home: &homesm_remote_link_proto::key::Thumbprint,
        exporter: &[u8; EXPORTER_LEN],
    ) -> proto::Proof {
        proto::Proof {
            key: relay.public().clone(),
            proof: proto::prove(relay, Role::Relay, home, &relay.thumbprint(), exporter).unwrap(),
        }
    }

    /// The core, as far as a tunnel needs one.
    struct Nobody;

    impl Host for Nobody {
        fn home_name(&self) -> String {
            "home".into()
        }
        fn save(&self, _part: crate::Part, _document: Option<String>) {}
        fn changed(&self, _status: &crate::Status) {}
        fn serve(&self, _visitor: crate::Visitor) {}
        fn linked(&self) {}
        fn unlinked(&self) {}
    }

    /// A token of the right shape; the stand-in does not check it.
    fn a_token() -> Token {
        serde_json::from_value(serde_json::json!({ "payload": "e30", "signatures": [
            { "protected": "e30", "signature": "c2ln" }, { "protected": "e30", "signature": "c2ln" } ] }))
        .unwrap()
    }

    /// The home's tunnel to the stand-in on `port`, listed as relay pair 2,
    /// with pauses of `first` doubling to twice it.
    fn tunnel_to(
        port: u16,
        first: Duration,
    ) -> (
        Tunnel,
        mpsc::Receiver<(String, Told)>,
        watch::Sender<Option<Token>>,
    ) {
        let listed = pair(2);
        let (told, heard) = mpsc::channel(1024);
        let (token_tx, token) = watch::channel(Some(a_token()));
        let tunnel = Tunnel {
            relay: Relay {
                id: "a.test".into(),
                host: "127.0.0.1".into(),
                port,
                key: listed.thumbprint(),
                ec: listed.public().ec().clone(),
            },
            identity: Arc::new(Identity::new(pair(1)).unwrap()),
            gate: Arc::new(Gate::new(Arc::new(visitor::Tls::default()))),
            host: Arc::new(Nobody),
            token,
            told,
            client: "homesm/test".into(),
            pauses: Pauses {
                first,
                max: first * 2,
            },
        };
        (tunnel, heard, token_tx)
    }

    /// A server with another P-384 key fails in the handshake: it receives
    /// nothing of the home's, not its certificate and no `hello`, and the
    /// home takes it as another key.
    #[tokio::test]
    async fn an_impostor_fails_in_the_handshake_and_receives_nothing() {
        let (port, seen) = stand_in(9, 9, Answer::ProofBy(9)).await;
        let (tunnel, _heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(matches!(end, End::OtherKey));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !seen.certificate.load(Ordering::SeqCst),
            "no certificate of the home"
        );
        assert!(!seen.hello.load(Ordering::SeqCst), "no hello");
        assert!(!seen.token.load(Ordering::SeqCst), "no token");
    }

    /// A server that presents the listed relay's certificate without holding
    /// its key (it signs the handshake with another) fails in the handshake:
    /// the home's signature check of the handshake is what stops it, before
    /// the home sends its certificate, its `hello` or its token.
    #[tokio::test]
    async fn a_borrowed_certificate_fails_in_the_handshake() {
        let (port, seen) = stand_in(2, 9, Answer::ProofBy(9)).await;
        let (tunnel, _heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(matches!(end, End::Unreachable(_)), "fails in the handshake");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !seen.certificate.load(Ordering::SeqCst),
            "no certificate of the home"
        );
        assert!(!seen.hello.load(Ordering::SeqCst), "no hello");
        assert!(!seen.token.load(Ordering::SeqCst), "no token");
    }

    /// The listed relay itself, answering with its proof: the home sends its
    /// token. What the two tests above refuse is the key, not the setup.
    #[tokio::test]
    async fn the_listed_relay_with_its_proof_is_sent_the_token() {
        let (port, seen) = stand_in(2, 2, Answer::ProofBy(2)).await;
        let (tunnel, _heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let _ = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(seen.certificate.load(Ordering::SeqCst));
        assert!(seen.hello.load(Ordering::SeqCst));
        assert!(
            seen.token.load(Ordering::SeqCst),
            "the token went to the proven relay"
        );
        // The listed relay's certificate with another pair's proof: no token.
        let (port, seen) = stand_in(2, 2, Answer::ProofBy(8)).await;
        let (tunnel, _heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(matches!(end, End::OtherKey));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(seen.hello.load(Ordering::SeqCst));
        assert!(!seen.token.load(Ordering::SeqCst));
    }

    /// A `refused` that comes before the relay's proof is not acted on: the
    /// day's wait it names is not kept, and the home connects again after
    /// the ordinary pause.
    #[tokio::test]
    async fn a_refused_before_the_proof_is_a_lost_connection() {
        let (port, seen) = stand_in(2, 2, Answer::RefusedForADay).await;
        let first = Duration::from_millis(100);
        let (tunnel, mut heard, _token) = tunnel_to(port, first);
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(matches!(end, End::Lost(_)));
        // The task: three connections in well under a second, each after
        // the ordinary pause (100 ms, then 200 ms at most).
        let task = Stop(tokio::spawn(run(tunnel)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.connections.load(Ordering::SeqCst) < 4 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(task);
        assert!(seen.connections.load(Ordering::SeqCst) >= 4, "it connected again");
        assert!(!seen.token.load(Ordering::SeqCst));
        // The link was told of a lost tunnel, never of a refusal.
        let mut states = Vec::new();
        while let Ok((_, told)) = heard.try_recv() {
            if let Told::State { state, reason } = told {
                states.push((state, reason));
            }
        }
        assert!(
            states.iter().all(|(state, _)| *state != TunnelState::Refused),
            "{states:?}"
        );
        assert!(
            states
                .iter()
                .any(|(state, reason)| *state == TunnelState::Waiting && reason.as_deref() == Some("lost"))
        );
    }

    #[tokio::test]
    async fn control_lines_are_read_as_they_arrive() {
        let (mut relay, mut home) = tokio::io::duplex(64);
        let mut lines = Lines::default();
        let welcome = br#"{"type":"welcome","version":1,"relay":"a.eu1.relay.brand.example","session":"s1","keepalive_s":30,"max_streams":256}"#;
        tokio::spawn(async move {
            relay.write_all(welcome).await.unwrap();
            relay
                .write_all(b"\n{\"type\":\"notice\",\"kind\":\"client_outdated\"}\n{\"type\":\"goaway\",")
                .await
                .unwrap();
            relay
                .write_all(b"\"reason\":\"maintenance\",\"within_s\":30}\n")
                .await
                .unwrap();
        });
        assert!(matches!(lines.next(&mut home).await, Ok(Message::Welcome(w)) if w.keepalive_s == 30));
        assert!(matches!(lines.next(&mut home).await, Ok(Message::Notice(_))));
        match lines.next(&mut home).await {
            Ok(Message::Goaway(goaway)) => assert_eq!(within(&goaway), Duration::from_secs(30)),
            other => panic!("{other:?}"),
        }
        assert!(lines.next(&mut home).await.is_err(), "the stream closed");
    }

    #[tokio::test]
    async fn a_line_longer_than_a_control_message_ends_the_tunnel() {
        let (mut relay, mut home) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let _ = relay.write_all(&vec![b'x'; MAX_LINE + 10]).await;
        });
        let mut lines = Lines::default();
        assert!(lines.next(&mut home).await.is_err());
        assert!(lines.held.len() <= MAX_LINE);
    }

    fn refused(reason: RefusedReason, retry_after_s: Option<u32>) -> Refused {
        Refused {
            reason,
            retry_after_s,
            try_relays: None,
        }
    }

    /// The states the link was told of, as they came.
    fn states(heard: &mut mpsc::Receiver<(String, Told)>) -> Vec<(TunnelState, Option<String>)> {
        let mut states = Vec::new();
        while let Ok((_, told)) = heard.try_recv() {
            if let Told::State { state, reason } = told {
                states.push((state, reason));
            }
        }
        states
    }

    /// A relay that proves itself and then refuses for the version: the
    /// home believes it, and its tunnel is `refused` with `version`, which
    /// the link shows as `outdated`. The same `refused` with no proof
    /// before it is a lost connection.
    #[tokio::test]
    async fn a_version_refused_after_the_proof_is_believed_and_without_it_is_not() {
        let version = refused(RefusedReason::Version, None);
        let (port, _seen) = stand_in(2, 2, Answer::ProofThenRefused(version.clone())).await;
        let (tunnel, mut heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(
            matches!(&end, End::Refused(r) if r.reason == RefusedReason::Version),
            "believed"
        );
        let task = Stop(tokio::spawn(run(tunnel)));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            seen.extend(states(&mut heard));
            if seen.iter().any(|(state, _)| *state == TunnelState::Refused) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(task);
        assert!(
            seen.iter()
                .any(|(state, reason)| *state == TunnelState::Refused && reason.as_deref() == Some("version")),
            "{seen:?}"
        );
        let relays = [crate::state::RelayStatus {
            id: "a.test".into(),
            host: "127.0.0.1".into(),
            state: TunnelState::Refused,
            since: None,
            reason: Some("version".into()),
        }];
        let kept = crate::state::Kept {
            linked: true,
            ..crate::state::Kept::default()
        };
        let (phase, reason) = crate::state::phase(&crate::state::Seen {
            kept: &kept,
            linking: false,
            code_ended: false,
            relays: &relays,
            certificate: true,
            claims: None,
            token_valid: true,
            service_reached: Some(true),
            renewal_failed: false,
            token_refused: false,
            no_service_root: false,
        });
        assert_eq!(
            (phase, reason),
            (
                crate::state::Phase::NotConnected,
                Some(crate::state::Reason::Outdated)
            )
        );

        // The same refusal with no proof before it: not acted on.
        let (port, _seen) = stand_in(2, 2, Answer::RefusedAlone(version)).await;
        let (tunnel, _heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let (end, _) = tunnel.once(&mut Duration::from_secs(30), &mut None).await;
        assert!(matches!(end, End::Lost(_)), "not believed");
    }

    /// `overloaded` with a wait, after the relay's proof: the home keeps
    /// the wait the relay named (1 s here), not its own shorter pause.
    #[tokio::test]
    async fn an_overloaded_after_the_proof_is_obeyed() {
        let busy = refused(RefusedReason::Overloaded, Some(1));
        let (port, seen) = stand_in(2, 2, Answer::ProofThenRefused(busy)).await;
        let (tunnel, mut heard, _token) = tunnel_to(port, Duration::from_millis(50));
        let started = Instant::now();
        let task = Stop(tokio::spawn(run(tunnel)));
        // Within the named second, one connection only, where the ordinary
        // pause (50 ms, then 100 ms) would have made several.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(seen.connections.load(Ordering::SeqCst), 1, "it waits as told");
        // After it, the home connects again.
        let deadline = started + Duration::from_secs(5);
        while seen.connections.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(task);
        assert!(
            seen.connections.load(Ordering::SeqCst) >= 2,
            "and connects after the wait"
        );
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert!(
            states(&mut heard)
                .iter()
                .any(|(state, reason)| *state == TunnelState::Refused
                    && reason.as_deref() == Some("overloaded"))
        );
    }
}
