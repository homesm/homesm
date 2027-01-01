//! A session kept from a classical connection and the administrator's switch:
//! the visitors' two configurations share one store of sessions, as
//! `homesm-remote-link`'s `visitor.rs` makes them share one, so a browser
//! that was let in on P-384 holds a ticket the strict configuration can find.
//! With the switch on it must still agree the hybrid key exchange or fail.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use homesm_tls::{Link, negotiated_post_quantum};
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::server::{ServerSessionMemoryCache, StoresServerSessions};
use rustls::{
    ClientConfig, ClientConnection, HandshakeKind, NamedGroup, RootCertStore, ServerConfig, ServerConnection,
};

const NAME: &str = "home.example";

/// The visitors' two configurations, open and strict, over one certificate
/// and one store of sessions; and roots that trust the certificate.
fn visitors() -> (Arc<ServerConfig>, Arc<ServerConfig>, RootCertStore) {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let der: CertificateDer<'static> = cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let mut roots = RootCertStore::empty();
    roots.add(der.clone()).unwrap();
    let sessions: Arc<dyn StoresServerSessions> = ServerSessionMemoryCache::new(256);
    let config = |strict: bool| {
        let mut config = Link::Visitors { strict }
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key.clone_key())
            .unwrap();
        config.session_storage = sessions.clone();
        Arc::new(config)
    };
    (config(false), config(true), roots)
}

/// A client with these key exchanges, TLS 1.3, and rustls's own store of
/// sessions, which keeps the tickets a server sends.
fn client_with(groups: &[&'static dyn SupportedKxGroup], roots: RootCertStore) -> Arc<ClientConfig> {
    let provider = CryptoProvider {
        kx_groups: groups.to_vec(),
        ..aws_lc_rs::default_provider()
    };
    Arc::new(
        ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// Moves what one end has written to the other.
fn pass(
    from: &mut dyn FnMut(&mut Vec<u8>),
    to: &mut dyn FnMut(&[u8]) -> Result<(), rustls::Error>,
) -> Result<(), rustls::Error> {
    let mut wire = Vec::new();
    from(&mut wire);
    if wire.is_empty() { Ok(()) } else { to(&wire) }
}

/// The handshake, both ends in memory, and then the server's tickets taken
/// in by the client, as a browser takes them after the handshake.
fn connect(
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
) -> Result<(ClientConnection, ServerConnection), rustls::Error> {
    let mut c = ClientConnection::new(client, ServerName::try_from(NAME).unwrap())?;
    let mut s = ServerConnection::new(server)?;
    for _ in 0..20 {
        pass(
            &mut |w| {
                while c.wants_write() {
                    c.write_tls(w).unwrap();
                }
            },
            &mut |mut r| {
                while !r.is_empty() {
                    s.read_tls(&mut r).unwrap();
                    s.process_new_packets()?;
                }
                Ok(())
            },
        )?;
        pass(
            &mut |w| {
                while s.wants_write() {
                    s.write_tls(w).unwrap();
                }
            },
            &mut |mut r| {
                while !r.is_empty() {
                    c.read_tls(&mut r).unwrap();
                    c.process_new_packets()?;
                }
                Ok(())
            },
        )?;
        if !c.is_handshaking() && !s.is_handshaking() && !s.wants_write() && !c.wants_write() {
            return Ok((c, s));
        }
    }
    panic!("the handshake did not end");
}

/// The control: on the open configuration, a browser of P-384 alone that
/// comes back resumes its session. So the client below does hold a ticket
/// the shared store knows.
#[test]
fn a_p384_browser_resumes_on_the_open_configuration() {
    let (open, _, roots) = visitors();
    let client = client_with(&[kx_group::SECP384R1], roots);
    let (_, s) = connect(client.clone(), open.clone()).unwrap();
    assert_eq!(s.handshake_kind(), Some(HandshakeKind::Full));
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::secp384r1
    );
    let (_, s) = connect(client, open).unwrap();
    assert_eq!(s.handshake_kind(), Some(HandshakeKind::Resumed));
    assert!(!negotiated_post_quantum(&s));
}

/// With the switch on, the same browser, holding a ticket from a connection
/// made on P-384 before, is refused in the handshake: a resumed session in
/// TLS 1.3 still makes a new key exchange (psk_dhe_ke), and the strict
/// configuration has none but the hybrid.
#[test]
fn a_ticket_from_a_p384_connection_does_not_pass_the_switch() {
    let (open, strict, roots) = visitors();
    let client = client_with(&[kx_group::SECP384R1], roots);
    let (_, s) = connect(client.clone(), open).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::secp384r1
    );
    let outcome = connect(client, strict);
    match outcome {
        Err(e) => eprintln!("refused: {e}"),
        Ok((_, s)) => panic!(
            "the strict configuration took the browser: {:?} on {:?}",
            s.handshake_kind(),
            s.negotiated_key_exchange_group().map(|g| g.name())
        ),
    }
}

/// A browser that holds a ticket from a P-384 connection and also offers
/// the hybrid resumes through the switch, on the hybrid key exchange.
#[test]
fn a_ticket_from_a_p384_connection_resumes_on_the_hybrid_alone() {
    let (open, strict, roots) = visitors();
    let client = client_with(&[kx_group::SECP384R1, kx_group::X25519MLKEM768], roots);
    let (_, s) = connect(client.clone(), open).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::secp384r1
    );
    let (c, s) = connect(client, strict).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::X25519MLKEM768
    );
    assert!(negotiated_post_quantum(&c) && negotiated_post_quantum(&s));
    // The session is resumed, and its keys take in the new hybrid exchange.
    assert_eq!(s.handshake_kind(), Some(HandshakeKind::Resumed));
}
