//! Every link's rules, shown by a rustls server and client in one process:
//! the version, the key exchange and the cipher suite they agree, and the
//! connections each refuses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use homesm_tls::{Link, is_post_quantum, negotiated_post_quantum};
use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{
    CipherSuite, ClientConfig, ClientConnection, HandshakeKind, NamedGroup, ProtocolVersion, RootCertStore,
    ServerConfig, ServerConnection, SupportedProtocolVersion,
};

const NAME: &str = "home.example";

/// A certificate for [`NAME`], its key, and roots that trust it.
fn certificate() -> (CertificateDer<'static>, PrivateKeyDer<'static>, RootCertStore) {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let der = cert.der().clone();
    let mut roots = RootCertStore::empty();
    roots.add(der.clone()).unwrap();
    (
        der,
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        roots,
    )
}

fn server(link: Link) -> (Arc<ServerConfig>, RootCertStore) {
    let (cert, key, roots) = certificate();
    let config = link
        .server()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    (Arc::new(config), roots)
}

/// A client of `link`'s rules.
fn client_of(link: Link, roots: RootCertStore) -> Arc<ClientConfig> {
    Arc::new(link.client_with_roots(roots).unwrap().with_no_client_auth())
}

/// A client with these key exchanges and versions, and the provider's
/// cipher suites: what another program might offer.
fn client_with(
    groups: &[&'static dyn SupportedKxGroup],
    versions: &[&'static SupportedProtocolVersion],
    roots: RootCertStore,
) -> ClientConfig {
    let provider = CryptoProvider {
        kx_groups: groups.to_vec(),
        ..aws_lc_rs::default_provider()
    };
    ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// The handshake, both ends in memory.
fn handshake(
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
) -> Result<(ClientConnection, ServerConnection), rustls::Error> {
    let mut c = ClientConnection::new(client, ServerName::try_from(NAME).unwrap())?;
    let mut s = ServerConnection::new(server)?;
    for _ in 0..20 {
        if !c.is_handshaking() && !s.is_handshaking() {
            return Ok((c, s));
        }
        let mut wire = Vec::new();
        while c.wants_write() {
            c.write_tls(&mut wire).unwrap();
        }
        let mut read = &wire[..];
        while !read.is_empty() {
            s.read_tls(&mut read).unwrap();
            s.process_new_packets()?;
        }
        let mut wire = Vec::new();
        while s.wants_write() {
            s.write_tls(&mut wire).unwrap();
        }
        let mut read = &wire[..];
        while !read.is_empty() {
            c.read_tls(&mut read).unwrap();
            c.process_new_packets()?;
        }
    }
    panic!("the handshake did not end");
}

/// What a connection agreed: its version, its key exchange, its suite.
fn agreed(s: &ServerConnection) -> (ProtocolVersion, NamedGroup, CipherSuite) {
    (
        s.protocol_version().unwrap(),
        s.negotiated_key_exchange_group().unwrap().name(),
        s.negotiated_cipher_suite().unwrap().suite(),
    )
}

#[test]
fn own_link_agrees_tls13_the_hybrid_and_a_256_bit_cipher() {
    let (config, roots) = server(Link::Own);
    let (c, s) = handshake(client_of(Link::Own, roots), config).unwrap();
    assert_eq!(
        agreed(&s),
        (
            ProtocolVersion::TLSv1_3,
            NamedGroup::X25519MLKEM768,
            CipherSuite::TLS13_AES_256_GCM_SHA384
        )
    );
    assert!(negotiated_post_quantum(&s) && negotiated_post_quantum(&c));
}

#[test]
fn own_link_takes_chacha20_from_a_client_that_prefers_it() {
    let (config, roots) = server(Link::Own);
    let mut provider = (*Link::Own.provider()).clone();
    provider.cipher_suites.reverse();
    let client = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(Link::Own.versions())
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let (_, s) = handshake(Arc::new(client), config).unwrap();
    assert_eq!(
        s.negotiated_cipher_suite().unwrap().suite(),
        CipherSuite::TLS13_CHACHA20_POLY1305_SHA256
    );
}

#[test]
fn own_link_refuses_tls12() {
    let (config, roots) = server(Link::Own);
    let client = client_with(aws_lc_rs::DEFAULT_KX_GROUPS, &[&rustls::version::TLS12], roots);
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn own_link_refuses_a_client_without_the_hybrid() {
    let (config, roots) = server(Link::Own);
    let client = client_with(
        &[kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1],
        &[&rustls::version::TLS13],
        roots,
    );
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn visitors_agree_the_hybrid_with_a_browser_that_offers_it() {
    let (config, roots) = server(Link::Visitors { strict: false });
    let (_, s) = handshake(client_of(Link::Outside, roots), config).unwrap();
    assert_eq!(
        agreed(&s),
        (
            ProtocolVersion::TLSv1_3,
            NamedGroup::X25519MLKEM768,
            CipherSuite::TLS13_AES_256_GCM_SHA384
        )
    );
    assert!(negotiated_post_quantum(&s));
}

#[test]
fn visitors_agree_p384_with_a_browser_without_the_hybrid() {
    let (config, roots) = server(Link::Visitors { strict: false });
    let client = client_with(
        &[kx_group::X25519, kx_group::SECP384R1],
        &[&rustls::version::TLS13, &rustls::version::TLS12],
        roots,
    );
    let (_, s) = handshake(Arc::new(client), config).unwrap();
    assert_eq!(
        agreed(&s),
        (
            ProtocolVersion::TLSv1_3,
            NamedGroup::secp384r1,
            CipherSuite::TLS13_AES_256_GCM_SHA384
        )
    );
    assert!(!negotiated_post_quantum(&s));
}

#[test]
fn visitors_refuse_a_256_bit_curve_alone() {
    let (config, roots) = server(Link::Visitors { strict: false });
    let client = client_with(&[kx_group::X25519], &[&rustls::version::TLS13], roots);
    assert!(handshake(Arc::new(client), config.clone()).is_err());
    let (_, _, roots) = certificate();
    let client = client_with(&[kx_group::SECP256R1], &[&rustls::version::TLS13], roots);
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn visitors_refuse_tls12_and_128_bit_ciphers() {
    let (config, roots) = server(Link::Visitors { strict: false });
    let client = client_with(
        aws_lc_rs::DEFAULT_KX_GROUPS,
        &[&rustls::version::TLS12],
        roots.clone(),
    );
    assert!(handshake(Arc::new(client), config.clone()).is_err());
    // A client that offers AES-128-GCM alone.
    let provider = CryptoProvider {
        cipher_suites: vec![aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256],
        ..aws_lc_rs::default_provider()
    };
    let client = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn own_link_refuses_a_128_bit_cipher() {
    let (config, roots) = server(Link::Own);
    let provider = CryptoProvider {
        cipher_suites: vec![aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256],
        ..(*Link::Own.provider()).clone()
    };
    let client = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn strict_visitors_refuse_x25519_alone() {
    let (config, roots) = server(Link::Visitors { strict: true });
    let client = client_with(&[kx_group::X25519], &[&rustls::version::TLS13], roots);
    assert!(handshake(Arc::new(client), config).is_err());
}

#[test]
fn strict_visitors_refuse_p384() {
    let (config, roots) = server(Link::Visitors { strict: true });
    let client = client_with(&[kx_group::SECP384R1], &[&rustls::version::TLS13], roots.clone());
    assert!(handshake(Arc::new(client), config.clone()).is_err());
    let (_, s) = handshake(client_of(Link::Outside, roots), config).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::X25519MLKEM768
    );
}

#[test]
fn outside_offers_the_hybrid_first_and_takes_tls12() {
    let groups: Vec<NamedGroup> = Link::Outside
        .provider()
        .kx_groups
        .iter()
        .map(|g| g.name())
        .collect();
    // The provider's own order puts the hybrid last (the workspace leaves
    // rustls's `prefer-post-quantum` off): homesm-tls moves it first.
    assert_eq!(
        aws_lc_rs::default_provider().kx_groups.last().map(|g| g.name()),
        Some(NamedGroup::X25519MLKEM768)
    );
    assert_eq!(
        groups,
        [
            NamedGroup::X25519MLKEM768,
            NamedGroup::X25519,
            NamedGroup::secp256r1,
            NamedGroup::secp384r1
        ]
    );

    let (config, roots) = server(Link::Outside);
    let (_, s) = handshake(client_of(Link::Outside, roots.clone()), config.clone()).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::X25519MLKEM768
    );
    assert_eq!(s.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    // An old client: TLS 1.2 and X25519.
    let client = client_with(&[kx_group::X25519], &[&rustls::version::TLS12], roots);
    let (_, s) = handshake(Arc::new(client), config).unwrap();
    assert_eq!(
        (
            s.protocol_version().unwrap(),
            s.negotiated_key_exchange_group().unwrap().name()
        ),
        (ProtocolVersion::TLSv1_2, NamedGroup::X25519)
    );
}

#[test]
fn device_client_offers_no_hybrid() {
    let groups: Vec<NamedGroup> = Link::DeviceClient
        .provider()
        .kx_groups
        .iter()
        .map(|g| g.name())
        .collect();
    assert_eq!(
        groups,
        [NamedGroup::X25519, NamedGroup::secp256r1, NamedGroup::secp384r1]
    );
    // A device that knows the hybrid is still reached without it.
    let (config, roots) = server(Link::Outside);
    let (c, s) = handshake(client_of(Link::DeviceClient, roots), config).unwrap();
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::X25519
    );
    assert!(!negotiated_post_quantum(&c));
    // A device of TLS 1.2.
    let (cert, key, roots) = certificate();
    let old = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let (_, s) = handshake(client_of(Link::DeviceClient, roots), Arc::new(old)).unwrap();
    assert_eq!(s.protocol_version(), Some(ProtocolVersion::TLSv1_2));
}

#[test]
fn only_the_hybrid_is_post_quantum() {
    assert!(is_post_quantum(NamedGroup::X25519MLKEM768));
    for g in [
        NamedGroup::X25519,
        NamedGroup::secp256r1,
        NamedGroup::secp384r1,
        NamedGroup::secp521r1,
    ] {
        assert!(!is_post_quantum(g), "{g:?}");
    }
}

/// A session store that remembers nothing but says that the server last
/// asked for P-384: a client so made lists its groups as usual and sends
/// its first key share for P-384 alone.
#[derive(Debug)]
struct HintP384;

impl ClientSessionStore for HintP384 {
    fn set_kx_hint(&self, _: ServerName<'static>, _: NamedGroup) {}
    fn kx_hint(&self, _: &ServerName<'_>) -> Option<NamedGroup> {
        Some(NamedGroup::secp384r1)
    }
    fn set_tls12_session(&self, _: ServerName<'static>, _: Tls12ClientSessionValue) {}
    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }
    fn remove_tls12_session(&self, _: &ServerName<'static>) {}
    fn insert_tls13_ticket(&self, _: ServerName<'static>, _: Tls13ClientSessionValue) {}
    fn take_tls13_ticket(&self, _: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        None
    }
}

/// A browser that lists X25519MLKEM768 and P-384 as supported, the hybrid
/// first, but sends a key share for P-384 alone: rustls's server follows
/// the client's order of supported groups, so it asks again for the hybrid
/// (a HelloRetryRequest) and the connection is post-quantum.
#[test]
fn a_browser_that_lists_the_hybrid_but_shares_p384_is_asked_again() {
    let (config, roots) = server(Link::Visitors { strict: false });
    let mut client = client_with(
        &[kx_group::X25519MLKEM768, kx_group::SECP384R1],
        &[&rustls::version::TLS13],
        roots,
    );
    client.resumption = rustls::client::Resumption::store(Arc::new(HintP384));
    let (c, s) = handshake(Arc::new(client), config).unwrap();
    assert_eq!(s.handshake_kind(), Some(HandshakeKind::FullWithHelloRetryRequest));
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::X25519MLKEM768
    );
    assert!(negotiated_post_quantum(&c));

    // The same browser with P-384 listed first is taken on P-384: the
    // server takes the client's order.
    let (config, roots) = server(Link::Visitors { strict: false });
    let mut client = client_with(
        &[kx_group::SECP384R1, kx_group::X25519MLKEM768],
        &[&rustls::version::TLS13],
        roots,
    );
    client.resumption = rustls::client::Resumption::store(Arc::new(HintP384));
    let (_, s) = handshake(Arc::new(client), config).unwrap();
    assert_eq!(s.handshake_kind(), Some(HandshakeKind::Full));
    assert_eq!(
        s.negotiated_key_exchange_group().unwrap().name(),
        NamedGroup::secp384r1
    );
}
