//! Remote Link in the core.
//!
//! Small tests of what the API answers and of the crawler refusal, one test
//! of an AI assistant that connects from anywhere through the relay
//! ([`an_assistant_connects_from_anywhere_through_the_relay`]), one of the
//! looks at the Remote Link page that come less than a minute after the last call
//! ([`a_look_inside_the_minute_is_answered_when_the_minute_is_over`]), one of
//! the looks that come while a wait the account service named stands
//! ([`a_look_brings_no_call_before_a_wait_the_account_service_named`]), and one
//! test of the whole link in one process ([`the_link_from_linking_to_leaving`]):
//! a core with its Remote Link connection, and stand-ins made here from the protocol
//! crate for everything outside the home: the account service, two relays,
//! a certificate authority that checks the home's name with TLS-ALPN-01
//! through a relay, and visitors. Nothing of the server repository is used,
//! and no key is kept in a file: every key is made when the test starts.
//! The stand-ins also misbehave when the test tells them to: an account
//! service that sends a token of another issuer or answers that it is busy
//! and names a wait, a relay that refuses the home, proves another key, or
//! names another keep-alive interval each time. The test counts the calls
//! the home then makes.
//!
//! What the test cannot show stays for the end-to-end environment: a real
//! certificate authority (Pebble there) with its own checks of a request
//! and of the account's signatures, the homes' domain in DNS, and the
//! relay program itself.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json as AxJson, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use homesm_base::tz::TimeZone;
use homesm_remote_link::state::{Phase, Status};
use homesm_remote_link_proto::answers;
use homesm_remote_link_proto::api::{self as proto_api, Code, ErrorCode, LinkCode, LinkCodeRequest};
use homesm_remote_link_proto::httpsig;
use homesm_remote_link_proto::jws::Unsigned;
use homesm_remote_link_proto::key::{EcPublicKey, PublicPair, SigningPair};
use homesm_remote_link_proto::keylist::{self, RootKey, SignedList};
use homesm_remote_link_proto::licence::{self, Claims, Feature, InstallationId, Licence, Token};
use homesm_remote_link_proto::name::{GroupId, HomeName};
use homesm_remote_link_proto::service::{self, Alg, KeyUse, ListedKey};
use homesm_remote_link_proto::tunnel::{self as tunnel_proto, Message};
use http_body_util::{BodyExt, Full};
use rusqlite::params;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_yamux::{Config as YamuxConfig, Control, Session, StreamHandle};

use super::{Options, Relayed, licence_of, never_refused, state_json};
use crate::api::tests::{
    PASSWORD, events as event_connection, next_json, person, session, token as tool_token,
};
use crate::api::{COOKIE, attempts_address, peer_of};
use crate::core::{Config, Core, lock};
use crate::events::Topic;
use crate::model::{Place, Right, Rights};

// ------------------------------------------------------------ small tests

/// Whether the list the build was made with (`contracts/crawlers.txt`)
/// names this user agent.
fn is_crawler(user_agent: &str) -> bool {
    let mut headers = HeaderMap::new();
    headers.insert(header::USER_AGENT, user_agent.parse().unwrap());
    crate::mcp::oauth::crawler(&headers)
}

#[test]
fn a_crawler_is_known_by_a_token_in_its_user_agent() {
    for crawler in [
        "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
        "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; GPTBot/1.2; +https://openai.com/gptbot)",
        "mozilla/5.0 (compatible; BINGBOT/2.0; +http://www.bing.com/bingbot.htm)",
        // Google's fetchers that act for a user and generally ignore robots.txt.
        "Mozilla/5.0 (compatible; Google-Read-Aloud; +https://support.google.com/webmasters/answer/1061943)",
        "FeedFetcher-Google; (+http://www.google.com/feedfetcher.html)",
        "Google-GeminiNotebook",
        "Google-Agent",
        "GoogleMessages",
        "Google-Pinpoint",
        "Mozilla/5.0 (compatible; Google-Site-Verification/1.0)",
    ] {
        assert!(is_crawler(crawler), "{crawler}");
    }
    // A person's browser, Google's own among them.
    for person in [
        "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36 Edg/142.0.0.0",
        "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Mobile Safari/537.36",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) GSA/390.0.0 Mobile/15E148 Safari/604.1",
        "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Mobile Safari/537.36 GoogleApp/16.0",
        "homesm/0.1.0",
        "",
    ] {
        assert!(!is_crawler(person), "{person}");
    }
    // Claude's own servers carry a name of the list: why the addresses they
    // call are never refused for it.
    assert!(is_crawler("Claude-User/1.0"));
}

#[test]
fn robots_txt_and_the_assistants_endpoints_are_never_refused() {
    for path in [
        "/robots.txt",
        "/mcp/v1",
        "/oauth/token",
        "/oauth/register",
        "/oauth/revoke",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp/v1",
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server/mcp/v1",
    ] {
        assert!(never_refused(path), "{path}");
    }
    // The page a person's browser opens to connect an assistant is a page
    // like any other.
    for path in [
        "/",
        "/api/v1/system",
        "/api/v1/assistants/authorize",
        "/robots.txt.bak",
        "/mcp/v10",
        "/oauth/authorize",
        "/oauthx",
        "/assets/app.js",
    ] {
        assert!(!never_refused(path), "{path}");
    }
    // Of `/.well-known` only the two metadata addresses are spared, each as
    // it is or with a slash and more behind it: what merely begins like one
    // is a page like any other, and so is one with a slash and nothing
    // behind it, which no route answers.
    for path in [
        "/.well-known",
        "/.well-known/",
        "/.well-known/oauth-protected-resource/",
        "/.well-known/oauth-authorization-server/",
        "/.well-known/oauth-x",
        "/.well-known/oauth-",
        "/.well-known/oauth-protected-resourcex",
        "/.well-known/oauth-protected-resource.json",
        "/.well-known/oauth-authorization-server-x",
        "/.well-known/oauth-authorization-serverx/mcp/v1",
        "/.well-known/openid-configuration",
        "/.well-known/security.txt",
    ] {
        assert!(!never_refused(path), "{path}");
    }
}

#[test]
fn the_gateways_address_is_https_and_a_host() {
    let with = |given: &str| Options::default().with_gateway(Some(given)).map(|o| o.gateway);
    assert_eq!(Options::default().gateway, "https://mcp.home-sm.com");
    // None given, or an empty one: the default stays.
    assert_eq!(
        Options::default().with_gateway(None).unwrap().gateway,
        super::DEFAULT_GATEWAY
    );
    assert_eq!(with("  ").unwrap(), super::DEFAULT_GATEWAY);
    // As it is compared with what a client names: lower case, no default port.
    for (given, kept) in [
        ("https://mcp.brand.test", "https://mcp.brand.test"),
        ("HTTPS://MCP.brand.test:443", "https://mcp.brand.test"),
        ("https://mcp.brand.test:19443", "https://mcp.brand.test:19443"),
        (" https://gateway.example ", "https://gateway.example"),
    ] {
        assert_eq!(with(given).unwrap(), kept, "{given}");
    }
    for bad in [
        "http://mcp.brand.test",
        "mcp.brand.test",
        "https://",
        "https://mcp.brand.test/",
        "https://mcp.brand.test/mcp/v1",
        "https://mcp.brand.test:0",
        "https://mcp.brand.test:port",
        "https://user@mcp.brand.test",
        "https://-mcp.brand.test",
        "https://mcp brand.test",
    ] {
        let e = with(bad).unwrap_err();
        assert!(e.starts_with("--gateway takes"), "{bad}: {e}");
    }
}

#[test]
fn a_request_through_the_relay_has_no_address_of_the_home_network() {
    let private: SocketAddr = "192.168.1.20:40000".parse().unwrap();
    // A connection on the home's own listener.
    let mut direct = axum::http::Extensions::new();
    direct.insert(ConnectInfo(private));
    assert_eq!(peer_of(&direct), Some(private.ip()));
    assert_eq!(attempts_address(&direct).to_string(), "192.168.1.20");
    // The same address named by a relay: away, and counted apart.
    let mut relayed = axum::http::Extensions::new();
    relayed.insert(Relayed {
        remote: private,
        post_quantum: true,
    });
    assert_eq!(peer_of(&relayed), None);
    assert_eq!(attempts_address(&relayed).to_string(), "relay:192.168.1.20");
    // The mark wins over an address, should a request ever carry both.
    relayed.insert(ConnectInfo(private));
    assert_eq!(peer_of(&relayed), None);
    assert_eq!(
        attempts_address(&axum::http::Extensions::new()).to_string(),
        "none"
    );
}

#[test]
fn the_state_and_the_licence_as_the_api_answers_them() {
    let off = Status {
        on: true,
        ..Status::default()
    };
    assert_eq!(
        state_json(&off),
        json!({ "state": "off", "linked": false, "on": true })
    );
    assert_eq!(licence_of(Some(&off)), json!({ "features": [], "state": "none" }));
    assert_eq!(licence_of(None), json!({ "features": [], "state": "none" }));

    let connected = Status {
        state: Phase::Connected,
        linked: true,
        on: true,
        name: Some("k7f2q9".into()),
        address: Some("https://k7f2q9.mybrand.example".into()),
        account: Some("https://account.brand.example".into()),
        hub_key: Some("poqkLGiymh_W0uP6PZFw-dvez3QJT5SolqXBCW38r0U".into()),
        relays: vec![homesm_remote_link::state::RelayStatus {
            id: "a.eu1".into(),
            host: "a.eu1.relay.brand.example".into(),
            state: homesm_remote_link::state::TunnelState::Connected,
            since: Some(1_794_564_190),
            reason: None,
        }],
        certificate: Some(homesm_remote_link::state::CertificateStatus {
            expires: Some(1_802_340_240),
            renews: Some(1_799_748_240),
            error: None,
        }),
        token_expires: Some(1_794_909_780),
        licence: Some(homesm_remote_link::state::LicenceStatus {
            state: "active".into(),
            features: vec!["remote_access".into()],
            paid_until: Some(1_797_156_180),
            grace_until: None,
        }),
        data: Some(homesm_remote_link::state::DataStatus {
            month: "2026-11".into(),
            used_bytes: 1_204_822,
            limit_bytes: Some(50_000_000_000),
        }),
        ..Status::default()
    };
    assert_eq!(
        state_json(&connected),
        json!({
            "state": "connected", "linked": true, "on": true,
            "name": "k7f2q9",
            "address": "https://k7f2q9.mybrand.example",
            "account": "https://account.brand.example",
            "hub_key": "poqkLGiymh_W0uP6PZFw-dvez3QJT5SolqXBCW38r0U",
            "relays": [{ "id": "a.eu1", "host": "a.eu1.relay.brand.example", "state": "connected", "since": "2026-11-13T10:03:10.000Z" }],
            "certificate": { "expires": "2027-02-11T10:04:00.000Z", "renews": "2027-01-12T10:04:00.000Z" },
            "token_expires": "2026-11-17T10:03:00.000Z",
            "licence": { "state": "active", "features": ["remote_access"], "paid_until": "2026-12-13T10:03:00.000Z" },
            "data": { "month": "2026-11", "used_bytes": 1_204_822, "limit_bytes": 50_000_000_000u64 },
        })
    );
    assert_eq!(
        licence_of(Some(&connected)),
        json!({
            "features": ["remote_access"], "state": "active",
            "paid_until": "2026-12-13T10:03:00.000Z",
            "address": "https://k7f2q9.mybrand.example",
        })
    );
    // A token's state this program does not know still gives what it lists.
    let mut later = connected.clone();
    if let Some(l) = &mut later.licence {
        l.state = "paused".into();
    }
    assert_eq!(state_json(&later)["licence"]["state"], "active");
}

#[test]
fn a_backup_holds_what_the_home_is_to_its_account_and_none_of_its_keys() {
    let dir = std::env::temp_dir().join(format!("homesm-remote-link-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("secrets.db");
    let secret = "a-hub-key-that-must-not-leave-the-machine";
    {
        let conn = rusqlite::Connection::open(&copy).unwrap();
        conn.execute_batch("CREATE TABLE remote_link (part TEXT PRIMARY KEY, document TEXT NOT NULL);")
            .unwrap();
        conn.execute(
            "INSERT INTO remote_link (part, document) VALUES ('state', ?1), ('secret', ?2)",
            params![
                r#"{"format":1,"linked":true}"#,
                format!(r#"{{"hub_key":"{secret}"}}"#)
            ],
        )
        .unwrap();
    }
    let holds = |text: &str| {
        let bytes = std::fs::read(&copy).unwrap();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    };
    assert!(holds(secret));
    super::strip_backup(&copy).unwrap();
    assert!(!holds(secret), "the key is not left in the file");
    assert!(holds("linked"));
    let conn = rusqlite::Connection::open(&copy).unwrap();
    let parts: Vec<String> = conn
        .prepare("SELECT part FROM remote_link")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(parts, ["state"]);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ the stand-ins

thread_local! {
    /// The first of the three ports the stand-ins of this thread's test
    /// listen on: the account service with the certificate authority, then
    /// the two relays. A test runs on one thread with everything it starts,
    /// so each test that uses the stand-ins names ports of its own before
    /// it starts them, and two of them run side by side.
    static PORTS: std::cell::Cell<u16> = const { std::cell::Cell::new(19440) };
}

/// The account service's listener.
fn account() -> String {
    format!("127.0.0.1:{}", PORTS.get())
}

/// The account service's address, as the home is started with it.
fn base() -> String {
    format!("http://{}/v1", account())
}

/// The issuer of the licence tokens.
fn issuer() -> String {
    format!("http://{}", account())
}

const INSTALLATION: &str = "h_k7f2q9k7f2q9k7f2q9k7";
const NAME: &str = "k7f2q9";
const HOST: &str = "k7f2q9.mybrand.test";
const LINK_CODE: &str = "WDJB-MJHT";
const ACME_TOKEN: &str = "evaGxfADs6pSRb2LAv9IZf17Dt3juxGJ-PCt92wr-oA";
/// What [`RemoteLink::wrong`] has `POST /tokens` send.
const OTHER_ISSUER: u32 = 1;
const OTHER_HOME: u32 = 2;
/// The `acmeIdentifier` extension (1.3.6.1.5.5.7.1.31) of RFC 8737.
const ACME_IDENTIFIER: [u8; 8] = [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x1f];

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn new_key() -> SigningPair {
    SigningPair::generate().unwrap()
}

/// A key of the account service or of the service root in these tests,
/// from a byte written here: for tests only.
fn service_key(alg: Alg, n: u8) -> service::SigningKey {
    service::SigningKey::for_tests(alg, n).unwrap()
}

/// The service root of these tests, which the home is built to trust here.
const ROOT: u8 = 60;
/// The licence keys and the answers keys of the test's account service.
const LICENCE: u8 = 61;
const ANSWERS: u8 = 62;

fn roots() -> Vec<RootKey> {
    Alg::BOTH
        .iter()
        .map(|alg| RootKey {
            kid: format!("root-{}-test-core", alg.kid_part()),
            alg: alg.name().into(),
            public_key: service_key(*alg, ROOT).public().to_base64url(),
            not_after: None,
        })
        .collect()
}

/// A document signed by both keys of `key_use`.
fn sign_jws(typ: &str, key_use: KeyUse, payload: &[u8]) -> Token {
    let n = if key_use == KeyUse::Licence {
        LICENCE
    } else {
        ANSWERS
    };
    let p = key_use.kid_prefix();
    let unsigned = Unsigned::new(
        typ,
        key_use,
        &format!("{p}-ec-2027-01"),
        &format!("{p}-ml-2027-01"),
        payload,
    )
    .unwrap();
    let e = service_key(Alg::Es384, n)
        .sign(unsigned.signing_input(Alg::Es384).as_bytes())
        .unwrap();
    let m = service_key(Alg::MlDsa87, n)
        .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
        .unwrap();
    unsigned.assemble(&e, &m).unwrap()
}

/// Ends a task when it is dropped.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A relay of the test: TLS 1.3 with the tunnel's protocol name and the
/// relay key's own certificate, yamux as its server, the control stream.
struct Relay {
    id: &'static str,
    port: u16,
    key: SigningPair,
    /// The keep-alive interval `welcome` names.
    keepalive_s: u32,
    /// The tunnel that stands: where streams to the home are opened.
    control: Mutex<Option<Control>>,
    hellos: AtomicU32,
    /// `token` messages that arrived, the first of a tunnel included.
    tokens: AtomicU32,
    /// `token` messages that passed the checks.
    renewed: AtomicU32,
    /// What the test has the relay say on the control stream of the tunnel
    /// that stands.
    say: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Message>>>,
    /// What the next `hello` is answered with in place of `welcome`, once.
    refuse: Mutex<Option<tunnel_proto::Refused>>,
    /// The relay proves another pair than the account service names.
    other_key: AtomicBool,
    /// The other pair the relay proves while `other_key` holds.
    proves: Mutex<Option<Arc<SigningPair>>>,
    /// `welcome` names another keep-alive interval with every `hello`.
    flapping: AtomicBool,
    listening: Mutex<Option<Abort>>,
}

/// Everything outside the home.
struct RemoteLink {
    relays: [Arc<Relay>; 2],
    /// The hub key the home introduced with `POST /link-codes`.
    hub: Mutex<Option<PublicPair>>,
    /// The installation ids the home sent with `POST /link-codes`.
    introduced: Mutex<Vec<Option<String>>>,
    /// The person finished at the account pages.
    person_linked: AtomicBool,
    linked: Notify,
    /// Tokens issued, the first one included.
    tokens: AtomicU32,
    /// Calls of `POST /tokens` the home signed.
    token_calls: AtomicU32,
    /// Calls of `GET /services` the home signed.
    service_calls: AtomicU32,
    /// The calls of `POST /tokens` and of `GET /services` in the order they
    /// arrived: when, which of the two, and whether the answer named a wait.
    asked: Mutex<Vec<(Instant, &'static str, bool)>>,
    /// What `POST /tokens` answers while the service is busy: an error of
    /// the contract (429 or 503), with the wait it names or with none.
    busy: Mutex<Option<proto_api::Error>>,
    /// The same for `GET /services`.
    services_busy: Mutex<Option<proto_api::Error>>,
    /// What `POST /tokens` sends in place of the home's token: nothing else
    /// (0), a token of another issuer ([`OTHER_ISSUER`]), a token for
    /// another home ([`OTHER_HOME`]).
    wrong: AtomicU32,
    /// The licence has ended.
    ended: AtomicBool,
    /// The home was removed at the account pages.
    removed: AtomicBool,
    unlinked: AtomicU32,
    nonces: Mutex<HashSet<String>>,
    // The certificate authority.
    ca: rcgen::Issuer<'static, rcgen::KeyPair>,
    ca_cert: CertificateDer<'static>,
    /// The thumbprint of the ACME account's key.
    acme_account: Mutex<Option<String>>,
    acme_orders: AtomicU32,
    acme_validated: AtomicBool,
    /// The chain of the certificate that was issued, in PEM.
    acme_issued: Mutex<Option<String>>,
}

impl RemoteLink {
    fn new() -> Arc<RemoteLink> {
        let ca_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.distinguished_name
            .push(rcgen::DnType::CommonName, "HomeSM test only authority");
        let ca_cert = ca.self_signed(&ca_key).unwrap().der().clone();
        let relay = |id, port, keepalive_s| {
            Arc::new(Relay {
                id,
                port,
                key: new_key(),
                keepalive_s,
                control: Mutex::new(None),
                hellos: AtomicU32::new(0),
                tokens: AtomicU32::new(0),
                renewed: AtomicU32::new(0),
                say: Mutex::new(None),
                refuse: Mutex::new(None),
                other_key: AtomicBool::new(false),
                proves: Mutex::new(None),
                flapping: AtomicBool::new(false),
                listening: Mutex::new(None),
            })
        };
        Arc::new(RemoteLink {
            // The first names another keep-alive than the contract's 30 s.
            relays: [
                relay("a.eu1", PORTS.get() + 1, 20),
                relay("b.eu1", PORTS.get() + 2, 30),
            ],
            hub: Mutex::new(None),
            introduced: Mutex::new(Vec::new()),
            person_linked: AtomicBool::new(false),
            linked: Notify::new(),
            tokens: AtomicU32::new(0),
            token_calls: AtomicU32::new(0),
            service_calls: AtomicU32::new(0),
            asked: Mutex::new(Vec::new()),
            busy: Mutex::new(None),
            services_busy: Mutex::new(None),
            wrong: AtomicU32::new(0),
            ended: AtomicBool::new(false),
            removed: AtomicBool::new(false),
            unlinked: AtomicU32::new(0),
            nonces: Mutex::new(HashSet::new()),
            ca: rcgen::Issuer::new(ca, ca_key),
            ca_cert,
            acme_account: Mutex::new(None),
            acme_orders: AtomicU32::new(0),
            acme_validated: AtomicBool::new(false),
            acme_issued: Mutex::new(None),
        })
    }

    /// The account service's keys: the licence keys and the answers keys.
    fn keys(&self) -> Vec<ListedKey> {
        let mut keys = Vec::new();
        for (key_use, n) in [(KeyUse::Licence, LICENCE), (KeyUse::Answers, ANSWERS)] {
            for alg in Alg::BOTH {
                let kid = format!("{}-{}-2027-01", key_use.kid_prefix(), alg.kid_part());
                keys.push(ListedKey::new(&kid, key_use, &service_key(alg, n).public(), None));
            }
        }
        keys
    }

    /// The list of keys, signed by the service root of the test.
    fn list(&self) -> SignedList {
        let now = now_s();
        let unsigned = keylist::UnsignedList::new(&keylist::Payload {
            kind: keylist::KIND.into(),
            iss: issuer(),
            seq: 1,
            issued: now,
            keys: self.keys(),
        })
        .unwrap();
        let e = service_key(Alg::Es384, ROOT).sign(unsigned.statement()).unwrap();
        let m = service_key(Alg::MlDsa87, ROOT)
            .sign(unsigned.statement())
            .unwrap();
        unsigned
            .assemble(&[
                ("root-ec-test-core", Alg::Es384, &e),
                ("root-ml-test-core", Alg::MlDsa87, &m),
            ])
            .unwrap()
    }

    /// A licence token for the home, as the account service signs one.
    fn token(&self, hub: &PublicPair) -> Token {
        self.token_but(hub, 0)
    }

    /// A token signed with the licence key that is wrong in one thing: its
    /// issuer ([`OTHER_ISSUER`]) or the home it is for ([`OTHER_HOME`]).
    fn token_but(&self, hub: &PublicPair, wrong: u32) -> Token {
        let n = self.tokens.fetch_add(1, Ordering::SeqCst) + 1;
        let now = now_s();
        let mut claims = Claims {
            iss: issuer(),
            sub: InstallationId::parse(INSTALLATION).unwrap(),
            aud: licence::AUDIENCE.into(),
            iat: now,
            exp: now + 3600,
            jti: Some(format!("t{n}")),
            name: HomeName::parse(NAME).unwrap(),
            hub_key: hub.thumbprint(),
            licence: Licence {
                plan: "cloud".into(),
                features: vec![Feature::RemoteAccess],
                paid_until: now + 30 * 86_400,
                state: licence::State::Active,
                grace_until: None,
                fair_use_bytes: Some(licence::DEFAULT_FAIR_USE_BYTES),
            },
        };
        match wrong {
            OTHER_ISSUER => claims.iss = "http://127.0.0.1:19449".into(),
            OTHER_HOME => claims.name = HomeName::parse("m3x8p2").unwrap(),
            _ => {}
        }
        sign_jws(
            licence::TYPE,
            KeyUse::Licence,
            &serde_json::to_vec(&claims).unwrap(),
        )
    }

    fn relay_list(&self) -> Vec<proto_api::Relay> {
        self.relays
            .iter()
            .map(|r| proto_api::Relay {
                id: r.id.into(),
                host: "127.0.0.1".into(),
                port: r.port,
                key: r.key.thumbprint(),
                ec: r.key.public().ec().clone(),
            })
            .collect()
    }

    /// Notes a call of `POST /tokens` or of `GET /services` as it arrives,
    /// and whether the answer it gets names a wait.
    fn note(&self, call: &'static str, busy: Option<&proto_api::Error>) {
        let named = busy.is_some_and(|error| error.error.retry_after_s.is_some());
        lock(&self.asked).push((Instant::now(), call, named));
    }
}

// --- the account service

fn refused(code: ErrorCode, message: &str) -> Response {
    error_answer(&proto_api::Error::new(code, message))
}

/// An error of the contract as the account service answers it.
fn error_answer(error: &proto_api::Error) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap();
    (status, AxJson(serde_json::to_value(error).unwrap())).into_response()
}

/// Checks a call's signature as the account service does, with the
/// protocol crate: the profile, the key, the body's digest, the time, and a
/// nonce not seen before.
fn signed(
    remote_link: &RemoteLink,
    key: Option<PublicPair>,
    method: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), (ErrorCode, String)> {
    let field = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let (Some(input), Some(signature)) = (field("signature-input"), field("signature")) else {
        return Err((ErrorCode::SignatureInvalid, "the call is not signed".into()));
    };
    let presented =
        httpsig::parse(input, signature).map_err(|e| (ErrorCode::SignatureInvalid, e.to_string()))?;
    let known = key.or_else(|| lock(&remote_link.hub).clone());
    let Some(key) =
        known.filter(|k| k.thumbprint() == presented.keyid && !remote_link.removed.load(Ordering::SeqCst))
    else {
        return Err((ErrorCode::UnknownKey, "no home has this key".into()));
    };
    let target = format!("http://{}{}", account(), uri.path());
    httpsig::verify(
        &presented,
        &key,
        &httpsig::Request {
            method,
            target_uri: &target,
            content_type: field("content-type"),
            body,
        },
        field("content-digest"),
        now_s(),
    )
    .map_err(|e| (ErrorCode::SignatureInvalid, e.to_string()))?;
    if !lock(&remote_link.nonces).insert(presented.nonce.clone()) {
        return Err((ErrorCode::NonceReused, "this nonce was used".into()));
    }
    Ok(())
}

async fn link_codes(
    State(remote_link): State<Arc<RemoteLink>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(request) = serde_json::from_slice::<LinkCodeRequest>(&body) else {
        return refused(ErrorCode::BadRequest, "not a link code request");
    };
    if let Err((code, why)) = signed(
        &remote_link,
        Some(request.public_key.clone()),
        "POST",
        &uri,
        &headers,
        &body,
    ) {
        return refused(code, &why);
    }
    request.check().unwrap();
    *lock(&remote_link.hub) = Some(request.public_key);
    lock(&remote_link.introduced).push(request.installation.as_ref().map(|i| i.as_str().to_owned()));
    AxJson(
        serde_json::to_value(LinkCode {
            code: Code::parse(LINK_CODE).unwrap(),
            link: format!("https://account.brand.test/link/{LINK_CODE}"),
            ends_at: now_s() + 900,
            wait_s: 1,
        })
        .unwrap(),
    )
    .into_response()
}

async fn wait(
    State(remote_link): State<Arc<RemoteLink>>,
    Path(code): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err((code, why)) = signed(&remote_link, None, "GET", &uri, &headers, &[]) {
        return refused(code, &why);
    }
    if code != LINK_CODE {
        return refused(ErrorCode::NotFound, "no such code");
    }
    if !remote_link.person_linked.load(Ordering::SeqCst) {
        // The held wait: one second here.
        let _ = tokio::time::timeout(Duration::from_secs(1), remote_link.linked.notified()).await;
    }
    if !remote_link.person_linked.load(Ordering::SeqCst) {
        return AxJson(json!({ "state": "waiting" })).into_response();
    }
    let hub = lock(&remote_link.hub).clone().unwrap();
    // The token alone: the home learns the rest from the signed services.
    AxJson(json!({
        "state": "linked",
        "token": remote_link.token(&hub),
    }))
    .into_response()
}

async fn tokens(State(remote_link): State<Arc<RemoteLink>>, uri: Uri, headers: HeaderMap) -> Response {
    if let Err((code, why)) = signed(&remote_link, None, "POST", &uri, &headers, &[]) {
        return refused(code, &why);
    }
    let busy = lock(&remote_link.busy).clone();
    remote_link.note("tokens", busy.as_ref());
    remote_link.token_calls.fetch_add(1, Ordering::SeqCst);
    if let Some(error) = busy {
        return error_answer(&error);
    }
    if remote_link.ended.load(Ordering::SeqCst) {
        return error_answer(&proto_api::Error::licence_ended(proto_api::EndedState::Ended));
    }
    let hub = lock(&remote_link.hub).clone().unwrap();
    let wrong = remote_link.wrong.load(Ordering::SeqCst);
    AxJson(json!({ "token": remote_link.token_but(&hub, wrong) })).into_response()
}

async fn services(State(remote_link): State<Arc<RemoteLink>>, uri: Uri, headers: HeaderMap) -> Response {
    if let Err((code, why)) = signed(&remote_link, None, "GET", &uri, &headers, &[]) {
        return refused(code, &why);
    }
    let busy = lock(&remote_link.services_busy).clone();
    remote_link.note("services", busy.as_ref());
    remote_link.service_calls.fetch_add(1, Ordering::SeqCst);
    if let Some(error) = busy {
        return error_answer(&error);
    }
    // A signed answer, for the home's installation, by the answers keys.
    let now = now_s();
    let claims = answers::ServicesClaims {
        iss: issuer(),
        sub: InstallationId::parse(INSTALLATION).unwrap(),
        iat: now,
        exp: now + 3600,
        services: proto_api::Services {
            host: HOST.into(),
            group: GroupId::parse("eu1").unwrap(),
            relays: remote_link.relay_list(),
            acme: proto_api::Acme {
                directory: acme_url("/dir"),
                fallback: None,
            },
            account: "https://account.brand.test".into(),
        },
    };
    let signed = sign_jws(
        answers::TYPE,
        KeyUse::Answers,
        &serde_json::to_vec(&claims).unwrap(),
    );
    AxJson(serde_json::to_value(signed).unwrap()).into_response()
}

async fn unlink(State(remote_link): State<Arc<RemoteLink>>, uri: Uri, headers: HeaderMap) -> Response {
    if let Err((code, why)) = signed(&remote_link, None, "POST", &uri, &headers, &[]) {
        return refused(code, &why);
    }
    remote_link.unlinked.fetch_add(1, Ordering::SeqCst);
    *lock(&remote_link.hub) = None;
    StatusCode::NO_CONTENT.into_response()
}

async fn keys(State(remote_link): State<Arc<RemoteLink>>) -> Response {
    AxJson(serde_json::to_value(remote_link.list()).unwrap()).into_response()
}

// --- the certificate authority

fn acme_url(path: &str) -> String {
    format!("http://{}/acme{path}", account())
}

/// An answer of the authority: every one carries a fresh nonce.
fn acme_answer(status: StatusCode, location: Option<String>, body: Json) -> Response {
    let mut response = (status, AxJson(body)).into_response();
    let nonce = homesm_base::ids::random(16);
    response
        .headers_mut()
        .insert("replay-nonce", nonce.parse().unwrap());
    if let Some(location) = location {
        response
            .headers_mut()
            .insert(header::LOCATION, location.parse().unwrap());
    }
    response
}

/// The protected header and the payload of a signed ACME request. The
/// signature is not checked: this authority stands in for the order's
/// steps, not for an authority's own checks.
fn acme_request(body: &[u8]) -> (Json, Json) {
    let jws: Json = serde_json::from_slice(body).unwrap();
    let part = |name: &str| -> Json {
        let bytes = URL_SAFE_NO_PAD.decode(jws[name].as_str().unwrap()).unwrap();
        if bytes.is_empty() {
            Json::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    };
    (part("protected"), part("payload"))
}

fn acme_order(remote_link: &RemoteLink) -> Json {
    let mut order = json!({
        "status": "pending",
        "identifiers": [{ "type": "dns", "value": HOST }],
        "authorizations": [acme_url("/authz/1")],
        "finalize": acme_url("/finalize/1"),
    });
    if lock(&remote_link.acme_issued).is_some() {
        order["status"] = json!("valid");
        order["certificate"] = json!(acme_url("/cert/1"));
    } else if remote_link.acme_validated.load(Ordering::SeqCst) {
        order["status"] = json!("ready");
    }
    order
}

fn acme_challenge(remote_link: &RemoteLink) -> Json {
    let status = if remote_link.acme_validated.load(Ordering::SeqCst) {
        "valid"
    } else {
        "pending"
    };
    json!({ "type": "tls-alpn-01", "url": acme_url("/chall/1"), "token": ACME_TOKEN, "status": status })
}

async fn acme_dir() -> Response {
    AxJson(json!({
        "newNonce": acme_url("/nonce"),
        "newAccount": acme_url("/account"),
        "newOrder": acme_url("/order"),
    }))
    .into_response()
}

async fn acme_nonce() -> Response {
    acme_answer(StatusCode::OK, None, json!({}))
}

async fn acme_new_account(State(remote_link): State<Arc<RemoteLink>>, body: Bytes) -> Response {
    let (protected, _) = acme_request(&body);
    // The account key's thumbprint (RFC 7638), which the challenge's answer holds.
    let jwk = &protected["jwk"];
    let text = format!(
        r#"{{"crv":"{}","kty":"{}","x":"{}","y":"{}"}}"#,
        jwk["crv"].as_str().unwrap(),
        jwk["kty"].as_str().unwrap(),
        jwk["x"].as_str().unwrap(),
        jwk["y"].as_str().unwrap()
    );
    *lock(&remote_link.acme_account) = Some(URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes())));
    acme_answer(
        StatusCode::CREATED,
        Some(acme_url("/account/1")),
        json!({ "status": "valid" }),
    )
}

async fn acme_new_order(State(remote_link): State<Arc<RemoteLink>>, body: Bytes) -> Response {
    let (protected, payload) = acme_request(&body);
    assert_eq!(protected["kid"], acme_url("/account/1"));
    assert_eq!(payload["identifiers"], json!([{ "type": "dns", "value": HOST }]));
    remote_link.acme_orders.fetch_add(1, Ordering::SeqCst);
    remote_link.acme_validated.store(false, Ordering::SeqCst);
    *lock(&remote_link.acme_issued) = None;
    acme_answer(
        StatusCode::CREATED,
        Some(acme_url("/order/1")),
        acme_order(&remote_link),
    )
}

async fn acme_get_order(State(remote_link): State<Arc<RemoteLink>>) -> Response {
    acme_answer(StatusCode::OK, None, acme_order(&remote_link))
}

async fn acme_authz(State(remote_link): State<Arc<RemoteLink>>) -> Response {
    let status = if remote_link.acme_validated.load(Ordering::SeqCst) {
        "valid"
    } else {
        "pending"
    };
    acme_answer(
        StatusCode::OK,
        None,
        json!({
            "identifier": { "type": "dns", "value": HOST },
            "status": status,
            "challenges": [acme_challenge(&remote_link)],
        }),
    )
}

/// What comes before the 97 bytes of a P-384 key in a certificate: the
/// home's certificate key and its challenge's key are P-384.
const P384_KEY: [u8; 23] = homesm_remote_link_proto::key::EC_SPKI_PREFIX;

/// A certificate authority's side of a TLS-ALPN-01 check: it takes the
/// certificate it is shown, whatever it says, and keeps it to read. The
/// challenge's certificate carries a critical extension that the TLS
/// library's own reader refuses, so the key is found in it here, and the
/// handshake's signature is checked with that key.
#[derive(Debug, Default)]
struct Shown {
    certificate: Mutex<Option<Vec<u8>>>,
}

impl ServerCertVerifier for Shown {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.certificate.lock().unwrap() = Some(end_entity.to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("the check is made with TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let der = cert.as_ref();
        let spki = der
            .windows(P384_KEY.len())
            .position(|w| w == P384_KEY)
            .and_then(|at| der.get(at..at + P384_KEY.len() + 97))
            .ok_or_else(|| rustls::Error::General("no P-384 key in the certificate".into()))?;
        rustls::crypto::verify_tls13_signature_with_raw_key(
            message,
            &rustls::pki_types::SubjectPublicKeyInfoDer::from(spki),
            dss,
            &homesm_tls::signature_algorithms(),
        )
        .map_err(|_| rustls::Error::General("the handshake is not signed with the certificate's key".into()))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

/// The authority's check (RFC 8737): it connects to the home's name, which
/// a relay passes through the tunnel like any visitor's connection, offers
/// `acme-tls/1` alone, and reads the certificate the home answers with.
/// Answers the certificate when the home agreed on the protocol.
async fn tls_alpn_check(remote_link: &RemoteLink) -> Option<Vec<u8>> {
    // Through the second relay, once the home's tunnel to it stands.
    let relay = &remote_link.relays[1];
    for _ in 0..500 {
        if relay.has_tunnel() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let stream = relay.open("203.0.113.9:44000", HOST).await;
    let provider = homesm_tls::Link::Outside.provider();
    let shown = Arc::new(Shown::default());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(shown.clone())
        .with_no_client_auth();
    config.alpn_protocols = vec![b"acme-tls/1".to_vec()];
    let name = ServerName::try_from(HOST).unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .ok()?;
    (tls.get_ref().1.alpn_protocol() == Some(b"acme-tls/1".as_slice()))
        .then(|| shown.certificate.lock().unwrap().clone())
        .flatten()
}

async fn acme_respond(State(remote_link): State<Arc<RemoteLink>>) -> Response {
    let account = lock(&remote_link.acme_account).clone().unwrap();
    let digest = Sha256::digest(format!("{ACME_TOKEN}.{account}").as_bytes());
    let shown = tls_alpn_check(&remote_link).await;
    // The answer is a certificate for the name with the digest of the key
    // authorization in the acmeIdentifier extension.
    let proved = shown.is_some_and(|cert| {
        cert.windows(ACME_IDENTIFIER.len())
            .position(|w| w == ACME_IDENTIFIER)
            .is_some_and(|at| cert[at..].windows(32).any(|w| w == digest.as_slice()))
    });
    remote_link.acme_validated.store(proved, Ordering::SeqCst);
    acme_answer(StatusCode::OK, None, acme_challenge(&remote_link))
}

/// One element of DER: its tag, its content, and what follows it.
fn der(input: &[u8]) -> (u8, &[u8], &[u8]) {
    let (tag, rest) = (input[0], &input[1..]);
    let (len, rest) = if rest[0] < 0x80 {
        (usize::from(rest[0]), &rest[1..])
    } else {
        let count = usize::from(rest[0] & 0x7f);
        let len = rest[1..=count]
            .iter()
            .fold(0usize, |n, b| (n << 8) | usize::from(*b));
        (len, &rest[1 + count..])
    };
    (tag, &rest[..len], &rest[len..])
}

/// The public key a certificate request asks a certificate for.
struct Requested(Vec<u8>);

impl rcgen::PublicKeyData for Requested {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P384_SHA384
    }
}

fn pem(der: &[u8]) -> String {
    let text = STANDARD.encode(der);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    )
}

async fn acme_finalize(State(remote_link): State<Arc<RemoteLink>>, body: Bytes) -> Response {
    assert!(
        remote_link.acme_validated.load(Ordering::SeqCst),
        "a request before the name was proved"
    );
    let (_, payload) = acme_request(&body);
    let csr = URL_SAFE_NO_PAD.decode(payload["csr"].as_str().unwrap()).unwrap();
    // CertificationRequest { CertificationRequestInfo { version, subject,
    // subjectPKInfo { algorithm, subjectPublicKey }, .. }, .. }
    let (_, request, _) = der(&csr);
    let (_, info, _) = der(request);
    let (_, _version, rest) = der(info);
    let (_, _subject, rest) = der(rest);
    let (_, key_info, _) = der(rest);
    let (_, _algorithm, rest) = der(key_info);
    let (tag, bits, _) = der(rest);
    assert_eq!(tag, 0x03, "the request's public key");
    let key = Requested(bits[1..].to_vec());
    let mut leaf = rcgen::CertificateParams::new(vec![HOST.to_owned()]).unwrap();
    leaf.distinguished_name = rcgen::DistinguishedName::new();
    leaf.not_before = rcgen::date_time_ymd(2020, 1, 1);
    leaf.not_after = rcgen::date_time_ymd(2099, 1, 1);
    leaf.use_authority_key_identifier_extension = true;
    let issued = leaf.signed_by(&key, &remote_link.ca).unwrap();
    *lock(&remote_link.acme_issued) = Some(format!("{}{}", pem(issued.der()), pem(&remote_link.ca_cert)));
    acme_answer(StatusCode::OK, None, acme_order(&remote_link))
}

async fn acme_certificate(State(remote_link): State<Arc<RemoteLink>>) -> Response {
    let chain = lock(&remote_link.acme_issued).clone().unwrap();
    let mut response = (
        [(header::CONTENT_TYPE, "application/pem-certificate-chain")],
        chain,
    )
        .into_response();
    response
        .headers_mut()
        .insert("replay-nonce", homesm_base::ids::random(16).parse().unwrap());
    response
}

/// The account service and the certificate authority, on one listener of
/// this machine.
async fn serve_account(remote_link: Arc<RemoteLink>) -> Abort {
    let app = Router::new()
        .route("/v1/link-codes", post(link_codes))
        .route("/v1/link-codes/{code}/wait", get(wait))
        .route("/v1/tokens", post(tokens))
        .route("/v1/services", get(services))
        .route("/v1/unlink", post(unlink))
        .route("/v1/keys", get(keys))
        .route("/acme/dir", get(acme_dir))
        .route("/acme/nonce", get(acme_nonce))
        .route("/acme/account", post(acme_new_account))
        .route("/acme/order", post(acme_new_order))
        .route("/acme/order/1", post(acme_get_order))
        .route("/acme/authz/1", post(acme_authz))
        .route("/acme/chall/1", post(acme_respond))
        .route("/acme/finalize/1", post(acme_finalize))
        .route("/acme/cert/1", post(acme_certificate))
        .with_state(remote_link);
    let listener = TcpListener::bind(account()).await.unwrap();
    Abort(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }))
}

// --- a relay

/// Takes the certificate of any hub key's P-384 half: a relay reads the key
/// from it and nothing else, the handshake proves it, and the home's proof
/// on the control stream proves the other half.
#[derive(Debug)]
struct AnyHubKey(WebPkiSupportedAlgorithms);

impl ClientCertVerifier for AnyHubKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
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
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

/// The next control message of a stream; `None` when it has ended.
async fn next_message(stream: &mut StreamHandle, held: &mut Vec<u8>) -> Option<Message> {
    loop {
        if let Some((message, used)) = tunnel_proto::take_line(held).unwrap() {
            held.drain(..used);
            return Some(message);
        }
        let mut chunk = [0u8; 1024];
        match stream.read(&mut chunk).await {
            Ok(n) if n > 0 => held.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    }
}

/// Says a last message to the home and waits until the home has gone: the
/// message leaves only while the tunnel's session is still driven.
async fn say_and_wait(stream: &mut StreamHandle, held: &mut Vec<u8>, last: &Message) {
    let _ = stream.write_all(&tunnel_proto::encode(last).unwrap()).await;
    let _ = stream.flush().await;
    let _ = tokio::time::timeout(Duration::from_secs(5), next_message(stream, held)).await;
}

impl Relay {
    /// Starts listening; every tunnel ends when the relay is stopped.
    async fn start(self: &Arc<Self>, remote_link: &Arc<RemoteLink>) {
        let provider = homesm_tls::Link::Own.provider();
        // The relay presents in TLS the P-384 half of the pair it proves on
        // the control stream: its own, or another one.
        let proves = self.other_key.load(Ordering::SeqCst).then(|| Arc::new(new_key()));
        let proved: &SigningPair = proves.as_deref().unwrap_or(&self.key);
        let (certificate, key) = homesm_remote_link::cert::hub_identity(proved).unwrap();
        *self.proves.lock().unwrap() = proves.clone();
        let verifier = Arc::new(AnyHubKey(provider.signature_verification_algorithms));
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![certificate], key)
            .unwrap();
        config.alpn_protocols = vec![tunnel_proto::ALPN.to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        // A relay that was just stopped lets go of its port a moment later.
        let mut tries = 0;
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", self.port)).await {
                Ok(listener) => break listener,
                Err(e) if tries == 300 => panic!("relay {} cannot listen: {e}", self.id),
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
            tries += 1;
        };
        let (relay, remote_link) = (self.clone(), remote_link.clone());
        *self.listening.lock().unwrap() = Some(Abort(tokio::spawn(async move {
            let mut tunnels = Vec::new();
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let (relay, remote_link, acceptor) = (relay.clone(), remote_link.clone(), acceptor.clone());
                tunnels.push(Abort(tokio::spawn(async move {
                    if let Ok(tls) = acceptor.accept(tcp).await {
                        relay.tunnel(&remote_link, tls).await;
                    }
                })));
            }
        })));
    }

    /// Stops the relay: its listener closes and its tunnels are cut.
    fn stop(&self) {
        *self.listening.lock().unwrap() = None;
        *self.control.lock().unwrap() = None;
    }

    /// Cuts the relay's tunnels and listens again: the home connects anew.
    async fn restart(self: &Arc<Self>, remote_link: &Arc<RemoteLink>) {
        self.stop();
        self.start(remote_link).await;
    }

    /// The next `hello` is refused, once.
    fn refuse_next(&self, reason: tunnel_proto::RefusedReason, retry_after_s: Option<u32>) {
        *self.refuse.lock().unwrap() = Some(tunnel_proto::Refused {
            reason,
            retry_after_s,
            try_relays: None,
        });
    }

    async fn tunnel(
        &self,
        remote_link: &RemoteLink,
        tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    ) {
        // The key the home presented in TLS, read from its certificate, and
        // the value that binds both ends' proofs to this connection.
        let presented = {
            let certificate = tls.get_ref().1.peer_certificates().unwrap()[0].clone();
            let spki = rustls::server::ParsedCertificate::try_from(&certificate)
                .unwrap()
                .subject_public_key_info();
            EcPublicKey::from_spki_der(&spki).unwrap()
        };
        let exporter = tls
            .get_ref()
            .1
            .export_keying_material(
                [0u8; tunnel_proto::EXPORTER_LEN],
                tunnel_proto::EXPORTER_LABEL,
                Some(&[]),
            )
            .unwrap();
        let other = self.proves.lock().unwrap().clone();
        let mut session = Session::new_server(tls, YamuxConfig::default());
        let control = session.control();
        // The home opens the control stream first.
        let Some(Ok(mut stream)) = session.next().await else {
            return;
        };
        let _session = Abort(tokio::spawn(async move {
            while let Some(Ok(_)) = session.next().await {}
        }));
        let mut held = Vec::new();
        let Some(Message::Hello(hello)) = next_message(&mut stream, &mut held).await else {
            return;
        };
        let hellos = self.hellos.fetch_add(1, Ordering::SeqCst);
        assert!(hello.client.starts_with("homesm/"), "{}", hello.client);
        // The relay's pair: its own, or the other one it proves when the
        // test has it prove another.
        let pair: &SigningPair = other.as_deref().unwrap_or(&self.key);
        let home = hello.key.thumbprint();
        if tunnel_proto::check_proof(
            &hello.key,
            &presented,
            &hello.proof,
            tunnel_proto::Role::Home,
            &home,
            &pair.thumbprint(),
            &exporter,
        )
        .is_err()
        {
            let refused = Message::Refused(tunnel_proto::Refused {
                reason: tunnel_proto::RefusedReason::ProofInvalid,
                retry_after_s: None,
                try_relays: None,
            });
            say_and_wait(&mut stream, &mut held, &refused).await;
            return;
        }
        let proof = Message::Proof(tunnel_proto::Proof {
            key: pair.public().clone(),
            proof: tunnel_proto::prove(
                pair,
                tunnel_proto::Role::Relay,
                &home,
                &pair.thumbprint(),
                &exporter,
            )
            .unwrap(),
        });
        if stream
            .write_all(&tunnel_proto::encode(&proof).unwrap())
            .await
            .is_err()
        {
            return;
        }
        // The token comes only after the relay's proof.
        let Some(Message::Token(first)) = next_message(&mut stream, &mut held).await else {
            return;
        };
        self.tokens.fetch_add(1, Ordering::SeqCst);
        // A refusal the test asked for: after the relay's proof, which is
        // where a home acts on one.
        let refuse = self.refuse.lock().unwrap().take();
        if let Some(refused) = refuse {
            say_and_wait(&mut stream, &mut held, &Message::Refused(refused)).await;
            return;
        }
        // Another interval than the one before, each time.
        let keepalive_s = if self.flapping.load(Ordering::SeqCst) {
            25 + 5 * (hellos % 2)
        } else {
            self.keepalive_s
        };
        let admitted = licence::verify(&first.token, &remote_link.keys(), &issuer(), now_s())
            .map_err(|e| e.refusal())
            .and_then(|verified| {
                verified.claims.admits_tunnel(&hello.key)?;
                Ok(verified.claims)
            });
        let answer = match (
            &admitted,
            tunnel_proto::choose_version(&hello.version, tunnel_proto::VERSIONS),
        ) {
            (Err(reason), _) => Message::Refused(tunnel_proto::Refused {
                reason: *reason,
                retry_after_s: None,
                try_relays: None,
            }),
            (Ok(_), None) => Message::Refused(tunnel_proto::Refused {
                reason: tunnel_proto::RefusedReason::Version,
                retry_after_s: None,
                try_relays: None,
            }),
            (Ok(_), Some(version)) => Message::Welcome(tunnel_proto::Welcome {
                version,
                relay: format!("{}.relay.brand.test", self.id),
                session: homesm_base::ids::random(8),
                keepalive_s,
                max_streams: tunnel_proto::DEFAULT_MAX_STREAMS,
            }),
        };
        let Ok(current) = admitted else {
            say_and_wait(&mut stream, &mut held, &answer).await;
            return;
        };
        // The newest tunnel of a home replaces the one before it.
        *self.control.lock().unwrap() = Some(control);
        if stream
            .write_all(&tunnel_proto::encode(&answer).unwrap())
            .await
            .is_err()
        {
            return;
        }
        let (say, mut said) = tokio::sync::mpsc::unbounded_channel();
        *self.say.lock().unwrap() = Some(say);
        loop {
            tokio::select! {
                message = next_message(&mut stream, &mut held) => {
                    // A renewed token is checked like the first, and for the same home.
                    let Some(message) = message else { break };
                    let Message::Token(renewed) = message else {
                        panic!("a home sent `{}` on its control stream", message.kind());
                    };
                    self.tokens.fetch_add(1, Ordering::SeqCst);
                    let verified = licence::verify(&renewed.token, &remote_link.keys(), &issuer(), now_s()).unwrap();
                    verified.claims.admits_tunnel(&hello.key).unwrap();
                    assert!(verified.claims.continues(&current));
                    self.renewed.fetch_add(1, Ordering::SeqCst);
                }
                Some(message) = said.recv() => {
                    if stream.write_all(&tunnel_proto::encode(&message).unwrap()).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    /// Says a message to the home on the control stream.
    fn tell(&self, message: Message) {
        let say = self.say.lock().unwrap().clone().expect("a tunnel");
        say.send(message).unwrap();
    }

    fn has_tunnel(&self) -> bool {
        self.control.lock().unwrap().is_some()
    }

    /// Opens a stream to the home for a visitor's connection: its `stream`
    /// line first, then the visitor's bytes.
    async fn open(&self, remote: &str, sni: &str) -> StreamHandle {
        let mut control = self.control.lock().unwrap().clone().expect("a tunnel");
        let mut stream = control.open_stream().await.unwrap();
        let line = tunnel_proto::encode(&Message::Stream(tunnel_proto::Stream {
            remote: remote.into(),
            sni: sni.into(),
        }))
        .unwrap();
        stream.write_all(&line).await.unwrap();
        stream
    }
}

// --- a visitor

/// What a request was answered.
struct Answered {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Answered {
    fn json(&self) -> Json {
        serde_json::from_str(&self.text).unwrap_or(Json::Null)
    }
}

/// A visitor's connection through a relay: TLS to the home's name, checked
/// against the test's authority, then HTTP.
struct Visitor {
    sender: hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    _connection: Abort,
}

/// Connects as a visitor whose address the relay names `remote`. The error
/// when the home does not finish the handshake.
async fn visit(remote_link: &RemoteLink, relay: &Relay, remote: &str) -> Result<Visitor, String> {
    let tls = visit_tls(remote_link, relay, remote).await?;
    let (sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Visitor {
        sender,
        _connection: Abort(tokio::spawn(async move {
            let _ = connection.await;
        })),
    })
}

/// A visitor's connection through a relay before anything is sent on it:
/// TLS to the home's name, for a visitor that sends bytes of its own.
async fn visit_tls(
    remote_link: &RemoteLink,
    relay: &Relay,
    remote: &str,
) -> Result<tokio_rustls::client::TlsStream<StreamHandle>, String> {
    visit_tls_with(remote_link, relay, remote, homesm_tls::Link::Outside.provider()).await
}

/// The same, for a browser of `provider`'s key exchanges.
async fn visit_tls_with(
    remote_link: &RemoteLink,
    relay: &Relay,
    remote: &str,
    provider: Arc<rustls::crypto::CryptoProvider>,
) -> Result<tokio_rustls::client::TlsStream<StreamHandle>, String> {
    let stream = relay.open(remote, HOST).await;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(remote_link.ca_cert.clone()).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let name = ServerName::try_from(HOST).unwrap();
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|e| e.to_string())
}

impl Visitor {
    async fn ask(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Json>,
    ) -> Answered {
        let body = body.map(|body| ("application/json", body.to_string()));
        self.send(method, path, headers, body).await
    }

    /// A request with a body of any type: `(content type, body)`.
    async fn send(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, String)>,
    ) -> Answered {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", HOST)
            .header("x-requested-with", "test");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = match body {
            Some((kind, body)) => request
                .header("content-type", kind)
                .body(Full::new(Bytes::from(body))),
            None => request.body(Full::new(Bytes::new())),
        }
        .unwrap();
        let response = self.sender.send_request(request).await.unwrap();
        let (head, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        Answered {
            status: head.status,
            headers: head.headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&mut self, path: &str, headers: &[(&str, &str)]) -> Answered {
        self.ask("GET", path, headers, None).await
    }
}

// --- the home

/// A core with a home that is set up, whose Remote Link connection asks the test's
/// account service and runs with short times.
struct Home {
    core: Arc<Core>,
    dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn home() -> Home {
    home_with(homesm_remote_link::Timing {
        renew_every: Duration::from_secs(4),
        ask_again: Duration::from_secs(1),
        reconnect_first: Duration::from_millis(200),
        reconnect_max: Duration::from_secs(1),
        told_after: Duration::from_secs(2),
    })
    .await
}

/// The same, with the link's times as a test names them.
async fn home_with(timing: homesm_remote_link::Timing) -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-remote-link-{}", homesm_base::ids::random(8)));
    let mut remote_link = Options::new(Some(&base()), Vec::new());
    remote_link.timing = timing;
    remote_link.service_roots = roots();
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: Some("127.0.0.1:0".into()),
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link,
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Our home".into();
        m.meta.setup_done = true;
        m.meta.time_zone = "Europe/London".into();
        m.meta.tz = TimeZone::named("Europe/London").unwrap();
    }
    core.db
        .call(|dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'p_home', 'home', NULL, 0)",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).places.insert(
        "p_home".into(),
        Place {
            id: "p_home".into(),
            name: "p_home".into(),
            kind: "home".into(),
            parent: None,
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
    Home { core, dir }
}

/// A request on the home's own listener, from `from`.
async fn direct(
    core: &Arc<Core>,
    method: &str,
    path: &str,
    from: &str,
    headers: &[(&str, &str)],
    body: Option<Json>,
) -> Answered {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("x-requested-with", "test")
        .extension(ConnectInfo(SocketAddr::new(from.parse().unwrap(), 50_000)));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = match body {
        Some(body) => request
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .unwrap();
    let response = tower::ServiceExt::oneshot(crate::app(core.clone()), request)
        .await
        .unwrap();
    let (head, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    Answered {
        status: head.status,
        headers: head.headers,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn state(core: &Core) -> Json {
    super::state_now(core)
}

/// Waits until `ready` holds; a test may look again and again.
async fn until(core: &Core, what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(
            Instant::now() < end,
            "waited in vain for {what}; Remote Link says {}",
            state(core)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn relay_state(core: &Core, id: &str) -> String {
    state(core)["relays"]
        .as_array()
        .and_then(|relays| relays.iter().find(|r| r["id"] == id))
        .and_then(|r| r["state"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn relay_reason(core: &Core, id: &str) -> String {
    state(core)["relays"]
        .as_array()
        .and_then(|relays| relays.iter().find(|r| r["id"] == id))
        .and_then(|r| r["reason"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn told(core: &Core, notice: &str) -> bool {
    state(core)["notices"]
        .as_array()
        .is_some_and(|notices| notices.iter().any(|n| n == notice))
}

/// The licence token `secrets.db` keeps.
async fn kept_token(core: &Core) -> Option<Token> {
    core.db
        .call(|dbs| {
            let secret: Option<String> = dbs
                .secrets
                .query_row(
                    "SELECT document FROM remote_link WHERE part = 'secret'",
                    [],
                    |r| r.get(0),
                )
                .ok();
            Ok(secret
                .and_then(|text| serde_json::from_str::<Json>(&text).ok())
                .and_then(|secret| serde_json::from_value(secret["token"].clone()).ok()))
        })
        .await
        .unwrap()
}

/// What `secrets.db` keeps of the link: the two documents.
async fn kept(core: &Core) -> (Option<Json>, bool) {
    core.db
        .call(|dbs| {
            let read = |part: &str| -> Option<String> {
                dbs.secrets
                    .query_row(
                        "SELECT document FROM remote_link WHERE part = ?1",
                        params![part],
                        |r| r.get(0),
                    )
                    .ok()
            };
            Ok((
                read("state").and_then(|text| serde_json::from_str(&text).ok()),
                read("secret").is_some(),
            ))
        })
        .await
        .unwrap()
}

const GOOGLEBOT: &str = "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";
const ROBOTS_TXT: &str = "User-agent: *\nDisallow: /\n\nUser-agent: __usage_ai-training\nDisallow: /\n";

/// The whole link in one process: linking, the tunnels, the certificate,
/// visitors served by the core's own routes and seen as away, the crawler
/// refusal, a token renewal, a relay lost and found again, a licence that
/// ends and comes back, leaving the account, and a home the account service
/// no longer knows.
#[tokio::test]
async fn the_link_from_linking_to_leaving() {
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let (relay_a, relay_b) = (&remote_link.relays[0], &remote_link.relays[1]);

    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy_session = session(core, &amy);
    let amy = format!("{COOKIE}={amy_session}");
    let amy = amy.as_str();
    let mia = person(
        core,
        "mia",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let mia_session = session(core, &mia);
    let mia = format!("{COOKIE}={mia_session}");
    let mia = mia.as_str();
    let mut events = core.bus.subscribe();
    super::start(core, crate::app(core.clone())).await;
    let link = core.remote_link.get().unwrap().clone();

    // --- before linking
    let r = direct(
        core,
        "GET",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        r.json(),
        json!({ "state": "off", "linked": false, "on": true, "post_quantum_only": false, "paired_apps_only": false })
    );
    // Only an administrator of the installation.
    let r = direct(
        core,
        "GET",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", mia)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", mia)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = direct(core, "GET", "/api/v1/remote-link", "192.168.1.20", &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    // A home that is not linked cannot be turned off or on.
    let r = direct(
        core,
        "PATCH",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", amy)],
        Some(json!({ "on": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    let r = direct(core, "GET", "/api/v1/system", "192.168.1.20", &[], None).await;
    assert_eq!(r.json()["licence"], json!({ "features": [], "state": "none" }));
    // The same state is the topic `remote_link` of the event connection, for an
    // administrator of the installation and nobody else.
    let subscribe = || {
        WsMessage::Text(
            json!({ "op": "sub", "topics": ["remote_link"] })
                .to_string()
                .into(),
        )
    };
    let mut page = event_connection(core, &amy_session).await;
    page.send(subscribe()).await.unwrap();
    assert_eq!(
        next_json(&mut page).await,
        json!({ "type": "state", "topic": "remote_link", "data": { "state": "off", "linked": false, "on": true, "post_quantum_only": false, "paired_apps_only": false } })
    );
    let mut other = event_connection(core, &mia_session).await;
    other.send(subscribe()).await.unwrap();
    let refusal = next_json(&mut other).await;
    assert_eq!(
        (&refusal["type"], &refusal["error"]["code"]),
        (&json!("error"), &json!("forbidden")),
        "{refusal}"
    );
    drop(other);

    // --- linking
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let linking = r.json();
    assert_eq!(linking["state"], "linking");
    assert_eq!(linking["link"]["code"], LINK_CODE);
    assert_eq!(
        linking["link"]["url"],
        format!("https://account.brand.test/link/{LINK_CODE}")
    );
    // The hub key was made, and the account service took the call it signed.
    let hub = lock(&remote_link.hub).clone().unwrap();
    assert_eq!(linking["hub_key"], hub.thumbprint().as_str());
    assert_eq!(*lock(&remote_link.introduced), vec![None]);
    // The change was pushed to the page that listens.
    let pushed = next_json(&mut page).await;
    assert_eq!(
        (&pushed["type"], &pushed["topic"], &pushed["data"]["state"]),
        (&json!("changed"), &json!("remote_link"), &json!("linking")),
        "{pushed}"
    );
    assert_eq!(pushed["data"]["link"]["code"], LINK_CODE);
    drop(page);
    // Asked again while the code is open: the same code, no second one.
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.json()["link"]["code"], LINK_CODE);
    assert_eq!(lock(&remote_link.introduced).len(), 1);
    // The held wait is answered `waiting` and asked again while the code is open.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(state(core)["state"], "linking");

    // The person finishes at the account pages.
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;
    let connected = state(core);
    assert_eq!(connected["linked"], true);
    assert_eq!(connected["name"], NAME);
    assert_eq!(connected["address"], format!("https://{HOST}"));
    assert_eq!(connected["account"], "https://account.brand.test");
    assert_eq!(connected["licence"]["state"], "active");
    assert_eq!(connected["licence"]["features"], json!(["remote_access"]));
    assert_eq!(connected["data"]["limit_bytes"], licence::DEFAULT_FAIR_USE_BYTES);
    assert!(connected["certificate"]["expires"].is_string(), "{connected}");
    assert!(connected["token_expires"].is_string(), "{connected}");
    // A tunnel to every relay of the group.
    until(core, "a tunnel to each relay", || {
        relay_state(core, "a.eu1") == "connected" && relay_state(core, "b.eu1") == "connected"
    })
    .await;
    assert!(relay_a.has_tunnel() && relay_b.has_tunnel());
    // The first relay named another keep-alive: the home opened its tunnel
    // once more with that one.
    assert_eq!(relay_a.hellos.load(Ordering::SeqCst), 2);
    assert_eq!(relay_b.hellos.load(Ordering::SeqCst), 1);
    // One order, proved through the tunnel.
    assert_eq!(remote_link.acme_orders.load(Ordering::SeqCst), 1);
    // The licence the link learnt is the home's licence, for a person who is
    // signed in.
    let r = direct(
        core,
        "GET",
        "/api/v1/system",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.json()["licence"]["state"], "active");
    assert_eq!(r.json()["licence"]["features"], json!(["remote_access"]));
    assert_eq!(r.json()["licence"]["address"], format!("https://{HOST}"));
    assert!(r.json()["licence"]["paid_until"].is_string(), "{}", r.text);
    // Without a sign-in nothing of it is said, as by a home that has none.
    let r = direct(core, "GET", "/api/v1/system", "192.168.1.20", &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["licence"], json!({ "features": [], "state": "none" }));
    // Both documents are kept.
    let mut written = kept(core).await;
    for _ in 0..200 {
        if written.0.as_ref().is_some_and(|s| s["linked"] == true) && written.1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        written = kept(core).await;
    }
    assert!(written.1, "the keys are kept");
    assert_eq!(written.0.as_ref().unwrap()["installation"], INSTALLATION);

    // --- a visitor, with a private address as a relay on this PC names it
    let mut visitor = visit(&remote_link, relay_b, "192.168.1.20:40000").await.unwrap();
    let r = visitor.get("/api/v1/system", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["name"], "Our home");
    // A stranger at the home's public address is not told whether the home
    // pays for a service, or until when; a person who is signed in is.
    assert_eq!(r.json()["licence"], json!({ "features": [], "state": "none" }));
    let r = visitor.get("/api/v1/system", &[("cookie", amy)]).await;
    assert_eq!(r.json()["licence"]["state"], "active", "{}", r.text);
    assert!(r.json()["licence"]["paid_until"].is_string(), "{}", r.text);
    let r = visitor.get("/api/v1/system", &[]).await;
    // Every answer through the relay keeps crawlers out and tells no site
    // where a link came from.
    assert_eq!(
        r.headers["x-robots-tag"],
        "noindex, nofollow, noarchive, nosnippet, noimageindex"
    );
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    // Seen as away, whatever the address: the same address on the home's own
    // listener is the home network.
    let r = visitor.get("/api/v1/session", &[("cookie", amy)]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["home_network"], false);
    let r = direct(
        core,
        "GET",
        "/api/v1/session",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.json()["home_network"], true);
    // A person who may use the home only from its network is refused through
    // the relay, and signs in at home.
    let eva = person(
        core,
        "eva",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Rights::default()
        },
    )
    .await;
    let eva = format!("{COOKIE}={}", session(core, &eva));
    let eva = eva.as_str();
    let r = visitor.get("/api/v1/session", &[("cookie", eva)]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = direct(
        core,
        "GET",
        "/api/v1/session",
        "192.168.1.20",
        &[("cookie", eva)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // The MCP endpoint answers such a visitor as anyone from away: linking
    // the home let no assistant in, so it is refused until an administrator
    // lets assistants connect from away; then one without a connection made
    // by OAuth is told where to sign in
    // (`an_assistant_connects_from_anywhere_through_the_relay`).
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let r = visitor.ask("POST", "/mcp/v1", &[], Some(ping.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    crate::mcp::oauth::set_away(core, true, None).await.unwrap();
    let r = visitor.ask("POST", "/mcp/v1", &[], Some(ping)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert_eq!(
        r.headers["www-authenticate"],
        format!("Bearer resource_metadata=\"https://{HOST}/.well-known/oauth-protected-resource/mcp/v1\"")
    );
    // Signing in through the relay: the session's cookie is marked Secure,
    // and on the home's own listener it is not.
    let sign_in = json!({ "user": "amy", "password": PASSWORD });
    let r = visitor
        .ask("POST", "/api/v1/session/sign-in", &[], Some(sign_in.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let cookie = r.headers["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.ends_with("; Secure"), "{cookie}");
    let r = direct(
        core,
        "POST",
        "/api/v1/session/sign-in",
        "192.168.1.20",
        &[],
        Some(sign_in),
    )
    .await;
    assert!(!r.headers["set-cookie"].to_str().unwrap().contains("Secure"));
    // Failed sign-ins through the relay are counted under the visitor's
    // address, apart from the same address at home.
    let wrong = json!({ "user": "nobody", "password": "not the password at all" });
    for _ in 0..5 {
        let r = visitor
            .ask("POST", "/api/v1/session/sign-in", &[], Some(wrong.clone()))
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    }
    let r = visitor
        .ask("POST", "/api/v1/session/sign-in", &[], Some(wrong.clone()))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.text);
    let other = json!({ "user": "somebody", "password": "not the password at all" });
    let r = direct(
        core,
        "POST",
        "/api/v1/session/sign-in",
        "192.168.1.20",
        &[],
        Some(other),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);

    // --- crawlers
    let r = visitor.get("/robots.txt", &[]).await;
    assert_eq!((r.status, r.text.as_str()), (StatusCode::OK, ROBOTS_TXT));
    for path in ["/", "/api/v1/system", "/api/v1/health"] {
        let r = visitor.get(path, &[("user-agent", GOOGLEBOT)]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.text);
        assert_eq!(r.json()["error"]["code"], "forbidden", "{path}");
        assert_eq!(
            r.headers["x-robots-tag"],
            "noindex, nofollow, noarchive, nosnippet, noimageindex"
        );
    }
    // Never refused: robots.txt, and the endpoints for AI assistants, which
    // answer for themselves.
    let r = visitor.get("/robots.txt", &[("user-agent", GOOGLEBOT)]).await;
    assert_eq!((r.status, r.text.as_str()), (StatusCode::OK, ROBOTS_TXT));
    let r = visitor
        .get(
            "/.well-known/oauth-protected-resource",
            &[("user-agent", "ChatGPT-User/1.0")],
        )
        .await;
    assert_ne!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    // On the home's own listener nothing is a crawler.
    let r = direct(
        core,
        "GET",
        "/api/v1/system",
        "192.168.1.20",
        &[("user-agent", GOOGLEBOT)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    drop(visitor);

    // --- a token renewal: on the link's own timer (nobody has opened the
    // Remote Link page since the home was linked), sent on to both relays
    until(core, "a renewed token at both relays", || {
        relay_a.renewed.load(Ordering::SeqCst) > 0 && relay_b.renewed.load(Ordering::SeqCst) > 0
    })
    .await;
    assert!(remote_link.tokens.load(Ordering::SeqCst) >= 2);
    // Opening the Remote Link page asks again, at most once in the time the link
    // is set to (a second here, a minute in a home); the looks that come
    // inside it are answered by one call when it is over.
    let before = remote_link.tokens.load(Ordering::SeqCst);
    for _ in 0..5 {
        let r = direct(
            core,
            "GET",
            "/api/v1/remote-link",
            "192.168.1.20",
            &[("cookie", amy)],
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    }
    until(core, "a token for the person who looks", || {
        remote_link.tokens.load(Ordering::SeqCst) > before
    })
    .await;
    assert!(
        remote_link.tokens.load(Ordering::SeqCst) <= before + 2,
        "five looks, not five tokens"
    );
    // What the visitors carried is counted.
    until(core, "the visitors' bytes to be counted", || {
        link.looked();
        state(core)["data"]["used_bytes"].as_u64().unwrap_or(0) > 0
    })
    .await;

    // --- a connection that was opened and says nothing gives its place
    // back; one that asked keeps it for its next request (looked at below,
    // once the time for a first request is over)
    let opened = Instant::now();
    let mut quiet = visit(&remote_link, relay_b, "198.51.100.8:40010").await.unwrap();
    let mut talker = visit(&remote_link, relay_b, "198.51.100.8:40011").await.unwrap();
    let r = talker.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);

    // --- one address holds a share of the visitors' places, however many
    // connections it opens; another address still gets in
    let mut many = Vec::new();
    for n in 0..homesm_remote_link::limits::MAX_FROM_ONE_ADDRESS {
        let remote = format!("203.0.113.77:{}", 41_000 + n);
        many.push(visit(&remote_link, relay_b, &remote).await.unwrap());
    }
    assert!(visit(&remote_link, relay_b, "203.0.113.77:42000").await.is_err());
    let mut other = visit(&remote_link, relay_b, "203.0.113.78:42000").await.unwrap();
    let r = other.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    drop(other);
    // A place that is given back is free again.
    drop(many);
    let mut back = visit(&remote_link, relay_b, "203.0.113.77:42001").await;
    for _ in 0..200 {
        if back.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        back = visit(&remote_link, relay_b, "203.0.113.77:42001").await;
    }
    let r = back.unwrap().get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);

    // --- a renewal answered with a token the home does not accept, another
    // issuer's: a renewal that failed. The home keeps the token it holds
    // and stays connected, waits before it asks again (five minutes in a
    // home and here), and tells its people once that has lasted (two days
    // in a home, two seconds here).
    remote_link.wrong.store(OTHER_ISSUER, Ordering::SeqCst);
    let calls = remote_link.token_calls.load(Ordering::SeqCst);
    until(core, "the renewal on the link's timer", || {
        remote_link.token_calls.load(Ordering::SeqCst) > calls
    })
    .await;
    until(core, "the people to be told that renewal fails", || {
        told(core, "renewal_failing")
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        remote_link.token_calls.load(Ordering::SeqCst),
        calls + 1,
        "asked once, then the pause"
    );
    let failing = state(core);
    assert_eq!(failing["state"], "connected", "{failing}");
    assert!(failing["service_unreachable_since"].is_null(), "{failing}");
    let held = kept_token(core).await.expect("the token is kept");
    licence::verify(&held, &remote_link.keys(), &issuer(), now_s())
        .expect("the token the home accepted is the one kept");
    // A token for another home is no better, when someone looks.
    remote_link.wrong.store(OTHER_HOME, Ordering::SeqCst);
    until(core, "a look to ask again", || {
        link.looked();
        remote_link.token_calls.load(Ordering::SeqCst) > calls + 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(told(core, "renewal_failing"));
    assert_eq!(kept_token(core).await.as_ref(), Some(&held));
    // The account service is itself again: the next look renews, and
    // nothing is left to tell.
    remote_link.wrong.store(0, Ordering::SeqCst);
    until(core, "a renewal that the home accepts", || {
        link.looked();
        !told(core, "renewal_failing")
    })
    .await;
    assert_eq!(state(core)["state"], "connected");
    // The token the home accepted is kept in place of the one before.
    let mut kept_now = kept_token(core).await;
    for _ in 0..200 {
        if kept_now.as_ref() != Some(&held) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        kept_now = kept_token(core).await;
    }
    let kept_now = kept_now.expect("a token is kept");
    assert_ne!(kept_now, held);
    licence::verify(&kept_now, &remote_link.keys(), &issuer(), now_s()).expect("the renewed token");

    // --- the connection that said nothing was closed when the time for a
    // first request was over; the one that asked answers its next request
    if let Some(left) = (super::VISITOR_FIRST_REQUEST + Duration::from_secs(1)).checked_sub(opened.elapsed())
    {
        tokio::time::sleep(left).await;
    }
    assert!(
        quiet.sender.ready().await.is_err(),
        "the silent connection is closed"
    );
    let r = talker.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    drop(talker);

    // --- a relay lost
    relay_a.stop();
    until(core, "the lost relay to be noticed", || {
        relay_state(core, "a.eu1") == "waiting"
    })
    .await;
    // The other relay carries the home.
    assert_eq!(state(core)["state"], "connected");
    let mut visitor = visit(&remote_link, relay_b, "198.51.100.7:40001").await.unwrap();
    let r = visitor.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // ... and found again: the home comes back by itself.
    relay_a.start(&remote_link).await;
    until(core, "the tunnel to the relay that came back", || {
        relay_state(core, "a.eu1") == "connected" && relay_a.has_tunnel()
    })
    .await;
    let mut visitor = visit(&remote_link, relay_a, "198.51.100.7:40002").await.unwrap();
    let r = visitor.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // The certificate was not ordered again.
    assert_eq!(remote_link.acme_orders.load(Ordering::SeqCst), 1);

    // --- a relay that is too busy says how long to wait: the home comes
    // back after it, and the other relay carries the home meanwhile
    relay_a.refuse_next(tunnel_proto::RefusedReason::Overloaded, Some(1));
    relay_a.restart(&remote_link).await;
    until(core, "the relay's refusal", || {
        relay_state(core, "a.eu1") == "refused"
    })
    .await;
    assert_eq!(relay_reason(core, "a.eu1"), "overloaded");
    assert_eq!(state(core)["state"], "connected");
    until(core, "the tunnel after the wait the relay named", || {
        relay_state(core, "a.eu1") == "connected" && relay_a.has_tunnel()
    })
    .await;
    // Another tunnel took the home's name, the relay says: the home asks
    // for a fresh token, which says whether this machine is still the one
    // that is linked, and comes back with it.
    let (calls, hellos) = (
        remote_link.token_calls.load(Ordering::SeqCst),
        relay_a.hellos.load(Ordering::SeqCst),
    );
    relay_a.refuse_next(tunnel_proto::RefusedReason::Replaced, None);
    relay_a.restart(&remote_link).await;
    until(core, "a fresh token after the relay's refusal", || {
        remote_link.token_calls.load(Ordering::SeqCst) > calls
    })
    .await;
    until(core, "the tunnel with the fresh token", || {
        relay_a.hellos.load(Ordering::SeqCst) >= hellos + 2
            && relay_state(core, "a.eu1") == "connected"
            && relay_a.has_tunnel()
    })
    .await;

    // --- a relay that presents another key than the account service named
    // fails in the handshake: it gets neither the home's hello nor a token,
    // and the home asks for the list of relays again
    let tokens = relay_a.tokens.load(Ordering::SeqCst);
    let hellos_before_other = relay_a.hellos.load(Ordering::SeqCst);
    relay_a.other_key.store(true, Ordering::SeqCst);
    relay_a.restart(&remote_link).await;
    until(core, "the other key to be noticed", || {
        relay_reason(core, "a.eu1") == "other_key"
    })
    .await;
    assert_eq!(relay_state(core, "a.eu1"), "waiting");
    assert_eq!(state(core)["state"], "connected");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(relay_a.tokens.load(Ordering::SeqCst), tokens);
    assert_eq!(
        relay_a.hellos.load(Ordering::SeqCst),
        hellos_before_other,
        "no hello"
    );
    relay_a.other_key.store(false, Ordering::SeqCst);
    relay_a.restart(&remote_link).await;
    until(core, "the tunnel to the relay with the named key", || {
        relay_state(core, "a.eu1") == "connected" && relay_a.has_tunnel()
    })
    .await;

    // --- a relay that names another keep-alive interval each time: the
    // home opens the tunnel once more at once, and after that no faster
    // than a tunnel that is lost
    relay_a.flapping.store(true, Ordering::SeqCst);
    relay_a.restart(&remote_link).await;
    let hellos = relay_a.hellos.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let opened = relay_a.hellos.load(Ordering::SeqCst) - hellos;
    assert!(
        (2..=16).contains(&opened),
        "{opened} tunnels opened in two seconds"
    );
    assert_eq!(state(core)["state"], "connected");
    relay_a.flapping.store(false, Ordering::SeqCst);
    until(core, "the tunnel once the relay names one interval", || {
        relay_state(core, "a.eu1") == "connected" && relay_a.has_tunnel()
    })
    .await;

    // --- what a relay tells the home: the month's traffic near fair use
    relay_b.tell(Message::Notice(tunnel_proto::Notice {
        kind: tunnel_proto::NoticeKind::FairUseNear,
        used_bytes: Some(41_000_000_000),
        limit_bytes: Some(50_000_000_000),
    }));
    until(core, "the relay's notice", || {
        state(core)["notices"] == json!(["fair_use_near"])
    })
    .await;
    assert_eq!(state(core)["data"]["used_bytes"], 41_000_000_000u64);

    // --- a relay that says it is going down: the home lets the tunnel's
    // connections finish and opens a new one
    let before = relay_b.hellos.load(Ordering::SeqCst);
    relay_b.tell(Message::Goaway(tunnel_proto::Goaway {
        reason: tunnel_proto::GoawayReason::Maintenance,
        reconnect_to: None,
        within_s: Some(1),
    }));
    until(core, "the relay's leave to be seen", || {
        relay_state(core, "b.eu1") == "leaving"
    })
    .await;
    assert_eq!(state(core)["state"], "connected");
    until(core, "a new tunnel to the relay that left", || {
        relay_state(core, "b.eu1") == "connected" && relay_b.hellos.load(Ordering::SeqCst) > before
    })
    .await;

    // --- the link turned off and on
    let r = direct(
        core,
        "PATCH",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", amy)],
        Some(json!({ "on": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["state"], "off");
    assert_eq!(r.json()["linked"], true);
    assert_eq!(r.json()["on"], false);
    let r = direct(
        core,
        "PATCH",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", amy)],
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    until(core, "the home to be connected again", || {
        state(core)["state"] == "connected"
    })
    .await;

    // --- the licence ends: the tunnels rest, and the home goes on
    remote_link.ended.store(true, Ordering::SeqCst);
    until(core, "the licence to be seen as ended", || {
        link.looked();
        state(core)["state"] == "ended"
    })
    .await;
    let ended = state(core);
    assert_eq!(ended["linked"], true);
    assert_eq!(ended["licence"]["state"], "ended");
    assert_eq!(ended["licence"]["features"], json!([]));
    assert_eq!(ended["relays"], json!([]));
    let r = direct(
        core,
        "GET",
        "/api/v1/system",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["licence"]["state"], "ended");
    assert_eq!(r.json()["licence"]["features"], json!([]));
    // While the licence has ended the home asks once a day (every four
    // seconds here) and when someone looks, whatever token it still holds:
    // never one call after the other. The looks of the wait above that came
    // inside the minute (a second here) are answered by one call when it is
    // over, and the daily one follows that.
    let calls = remote_link.token_calls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let asked = remote_link.token_calls.load(Ordering::SeqCst) - calls;
    assert!(asked <= 2, "{asked} calls of POST /tokens in five seconds");
    assert_eq!(state(core)["state"], "ended");
    // ... and comes back when someone has paid and looks.
    remote_link.ended.store(false, Ordering::SeqCst);
    until(core, "the licence to be back", || {
        link.looked();
        state(core)["state"] == "connected"
    })
    .await;
    assert_eq!(
        remote_link.acme_orders.load(Ordering::SeqCst),
        1,
        "the certificate was kept"
    );

    // --- the state was pushed over the event connection's bus as it changed
    let mut pushed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if matches!(event.topic, Topic::RemoteLink) {
            pushed.push(event.data["state"].as_str().unwrap_or_default().to_owned());
        }
    }
    for state in [
        "linking",
        "connecting",
        "certificate",
        "connected",
        "off",
        "ended",
    ] {
        assert!(pushed.iter().any(|s| s == state), "{state} in {pushed:?}");
    }

    // --- the home leaves its account
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/leave",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        r.json(),
        json!({ "state": "off", "linked": false, "on": true, "post_quantum_only": false, "paired_apps_only": false })
    );
    assert_eq!(remote_link.unlinked.load(Ordering::SeqCst), 1);
    // Its keys are erased; the installation's id stays.
    let mut written = kept(core).await;
    for _ in 0..200 {
        if !written.1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        written = kept(core).await;
    }
    assert!(!written.1, "the keys are erased");
    let left = written.0.unwrap();
    assert_eq!(left["linked"], false);
    assert_eq!(left["installation"], INSTALLATION);
    let r = direct(core, "GET", "/api/v1/system", "192.168.1.20", &[], None).await;
    assert_eq!(r.json()["licence"], json!({ "features": [], "state": "none" }));

    // --- linked again: a new hub key, and the installation's id tells the
    // account pages which home it is
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", amy)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let again = lock(&remote_link.hub).clone().unwrap();
    assert_ne!(again, hub, "a new hub key");
    assert_eq!(
        lock(&remote_link.introduced).last().unwrap().as_deref(),
        Some(INSTALLATION)
    );
    until(core, "the home to be connected once more", || {
        state(core)["state"] == "connected"
    })
    .await;
    assert_eq!(
        remote_link.acme_orders.load(Ordering::SeqCst),
        2,
        "a new certificate for the new link"
    );

    // --- removed at the account pages: the account service no longer knows
    // the key, and the home is linked no more
    remote_link.removed.store(true, Ordering::SeqCst);
    until(core, "the home to learn that it was removed", || {
        link.looked();
        state(core)["state"] == "off"
    })
    .await;
    assert_eq!(
        state(core),
        json!({ "state": "off", "linked": false, "on": true, "reason": "removed", "post_quantum_only": false, "paired_apps_only": false })
    );
    // Nothing of this ever stopped the home.
    let r = direct(core, "GET", "/api/v1/health", "192.168.1.20", &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

/// What the Remote Link page does when it opens and when its tab is shown again:
/// it reads the state, which is a look.
async fn look(core: &Arc<Core>, cookie: &str) -> Json {
    let r = direct(
        core,
        "GET",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    r.json()
}

/// A look that comes less than a minute after the last call is not lost,
/// whether the home can connect or not. The minute is three seconds here
/// and the daily renewal an hour away, so every call the test counts is a
/// look's. Connected with a fresh token, ten looks inside the minute lead
/// to one call when the minute is over, and nobody looking to none. A
/// person who ended the licence at the account pages and came back to the
/// page inside the minute looks once: the home asks when the minute is
/// over and learns that the licence has ended, and the page that listens
/// is told, with no further look. With the licence ended, ten looks inside
/// the minute lead to one call, and nobody looking to none. A person who paid
/// again and came back to the page inside the minute looks once: the home
/// asks when the minute is over and connects, and the page is told the
/// same way.
#[tokio::test]
async fn a_look_inside_the_minute_is_answered_when_the_minute_is_over() {
    PORTS.set(19560);
    let minute = Duration::from_secs(3);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let home = home_with(homesm_remote_link::Timing {
        renew_every: Duration::from_secs(3600),
        ask_again: minute,
        reconnect_first: Duration::from_millis(200),
        reconnect_max: Duration::from_secs(1),
        told_after: Duration::from_secs(3600),
    })
    .await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy_session = session(core, &amy);
    let cookie = format!("{COOKIE}={amy_session}");
    let cookie = cookie.as_str();
    super::start(core, crate::app(core.clone())).await;
    // Calls of `POST /tokens` and of `GET /services` so far.
    let tokens = || remote_link.token_calls.load(Ordering::SeqCst);
    let services = || remote_link.service_calls.load(Ordering::SeqCst);

    // --- linked and connected. The first token came with the link: the
    // account service was not asked for one, and nobody looking leaves it so.
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;
    assert_eq!(tokens(), 0);
    let learnt = services();

    // --- connected, with a fresh token: the first look asks at once, for
    // the token and the services. Ten looks inside the minute after it:
    // the next call is made no sooner than a minute after the last one,
    // and it is a look's, for the home's services too.
    let before = Instant::now();
    look(core, cookie).await;
    until(core, "the call for the first look", || {
        (tokens(), services()) == (1, learnt + 1)
    })
    .await;
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "connected");
    }
    until(core, "the call the looks waited for", || tokens() == 2).await;
    assert!(
        before.elapsed() >= minute,
        "asked {:?} after the call before",
        before.elapsed()
    );
    // Nobody looks: nothing more is asked.
    tokio::time::sleep(minute + Duration::from_secs(1)).await;
    assert_eq!(
        (tokens(), services()),
        (2, learnt + 2),
        "one call for ten looks at a home that is connected, and none with nobody looking"
    );
    assert_eq!(state(core)["state"], "connected");

    // --- the person ends the licence at the account pages. The page is
    // open and listens; it read the state when it was shown (a look: the
    // minute is over, the call is made at once and the home is still
    // connected), and reads it once more when the person comes back from
    // the account pages, inside the minute.
    let mut page = event_connection(core, &amy_session).await;
    page.send(WsMessage::Text(
        json!({ "op": "sub", "topics": ["remote_link"] })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let shown = next_json(&mut page).await;
    assert_eq!(
        (&shown["type"], &shown["data"]["state"]),
        (&json!("state"), &json!("connected")),
        "{shown}"
    );
    let before = Instant::now();
    look(core, cookie).await;
    until(core, "the call for the look", || {
        (tokens(), services()) == (3, learnt + 3)
    })
    .await;
    remote_link.ended.store(true, Ordering::SeqCst);
    assert_eq!(look(core, cookie).await["state"], "connected");
    // The home asks when the minute is over, no sooner, and learns that
    // the licence has ended. Nobody looks again and the page reads
    // nothing: it is told.
    let mut heard = Vec::new();
    while heard.last().map(String::as_str) != Some("ended") {
        let pushed = next_json(&mut page).await;
        if pushed["topic"] != "remote_link" {
            continue;
        }
        assert_eq!(pushed["type"], "changed", "{pushed}");
        if pushed["data"]["state"] == "ended" {
            assert_eq!(pushed["data"]["licence"]["state"], "ended", "{pushed}");
            assert_eq!(pushed["data"]["relays"], json!([]), "{pushed}");
        }
        heard.push(pushed["data"]["state"].as_str().unwrap_or_default().to_owned());
    }
    assert!(
        before.elapsed() >= minute,
        "ended {:?} after the call before",
        before.elapsed()
    );
    assert!(
        heard[..heard.len() - 1].iter().all(|state| state == "connected"),
        "the page was told of {heard:?}"
    );
    assert_eq!(tokens(), 4, "one call for the look inside the minute");
    assert_eq!(state(core)["state"], "ended");

    // --- the licence has ended. Ten looks inside the minute after that
    // call lead to one call when the minute is over; nobody looking, to
    // none.
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    until(core, "the call the looks waited for", || tokens() == 5).await;
    tokio::time::sleep(minute + Duration::from_secs(1)).await;
    assert_eq!(
        (tokens(), services()),
        (5, learnt + 5),
        "one call for ten looks, and none with nobody looking"
    );
    assert_eq!(state(core)["state"], "ended");

    // --- the person pays again. The page still listens; the person comes
    // back to its tab (a look: the minute is over, the call is made at
    // once and says ended), pays at the account pages, and comes back
    // once more, inside the minute.
    let before = Instant::now();
    look(core, cookie).await;
    until(core, "the call for the look", || {
        (tokens(), services()) == (6, learnt + 6)
    })
    .await;
    remote_link.ended.store(false, Ordering::SeqCst);
    assert_eq!(look(core, cookie).await["state"], "ended");
    // The home asks when the minute is over, no sooner, and connects.
    // Nobody looks again and the page reads nothing: it is told, state by
    // state.
    let mut heard = Vec::new();
    while heard.last().map(String::as_str) != Some("connected") {
        let pushed = next_json(&mut page).await;
        if pushed["topic"] != "remote_link" {
            continue;
        }
        assert_eq!(pushed["type"], "changed", "{pushed}");
        if pushed["data"]["state"] == "connected" {
            assert_eq!(pushed["data"]["licence"]["state"], "active", "{pushed}");
            assert_eq!(pushed["data"]["address"], format!("https://{HOST}"));
        }
        heard.push(pushed["data"]["state"].as_str().unwrap_or_default().to_owned());
    }
    assert!(
        before.elapsed() >= minute,
        "connected {:?} after the call before",
        before.elapsed()
    );
    assert!(
        heard.iter().any(|state| state == "connecting"),
        "the page was told of {heard:?}"
    );
    assert_eq!(state(core)["state"], "connected");
    // One call brought it, a look's, and nothing follows it.
    tokio::time::sleep(minute + Duration::from_secs(1)).await;
    assert_eq!(
        (tokens(), services()),
        (7, learnt + 7),
        "one call when the minute was over"
    );
    assert_eq!(
        remote_link.acme_orders.load(Ordering::SeqCst),
        1,
        "the certificate was kept"
    );
}

/// No look brings a call before a wait the account service named. The
/// minute is one second here, the wait the service names is three, and the
/// daily renewal is an hour away, so every call the test counts is a
/// look's. The licence has ended and the service is busy: it answers a
/// look's call for a token with 429 and a wait, and the home does not ask
/// for its services after it. Looks inside the minute, and looks after it
/// and inside the wait, bring nothing: the one call at the end of the wait
/// is answered 503 with a wait again, and again the services are not asked
/// for; the call at the end of that wait is answered, and asks for both. A
/// wait the service names for the home's services is kept in the same way.
/// At a home that cannot connect, ten looks inside the minute and three
/// after it lead to one call when the wait is over. At one that is
/// connected, ten looks inside the minute and none after it lead to that
/// one call: the looks inside the minute are kept through the wait. In
/// both, nobody looking leads to none after it. Once the service's answer
/// names no wait, a look after the minute asks at once and a look inside
/// it is answered when the minute is over, as before.
///
/// The stand-in notes when each call for a token and for the services
/// arrived and whether its answer named a wait, and the test holds every
/// call of either kind against every such answer before it: none comes
/// sooner than the wait. Each time is a least time: the home counts a wait
/// from the answer that named it, which it has after the stand-in had the
/// call.
#[tokio::test]
async fn a_look_brings_no_call_before_a_wait_the_account_service_named() {
    PORTS.set(19563);
    let minute = Duration::from_secs(1);
    let wait = Duration::from_secs(3);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let home = home_with(homesm_remote_link::Timing {
        renew_every: Duration::from_secs(3600),
        ask_again: minute,
        reconnect_first: Duration::from_millis(200),
        reconnect_max: Duration::from_secs(1),
        told_after: Duration::from_secs(3600),
    })
    .await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy_session = session(core, &amy);
    let cookie = format!("{COOKIE}={amy_session}");
    let cookie = cookie.as_str();
    super::start(core, crate::app(core.clone())).await;
    // Calls of `POST /tokens` and of `GET /services` so far, as a pair.
    let asked = || {
        (
            remote_link.token_calls.load(Ordering::SeqCst),
            remote_link.service_calls.load(Ordering::SeqCst),
        )
    };
    // No call for a token or for the services came sooner than the wait
    // after an answer that named it.
    let waited = |what: &str| {
        let calls = lock(&remote_link.asked).clone();
        for (i, (named_at, named_by, named)) in calls.iter().enumerate() {
            if !named {
                continue;
            }
            for (at, call, _) in &calls[i + 1..] {
                let after = at.duration_since(*named_at);
                assert!(
                    after >= wait,
                    "{what}: a call for the {call} came {after:?} after the answer to a call for \
                     the {named_by} that named a wait of {wait:?}"
                );
            }
        }
    };
    // What a busy service answers: 429 or 503, with a wait or without.
    let refusal = |code: ErrorCode, wait: Option<Duration>| {
        let error = proto_api::Error::new(code, "busy");
        Some(match wait {
            Some(wait) => error.retry_after(wait.as_secs()),
            None => error,
        })
    };

    // --- linked and connected; then the licence ends. The first look asks
    // at once, for the token and the services, and the answer to the first
    // (410) names no wait.
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;
    let (tokens, services) = asked();
    assert_eq!(tokens, 0);
    remote_link.ended.store(true, Ordering::SeqCst);
    look(core, cookie).await;
    until(core, "the licence to be seen as ended", || {
        state(core)["state"] == "ended" && asked() == (1, services + 1)
    })
    .await;

    // --- the service is busy, and says so to the call for a token. The
    // minute is over and no wait is named yet, so a look asks at once: the
    // second call for a token, answered 429 with a wait of three seconds.
    // The home's services are not asked for after it: that call would come
    // inside the wait.
    *lock(&remote_link.busy) = refusal(ErrorCode::TooManyRequests, Some(wait));
    tokio::time::sleep(minute + Duration::from_millis(200)).await;
    look(core, cookie).await;
    until(core, "the call that is answered with a wait", || asked().0 == 2).await;
    // The next answer is 503 with the same wait.
    *lock(&remote_link.busy) = refusal(ErrorCode::ServiceUnavailable, Some(wait));
    // Ten looks inside the minute, which without a wait would be answered
    // when the minute is over, and three after the minute and inside the
    // wait, the first of which would ask at once: none of them asks.
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(
        asked(),
        (2, services + 1),
        "no call for the services after a token's answer that named a wait, and none for looks inside the minute"
    );
    for _ in 0..3 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    // The one call for all of them comes when the wait is over. Its answer
    // names a wait again, so the services are still not asked for, and the
    // looks stay kept.
    until(core, "the call at the end of the first wait", || asked().0 == 3).await;
    waited("the call at the end of the first wait");
    // The service answers again; the licence has still ended (410, no
    // wait). Nobody looks any more: the call at the end of the second wait
    // is the one the looks waited for, and asks for both.
    *lock(&remote_link.busy) = None;
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(
        asked(),
        (3, services + 1),
        "no call inside the second wait, for the token or the services"
    );
    until(core, "the call the looks waited for", || {
        asked() == (4, services + 2)
    })
    .await;
    waited("the call the looks waited for");
    // One call answered them: nothing follows it with nobody looking.
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(asked(), (4, services + 2), "one call for all the looks");

    // --- the service is busy when it is asked for the home's services.
    // The minute is over and no wait stands, so a look asks at once: the
    // token's answer is 410, and the call for the services is answered 503
    // with a wait of three seconds. The call is made, so no look is kept.
    *lock(&remote_link.services_busy) = refusal(ErrorCode::ServiceUnavailable, Some(wait));
    look(core, cookie).await;
    until(core, "the call whose services are answered with a wait", || {
        asked() == (5, services + 3)
    })
    .await;
    *lock(&remote_link.services_busy) = None;
    // Ten looks inside the minute at a home that cannot connect, and three
    // after the minute and inside the wait: one call for all of them, for
    // the token and the services, when the wait is over.
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(
        asked(),
        (5, services + 3),
        "no call when the minute was over: the wait stands"
    );
    for _ in 0..3 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    until(
        core,
        "the call the looks waited for, the services' wait over",
        || asked() == (6, services + 4),
    )
    .await;
    waited("looks while a wait named for the services stands");
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(asked(), (6, services + 4), "one call for all the looks");

    // --- the service is still busy and names no wait any more. A look
    // after the minute asks at once, for the token and the services, as
    // before.
    *lock(&remote_link.busy) = refusal(ErrorCode::ServiceUnavailable, None);
    let before = Instant::now();
    look(core, cookie).await;
    until(core, "the call a look after the minute makes at once", || {
        asked() == (7, services + 5)
    })
    .await;
    // Ten looks inside the minute after it are answered when the minute is
    // over, as before: for the token and the services, no sooner than a
    // minute after the call before.
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "ended");
    }
    until(core, "the call the looks waited for, no wait named", || {
        asked() == (8, services + 6)
    })
    .await;
    assert!(
        before.elapsed() >= minute,
        "asked {:?} after the call before",
        before.elapsed()
    );

    // --- the service answers again and the licence is paid: a look, and
    // the home connects.
    *lock(&remote_link.busy) = None;
    remote_link.ended.store(false, Ordering::SeqCst);
    look(core, cookie).await;
    until(core, "the home to be connected again", || {
        state(core)["state"] == "connected"
    })
    .await;

    // --- a wait named for the home's services, at a home that is
    // connected with a fresh token, whose renewal is an hour away. A look
    // after the minute asks at once: the token comes, and the call for the
    // services is answered 429 with a wait of three seconds.
    *lock(&remote_link.services_busy) = refusal(ErrorCode::TooManyRequests, Some(wait));
    tokio::time::sleep(minute + Duration::from_millis(200)).await;
    let (tokens, services) = asked();
    look(core, cookie).await;
    until(core, "the call whose services are answered with a wait", || {
        asked() == (tokens + 1, services + 1)
    })
    .await;
    // Ten looks inside the minute, which without a wait would be answered
    // when the minute is over, and none after it: they are kept through
    // the wait, and the one call for them comes when it is over, for the
    // token and the services.
    for _ in 0..10 {
        assert_eq!(look(core, cookie).await["state"], "connected");
    }
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(
        asked(),
        (tokens + 1, services + 1),
        "no call when the minute was over at a home that is connected: the wait stands"
    );
    until(
        core,
        "the call the looks waited for at a home that is connected",
        || asked() == (tokens + 2, services + 2),
    )
    .await;
    waited("looks at a home that is connected");
    // One call answered them: nothing follows it with nobody looking.
    tokio::time::sleep(minute + Duration::from_millis(500)).await;
    assert_eq!(
        asked(),
        (tokens + 2, services + 2),
        "one call for all the looks at a home that is connected"
    );
    assert_eq!(state(core)["state"], "connected");
}

/// A request's body through the relay may take as long as it needs while
/// it arrives, and is given up once it has stopped.
#[tokio::test]
async fn a_body_that_stops_arriving_is_given_up() {
    use std::convert::Infallible;

    use futures_util::stream;
    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use crate::serving::Paced;
    let idle = Duration::from_millis(300);
    let part = |text: &'static str| Ok::<_, Infallible>(Frame::data(Bytes::from_static(text.as_bytes())));

    // A body that arrives whole.
    let mut body = Paced::new(Full::new(Bytes::from_static(b"all of it")), idle);
    let frame = body.frame().await.unwrap().unwrap();
    assert_eq!(frame.into_data().unwrap(), "all of it");
    assert!(body.frame().await.is_none());

    // Parts that keep arriving, each within the wait, however long the whole takes.
    let slow = stream::unfold(0u8, move |n| async move {
        if n == 8 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        Some((part("x"), n + 1))
    });
    let started = Instant::now();
    let mut body = Paced::new(StreamBody::new(Box::pin(slow)), idle);
    let mut parts = 0;
    while let Some(frame) = body.frame().await {
        frame.unwrap();
        parts += 1;
    }
    assert_eq!(parts, 8);
    assert!(started.elapsed() >= idle, "the whole took longer than the wait");

    // A first part, and nothing after it.
    let stopped = stream::iter([part("a part")]).chain(stream::pending());
    let started = Instant::now();
    let mut body = Paced::new(StreamBody::new(Box::pin(stopped)), idle);
    assert!(body.frame().await.unwrap().is_ok());
    assert!(body.frame().await.unwrap().is_err());
    assert!(started.elapsed() >= idle);
}

/// The head of the next answer on a connection that sends bytes of its own,
/// up to its empty line.
async fn head_of(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let read = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut byte))
            .await
            .expect("an answer within ten seconds")
            .unwrap();
        assert_eq!(
            read,
            1,
            "the connection ended after {:?}",
            String::from_utf8_lossy(&head)
        );
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

/// The lines of an answer's head that are the header for crawlers.
fn robots_lines(head: &str) -> Vec<&str> {
    head.lines()
        .filter(|line| {
            line.split(':')
                .next()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case("x-robots-tag"))
        })
        .collect()
}

/// Bytes that are no request, and a request with more headers than a head
/// may have: neither reaches the router.
const NO_REQUEST: &[u8] = b"this is no request\r\n\r\n";

fn too_many_headers() -> String {
    let mut request = format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n");
    for n in 0..120 {
        request.push_str(&format!("x-h{n}: v\r\n"));
    }
    request + "\r\n"
}

/// A connection of this machine: the visitor's end, the home's end and the
/// visitor's address.
async fn connection() -> (tokio::net::TcpStream, tokio::net::TcpStream, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (visitor, accepted) = tokio::join!(tokio::net::TcpStream::connect(address), listener.accept());
    let (io, remote) = accepted.unwrap();
    (visitor.unwrap(), io, remote)
}

/// What a connection sends that is no request never reaches the router: the
/// HTTP library answers it by itself. On a visitor's connection that answer
/// carries the header that keeps crawlers out when it answers what the
/// connection sent first, once: bytes that are no request, a head of too
/// many headers. What is no request behind a request that was answered is
/// answered bare.
#[tokio::test]
async fn the_http_librarys_own_answers_to_a_visitor_keep_crawlers_out() {
    /// A visitor's connection as the link hands it to the core: the
    /// visitor's end.
    async fn connect(core: &Arc<Core>) -> tokio::net::TcpStream {
        let (visitor, io, remote) = connection().await;
        tokio::spawn(super::serve(
            core.clone(),
            crate::app(core.clone()),
            homesm_remote_link::Visitor {
                io: Box::new(io),
                remote,
                post_quantum: true,
                link: None,
            },
        ));
        visitor
    }
    let home = home().await;
    let core = &home.core;
    let robots = format!("x-robots-tag: {ROBOTS_TAG}");

    // The HTTP library by itself, without what the core puts around a
    // visitor's connection, answers what is no request without the header:
    // this is what the core adds it to.
    let (mut visitor, io, _) = connection().await;
    tokio::spawn(async move {
        let service = hyper::service::service_fn(|_: hyper::Request<hyper::body::Incoming>| async {
            Ok::<_, std::convert::Infallible>(hyper::Response::new(Full::new(Bytes::new())))
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(hyper_util::rt::TokioIo::new(io), service)
            .await;
    });
    visitor.write_all(NO_REQUEST).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{head}");
    assert!(robots_lines(&head).is_empty(), "{head}");

    // Bytes that are no request: 400, and the connection is closed.
    let mut visitor = connect(core).await;
    visitor.write_all(NO_REQUEST).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{head}");
    assert_eq!(robots_lines(&head), [robots.as_str()], "{head}");
    let mut rest = Vec::new();
    let _ = visitor.read_to_end(&mut rest).await;
    assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&rest));

    // More headers than a head may have: 431.
    let mut visitor = connect(core).await;
    visitor.write_all(too_many_headers().as_bytes()).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(
        head.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "{head}"
    );
    assert_eq!(robots_lines(&head), [robots.as_str()], "{head}");

    // A request the router answers, with the header once, and behind it on
    // the same connection what is no request: once a request has reached
    // the router nothing is added to what leaves, so this answer is bare.
    let mut visitor = connect(core).await;
    visitor
        .write_all(format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert_eq!(robots_lines(&head), [robots.as_str()], "{head}");
    let mut body = vec![0u8; ROBOTS_TXT.len()];
    visitor.read_exact(&mut body).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&body), ROBOTS_TXT);
    visitor.write_all(NO_REQUEST).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{head}");
    assert!(robots_lines(&head).is_empty(), "{head}");
}

/// An answer's body is never taken for an answer of the HTTP library's own.
/// A body of known length whose one piece leaves after the head and reads
/// like the library's bare answer arrives as it was written, byte for byte,
/// and the answer to the next request stands right behind it: nothing is
/// added once a request has reached the service, so whoever chose a body's
/// bytes cannot move where an answer ends.
#[tokio::test]
async fn a_body_that_reads_like_the_librarys_own_answer_arrives_unchanged() {
    const PIECE: &[u8] = b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
    let home = home().await;
    // Every request is answered with the head at once and the body's one
    // piece 200 ms later, so that the piece is written by itself.
    let app = Router::new().fallback(|| async {
        let piece = futures_util::stream::once(async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok::<_, std::convert::Infallible>(Bytes::from_static(PIECE))
        });
        let mut answer = Response::new(Body::from_stream(piece));
        answer
            .headers_mut()
            .insert(header::CONTENT_LENGTH, PIECE.len().into());
        answer
    });
    let (mut visitor, io, remote) = connection().await;
    tokio::spawn(super::serve(
        home.core.clone(),
        app,
        homesm_remote_link::Visitor {
            io: Box::new(io),
            remote,
            post_quantum: true,
            link: None,
        },
    ));
    for _ in 0..2 {
        visitor
            .write_all(format!("GET / HTTP/1.1\r\nhost: {HOST}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let head = head_of(&mut visitor).await;
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(
            head.contains(&format!("content-length: {}\r\n", PIECE.len())),
            "{head}"
        );
        let mut body = vec![0u8; PIECE.len()];
        visitor.read_exact(&mut body).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&body), String::from_utf8_lossy(PIECE));
    }
    // Nothing stands behind the second answer.
    visitor.shutdown().await.unwrap();
    let mut rest = Vec::new();
    visitor.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&rest));
}

/// A visitor's request whose body stops arriving is given up by the
/// relay's own body wrapper and answered by the core's own handler as on
/// the home's listeners: `408 body_stopped` in the API's error shape, not
/// before the time without a part, and the connection is closed after the
/// answer. A webhook's address reads its body before any sign-in, so
/// anyone on the internet can send it one that stops.
#[tokio::test]
async fn a_visitors_body_that_stops_is_answered_body_stopped() {
    let idle = Duration::from_millis(300);
    let home = home().await;
    let (mut visitor, io, remote) = connection().await;
    tokio::spawn(super::serve_with(
        home.core.clone(),
        crate::app(home.core.clone()),
        homesm_remote_link::Visitor {
            io: Box::new(io),
            remote,
            post_quantum: true,
            link: None,
        },
        idle,
    ));
    let sent = Instant::now();
    visitor
        .write_all(
            format!(
                "POST /api/v1/webhooks/w_relayed_0123456789ab HTTP/1.1\r\nhost: {HOST}\r\n\
                 content-type: application/json\r\ncontent-length: 40\r\n\r\n{{\"a"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let head = head_of(&mut visitor).await;
    assert!(sent.elapsed() >= idle, "answered after {:?}", sent.elapsed());
    assert!(head.starts_with("HTTP/1.1 408 Request Timeout\r\n"), "{head}");
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(5), visitor.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "the connection is closed after the answer");
    let answer: Json = serde_json::from_slice(&rest).unwrap_or(Json::Null);
    assert_eq!(answer["error"]["code"], "body_stopped", "{answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("the request's body stopped arriving")),
        "{answer}"
    );
}

/// The same as a visitor's connection really arrives: through a relay and
/// the tunnel, decrypted by the link, with the home linked and holding its
/// certificate.
#[tokio::test]
async fn the_http_librarys_own_answers_through_the_relay_keep_crawlers_out() {
    PORTS.set(19530);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let relay = &remote_link.relays[0];
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = format!("{COOKIE}={}", session(core, &amy));
    super::start(core, crate::app(core.clone())).await;
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;
    let robots = format!("x-robots-tag: {ROBOTS_TAG}");

    for (sent, status) in [
        (NO_REQUEST.to_vec(), "HTTP/1.1 400 Bad Request\r\n"),
        (
            too_many_headers().into_bytes(),
            "HTTP/1.1 431 Request Header Fields Too Large\r\n",
        ),
    ] {
        let mut visitor = visit_tls(&remote_link, relay, "203.0.113.9:40001").await.unwrap();
        visitor.write_all(&sent).await.unwrap();
        let head = head_of(&mut visitor).await;
        assert!(head.starts_with(status), "{head}");
        assert_eq!(robots_lines(&head), [robots.as_str()], "{head}");
    }
    // A request the router answers on such a connection carries it once.
    let mut visitor = visit_tls(&remote_link, relay, "203.0.113.9:40002").await.unwrap();
    visitor
        .write_all(format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert_eq!(robots_lines(&head), [robots.as_str()], "{head}");
}

/// Until the home holds a certificate a visitor's handshake is refused, and
/// a certificate authority's check is answered only while an order is open.
#[tokio::test]
async fn a_visitor_is_refused_until_the_certificate_is_there() {
    use homesm_remote_link::visitor::{Gate, Tls, start};
    let host = "k7f2q9.mybrand.example";
    let tls = Arc::new(Tls::default());
    tls.set_host(Some(host.into()));
    let gate = Arc::new(Gate::new(tls.clone()));
    let provider = homesm_tls::Link::Outside.provider();

    // A visitor's or an authority's handshake against the gate: the
    // certificate that was shown, or the error.
    let handshake_as = |alpn: &'static [u8], line: &'static str| {
        let (gate, provider) = (gate.clone(), provider.clone());
        async move {
            let (mut relay, home) = tokio::io::duplex(64 * 1024);
            let served = tokio::spawn(async move { start(home, &gate).await });
            let line = tunnel_proto::encode(&Message::Stream(tunnel_proto::Stream {
                remote: "203.0.113.9:44000".into(),
                sni: line.into(),
            }))
            .unwrap();
            relay.write_all(&line).await.unwrap();
            let shown = Arc::new(Shown::default());
            let mut config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(shown.clone())
                .with_no_client_auth();
            config.alpn_protocols = vec![alpn.to_vec()];
            let name = ServerName::try_from(host).unwrap();
            let connected = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(name, relay)
                .await;
            let agreed = connected
                .as_ref()
                .ok()
                .and_then(|tls| tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec));
            drop(connected);
            let served = served.await.unwrap();
            let certificate = shown.certificate.lock().unwrap().clone();
            (served, agreed, certificate)
        }
    };
    let handshake = |alpn: &'static [u8]| handshake_as(alpn, host);

    // No certificate yet: a visitor is refused, and so is a check while no order is open.
    let (served, agreed, _) = handshake(b"http/1.1").await;
    assert!(served.is_err() && agreed.is_none());
    let (served, agreed, _) = handshake(b"acme-tls/1").await;
    assert!(served.is_err() && agreed.is_none());

    // An order is open: the check is answered with the challenge's
    // certificate, and a visitor is still refused and never shown it.
    let digest = [7u8; 32];
    tls.set_challenge(host, &digest).unwrap();
    let (served, agreed, certificate) = handshake(b"acme-tls/1").await;
    assert_eq!(
        served.as_ref().map(Option::is_some),
        Ok(false),
        "the handshake is the whole answer"
    );
    assert_eq!(agreed.as_deref(), Some(b"acme-tls/1".as_slice()));
    let certificate = certificate.unwrap();
    let at = certificate
        .windows(ACME_IDENTIFIER.len())
        .position(|w| w == ACME_IDENTIFIER)
        .expect("the acmeIdentifier extension");
    assert!(certificate[at..].windows(32).any(|w| w == digest));
    let (served, agreed, certificate) = handshake(b"http/1.1").await;
    assert!(served.is_err() && agreed.is_none() && certificate.is_none());
    // A stream whose line names another host than the handshake asks for is
    // not answered, whatever the home holds for its own name.
    let (served, agreed, certificate) = handshake_as(b"acme-tls/1", "m3x8p2.mybrand.example").await;
    assert!(served.is_err() && agreed.is_none() && certificate.is_none());

    // The order is over: no answer to a check any more.
    tls.clear_challenge();
    let (served, agreed, _) = handshake(b"acme-tls/1").await;
    assert!(served.is_err() && agreed.is_none());
}

// ------------------------------------------- an assistant from anywhere

/// The verifier of RFC 7636's example and its `S256` challenge.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// What Claude's own servers call themselves: a name the list of crawlers
/// carries.
const CLAUDE_USER: &str = "Claude-User/1.0";
const REDIRECT: &str = "https://app.example/cb";
const ROBOTS_TAG: &str = "noindex, nofollow, noarchive, nosnippet, noimageindex";

fn form_body(fields: &[(&str, &str)]) -> (&'static str, String) {
    let body = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", homesm_modkit::https::encode_component(v)))
        .collect::<Vec<_>>()
        .join("&");
    ("application/x-www-form-urlencoded", body)
}

/// A request of the newest MCP revision: its headers beside the token's,
/// and its body.
fn mcp_request(method: &str) -> (Vec<(&'static str, String)>, Json) {
    let headers = vec![
        ("mcp-protocol-version", crate::mcp::MODERN.to_owned()),
        ("mcp-method", method.to_owned()),
    ];
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": method,
        "params": { "_meta": {
            "io.modelcontextprotocol/protocolVersion": crate::mcp::MODERN,
            "io.modelcontextprotocol/clientCapabilities": {},
        } },
    });
    (headers, body)
}

impl Visitor {
    /// `tools/list` at the MCP endpoint with a token, as an assistant's own
    /// servers send it.
    async fn tools(&mut self, token: &str) -> Answered {
        self.tools_as("Bearer", token).await
    }

    /// The same, with the scheme's name written as `scheme`.
    async fn tools_as(&mut self, scheme: &str, token: &str) -> Answered {
        let (extra, body) = mcp_request("tools/list");
        let bearer = format!("{scheme} {token}");
        let mut headers = vec![("authorization", bearer.as_str()), ("user-agent", CLAUDE_USER)];
        headers.extend(extra.iter().map(|(k, v)| (*k, v.as_str())));
        self.ask("POST", "/mcp/v1", &headers, Some(body)).await
    }

    /// The page that asks, answered by a signed-in person: the parameters of
    /// the redirect address the browser is sent to.
    async fn allow(
        &mut self,
        cookie: &str,
        client: &str,
        resource: &str,
    ) -> std::collections::HashMap<String, String> {
        let request = json!({
            "response_type": "code", "client_id": client, "redirect_uri": REDIRECT,
            "code_challenge": CHALLENGE, "code_challenge_method": "S256",
            "resource": resource, "state": "st4te",
        });
        let r = self
            .ask(
                "POST",
                "/api/v1/assistants/authorize",
                &[("cookie", cookie)],
                Some(json!({ "request": request, "decision": "control" })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        let redirect = r.json()["redirect"].as_str().unwrap().to_owned();
        let (address, query) = redirect.split_once('?').unwrap();
        assert_eq!(address, REDIRECT);
        crate::mcp::oauth::form(query.as_bytes()).unwrap()
    }

    /// A code exchanged at the token endpoint.
    async fn exchange(&mut self, code: &str, client: &str, resource: &str) -> Answered {
        self.send(
            "POST",
            "/oauth/token",
            &[("user-agent", CLAUDE_USER)],
            Some(form_body(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", client),
                ("code_verifier", VERIFIER),
                ("redirect_uri", REDIRECT),
                ("resource", resource),
            ])),
        )
        .await
    }
}

/// The one rule for a request through the relay, end to end in one process:
/// a home links, which lets no assistant in, and an administrator does; a visitor
/// through the relay, whose address the relay names as a private one, is
/// from away for the MCP endpoint and for OAuth; an assistant is signed in
/// by OAuth there and calls MCP with tokens that carry the home's name; a
/// token pasted from Settings is refused there and serves at home; a
/// crawler's user agent is refused on a page and never on the addresses an
/// assistant's own servers call; a connection made for the connector
/// gateway's address is answered without `iss`, marked in its tokens and
/// challenged with the gateway's metadata; and leaving the account turns
/// the setting off again.
#[tokio::test]
async fn an_assistant_connects_from_anywhere_through_the_relay() {
    PORTS.set(19500);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let relay = &remote_link.relays[1];
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = format!("{COOKIE}={}", session(core, &amy));
    let cookie = cookie.as_str();
    super::start(core, crate::app(core.clone())).await;
    let own = format!("https://{HOST}");
    let own_mcp = format!("{own}/mcp/v1");
    let own_metadata = format!("{own}/.well-known/oauth-protected-resource/mcp/v1");
    let gateway = super::DEFAULT_GATEWAY;
    let listing = format!("{gateway}/mcp/v1");
    let gateway_metadata = format!("{gateway}/.well-known/oauth-protected-resource/mcp/v1");
    let (_, ping) = mcp_request("tools/list");

    // --- not linked: the setting is off, the home has no name, and nothing
    // answers from away
    assert!(!core.mcp.oauth.away());
    assert_eq!(crate::mcp::oauth::at_remote_link(core), None);
    let r = direct(core, "POST", "/mcp/v1", "203.0.113.9", &[], Some(ping.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    let r = direct(
        core,
        "GET",
        "/.well-known/oauth-protected-resource/mcp/v1",
        "203.0.113.9",
        &[("host", HOST)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);

    // --- the home is linked: it has its name and address once it is
    // connected, and the setting stays off until an administrator turns it on
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;
    assert!(!core.mcp.oauth.away(), "linking the home turns nothing on");
    let r = direct(
        core,
        "PATCH",
        "/api/v1/assistants",
        "192.168.1.20",
        &[("cookie", cookie)],
        Some(json!({ "away": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        crate::mcp::oauth::at_remote_link(core),
        Some(crate::mcp::oauth::AtRemoteLink {
            name: NAME.into(),
            address: own.clone(),
        })
    );
    // Settings › AI assistants shows the address to give an assistant.
    let r = direct(
        core,
        "GET",
        "/api/v1/assistants",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        (&r.json()["away"], &r.json()["address"]),
        (&json!(true), &json!(own_mcp))
    );

    // --- a visitor through the relay, whose address the relay names as one
    // of the home's network: away all the same
    let mut visitor = visit(&remote_link, relay, "192.168.1.20:40000").await.unwrap();
    // Without a token the endpoint asks for a sign-in with OAuth, and its
    // answer keeps crawlers out like every other.
    let r = visitor
        .ask(
            "POST",
            "/mcp/v1",
            &[("user-agent", CLAUDE_USER)],
            Some(ping.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert_eq!(
        r.headers["www-authenticate"],
        format!("Bearer resource_metadata=\"{own_metadata}\"")
    );
    assert_eq!(r.headers["x-robots-tag"], ROBOTS_TAG);
    // The same address on the home's own listener is the home network: no
    // OAuth there, and the token of a connection made in Settings is asked
    // for.
    let r = direct(
        core,
        "POST",
        "/mcp/v1",
        "192.168.1.20",
        &[("host", HOST)],
        Some(ping.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert_eq!(r.headers["www-authenticate"], "Bearer realm=\"HomeSM\"");
    let r = direct(
        core,
        "GET",
        "/.well-known/oauth-authorization-server",
        "192.168.1.20",
        &[("host", HOST)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);

    // --- crawlers: a page is refused, the addresses an assistant's own
    // servers call are not, whatever they call themselves
    for path in [
        "/",
        "/api/v1/system",
        "/oauth/authorize?response_type=code",
        // What only begins like a metadata address is a page too, and so is
        // one with a slash and nothing behind it.
        "/.well-known/oauth-x",
        "/.well-known/oauth-protected-resource/",
    ] {
        let r = visitor.get(path, &[("user-agent", CLAUDE_USER)]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.text);
        assert_eq!(r.headers["x-robots-tag"], ROBOTS_TAG, "{path}");
    }
    // A browser gets the page (which this home, without its web UI, cannot
    // show).
    let r = visitor.get("/oauth/authorize?response_type=code", &[]).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text);
    let r = visitor.get("/robots.txt", &[("user-agent", CLAUDE_USER)]).await;
    assert_eq!((r.status, r.text.as_str()), (StatusCode::OK, ROBOTS_TXT));
    let r = visitor
        .get(
            "/.well-known/oauth-protected-resource/mcp/v1",
            &[("user-agent", CLAUDE_USER)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["resource"], json!(own_mcp));
    assert_eq!(r.json()["authorization_servers"], json!([own]));
    let r = visitor
        .get(
            "/.well-known/oauth-authorization-server",
            &[("user-agent", CLAUDE_USER)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["issuer"], json!(own));
    assert_eq!(r.json()["token_endpoint"], json!(format!("{own}/oauth/token")));

    // --- an assistant registers, a person allows it on the page, and the
    // code is exchanged: everything through the relay
    let r = visitor
        .ask(
            "POST",
            "/oauth/register",
            &[("user-agent", CLAUDE_USER)],
            Some(json!({ "redirect_uris": [REDIRECT], "client_name": "Test assistant" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let client = r.json()["client_id"].as_str().unwrap().to_owned();
    let answer = visitor.allow(cookie, &client, &own_mcp).await;
    assert_eq!(answer["state"], "st4te");
    assert_eq!(answer["iss"], own, "the home is the issuer of its own address");
    let code = answer["code"].clone();
    assert!(code.starts_with(&format!("{NAME}.")), "{code}");
    let r = visitor.exchange(&code, &client, &own_mcp).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let access = r.json()["access_token"].as_str().unwrap().to_owned();
    let refresh = r.json()["refresh_token"].as_str().unwrap().to_owned();
    for token in [&access, &refresh] {
        // The home's name in front, and nothing of the gateway's.
        assert!(token.starts_with(&format!("{NAME}.")), "{token}");
        assert_eq!(token.matches('.').count(), 1, "{token}");
    }
    assert_eq!(r.json()["scope"], "see control");

    // --- MCP through the relay with the connection made by OAuth
    let r = visitor.tools(&access).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(
        r.json()["result"]["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|t| t["name"] == "send_command")),
        "{}",
        r.text
    );
    assert_eq!(r.headers["x-robots-tag"], ROBOTS_TAG);

    // --- a token pasted from Settings is refused through the relay, with
    // the home's challenge, and serves at home
    let pasted = tool_token(
        core,
        &amy,
        crate::mcp::KIND,
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    );
    let r = visitor.tools(&pasted).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    let challenge = r.headers["www-authenticate"].to_str().unwrap();
    assert!(
        challenge.contains("error=\"invalid_token\"")
            && challenge.ends_with(&format!("resource_metadata=\"{own_metadata}\"")),
        "{challenge}"
    );
    let (extra, body) = mcp_request("tools/list");
    let bearer = format!("Bearer {pasted}");
    let mut headers = vec![("authorization", bearer.as_str()), ("host", HOST)];
    headers.extend(extra.iter().map(|(k, v)| (*k, v.as_str())));
    let r = direct(core, "POST", "/mcp/v1", "192.168.1.20", &headers, Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);

    // --- a renewal keeps the name in front
    let r = visitor
        .send(
            "POST",
            "/oauth/token",
            &[("user-agent", CLAUDE_USER)],
            Some(form_body(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client),
            ])),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let renewed = r.json()["access_token"].as_str().unwrap().to_owned();
    assert!(renewed.starts_with(&format!("{NAME}.")) && renewed != access);
    assert_eq!(visitor.tools(&renewed).await.status, StatusCode::OK);
    assert_eq!(
        visitor.tools(&access).await.status,
        StatusCode::UNAUTHORIZED,
        "the access token before the renewal"
    );

    // --- through the connector gateway: the listing's address as resource
    // No other address is taken.
    let r = visitor
        .ask(
            "POST",
            "/api/v1/assistants/authorize",
            &[("cookie", cookie)],
            Some(json!({ "request": {
                "response_type": "code", "client_id": client, "redirect_uri": REDIRECT,
                "code_challenge": CHALLENGE, "code_challenge_method": "S256",
                "resource": "https://mcp.other.example/mcp/v1",
            }, "decision": "control" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text);
    assert_eq!(r.json()["error"]["field"], "/request/resource", "{}", r.text);
    // The client read the gateway's metadata, whose issuer is not the home:
    // the answer carries no `iss`.
    let answer = visitor
        .allow(cookie, &client, "HTTPS://MCP.HOME-SM.COM:443/mcp/v1")
        .await;
    assert!(!answer.contains_key("iss"), "{answer:?}");
    assert_eq!(answer["state"], "st4te");
    let code = answer["code"].clone();
    assert!(code.starts_with(&format!("{NAME}.")), "{code}");
    // A code keeps the resource it was made for.
    let other = visitor.allow(cookie, &client, &listing).await["code"].clone();
    let r = visitor.exchange(&other, &client, &own_mcp).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    assert_eq!(r.json()["error"], "invalid_target");
    let r = visitor.exchange(&code, &client, &listing).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let through = r.json()["access_token"].as_str().unwrap().to_owned();
    let through_refresh = r.json()["refresh_token"].as_str().unwrap().to_owned();
    for token in [&through, &through_refresh] {
        // The name, then the gateway's mark.
        assert!(token.starts_with(&format!("{NAME}.g.")), "{token}");
        assert!(crate::mcp::oauth::written_for_gateway(token), "{token}");
    }
    // The home serves it however the request came.
    assert_eq!(visitor.tools(&through).await.status, StatusCode::OK);
    // A renewal names the listing's address and keeps the mark.
    let r = visitor
        .send(
            "POST",
            "/oauth/token",
            &[("user-agent", CLAUDE_USER)],
            Some(form_body(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &through_refresh),
                ("resource", &listing),
            ])),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let through_again = r.json()["access_token"].as_str().unwrap().to_owned();
    assert!(
        through_again.starts_with(&format!("{NAME}.g.")),
        "{through_again}"
    );
    // A token of the gateway's kind that serves no more is challenged with
    // the gateway's metadata: the replaced one, and one the home never knew.
    for dead in [through.as_str(), "k7f2q9.g.nothing-the-home-knows"] {
        let r = visitor.tools(dead).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
        let challenge = r.headers["www-authenticate"].to_str().unwrap();
        assert!(
            challenge.contains("error=\"invalid_token\"")
                && challenge.ends_with(&format!("resource_metadata=\"{gateway_metadata}\"")),
            "{challenge}"
        );
    }
    // The scheme's name in another case is the same header, as the gateway
    // reads it and passes it on: a token that lives is served, and one that
    // does not is challenged with the gateway's metadata all the same.
    for scheme in ["bearer", "BEARER"] {
        let r = visitor.tools_as(scheme, &through_again).await;
        assert_eq!(r.status, StatusCode::OK, "{scheme}: {}", r.text);
        let r = visitor.tools_as(scheme, "k7f2q9.g.nothing-the-home-knows").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{scheme}: {}", r.text);
        let challenge = r.headers["www-authenticate"].to_str().unwrap();
        assert!(
            challenge.contains("error=\"invalid_token\"")
                && challenge.ends_with(&format!("resource_metadata=\"{gateway_metadata}\"")),
            "{scheme}: {challenge}"
        );
    }
    // One of the home's own kind is challenged with the home's.
    let r = visitor.tools("k7f2q9.nothing-the-home-knows").await;
    assert!(
        r.headers["www-authenticate"]
            .to_str()
            .unwrap()
            .ends_with(&format!("resource_metadata=\"{own_metadata}\"")),
        "{:?}",
        r.headers["www-authenticate"]
    );

    // --- an administrator turns the setting off: the relay's visitors are
    // refused, and the connections stay for when it is on again
    let r = direct(
        core,
        "PATCH",
        "/api/v1/assistants",
        "192.168.1.20",
        &[("cookie", cookie)],
        Some(json!({ "away": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        visitor.tools(&renewed).await.status,
        StatusCode::FORBIDDEN,
        "the setting is off"
    );
    let r = visitor
        .get(
            "/.well-known/oauth-protected-resource/mcp/v1",
            &[("user-agent", CLAUDE_USER)],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);
    let r = direct(
        core,
        "PATCH",
        "/api/v1/assistants",
        "192.168.1.20",
        &[("cookie", cookie)],
        Some(json!({ "away": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(visitor.tools(&renewed).await.status, StatusCode::OK);
    drop(visitor);

    // --- the home leaves its account: the address is gone, and the setting
    // is turned off with it
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/leave",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    until(core, "the setting to be off again", || !core.mcp.oauth.away()).await;
    assert_eq!(crate::mcp::oauth::at_remote_link(core), None);
    let r = direct(
        core,
        "GET",
        "/api/v1/assistants",
        "192.168.1.20",
        &[("cookie", cookie)],
        None,
    )
    .await;
    assert_eq!(r.json()["away"], false, "{}", r.text);
    assert!(r.json().get("address").is_none(), "{}", r.text);
    let r = direct(core, "POST", "/mcp/v1", "203.0.113.9", &[], Some(ping)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
}

/// With "From outside: post-quantum connections only" on, a visitor's
/// connection that is not post-quantum is closed before a request of it is
/// served, and one that is open is closed when the switch is turned on; a
/// post-quantum one is served throughout.
#[tokio::test]
async fn post_quantum_only_closes_the_classical_visitors() {
    let home = home().await;
    let core = home.core.clone();
    let visit = |post_quantum: bool| {
        let core = core.clone();
        async move {
            let (visitor, io, remote) = connection().await;
            tokio::spawn(super::serve(
                core.clone(),
                crate::app(core.clone()),
                homesm_remote_link::Visitor {
                    io: Box::new(io),
                    remote,
                    post_quantum,
                    link: None,
                },
            ));
            visitor
        }
    };
    async fn ask(visitor: &mut tokio::net::TcpStream) {
        let request = format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n\r\n");
        visitor.write_all(request.as_bytes()).await.unwrap();
    }
    /// The head of an answer, its body read past.
    async fn answered(visitor: &mut tokio::net::TcpStream) -> String {
        let head = head_of(visitor).await;
        let length = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .map(str::to_owned)
            })
            .and_then(|n| n.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        visitor.read_exact(&mut body).await.unwrap();
        head
    }
    /// What was still to read when the connection was closed; none when it
    /// stays open.
    async fn closed(visitor: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
        let mut rest = Vec::new();
        match tokio::time::timeout(Duration::from_secs(10), visitor.read_to_end(&mut rest)).await {
            Ok(_) => Some(rest),
            Err(_) => None,
        }
    }

    // Off: both are served.
    let mut open_classical = visit(false).await;
    ask(&mut open_classical).await;
    assert!(
        answered(&mut open_classical)
            .await
            .starts_with("HTTP/1.1 200 OK\r\n")
    );
    let mut quantum = visit(true).await;
    ask(&mut quantum).await;
    assert!(answered(&mut quantum).await.starts_with("HTTP/1.1 200 OK\r\n"));

    // Turned on: the classical one that is open is closed, the other stays.
    core.post_quantum_only.send_replace(true);
    assert_eq!(closed(&mut open_classical).await, Some(Vec::new()));
    ask(&mut quantum).await;
    let head = answered(&mut quantum).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");

    // A new classical one is closed before its request is served.
    let mut classical = visit(false).await;
    ask(&mut classical).await;
    assert_eq!(
        closed(&mut classical).await,
        Some(Vec::new()),
        "nothing is answered"
    );
}

/// The switch in the handshake, through the core's own start: kept on
/// before the link starts, a browser that offers P-384 alone fails in the
/// handshake through the relay and sends no request, while one that offers
/// the hybrid is served; turned off through the API, the P-384 browser is
/// served too.
#[tokio::test]
async fn post_quantum_only_refuses_a_p384_browser_in_the_handshake() {
    PORTS.set(19566);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let relay = &remote_link.relays[0];
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let cookie = format!("{COOKIE}={}", session(core, &amy));
    let switch = |on: bool| {
        let cookie = cookie.clone();
        async move {
            let r = direct(
                core,
                "PATCH",
                "/api/v1/remote-link",
                "192.168.1.20",
                &[("cookie", cookie.as_str())],
                Some(json!({ "post_quantum_only": on })),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        }
    };
    // Kept on before the link is started: the start takes it from what is kept.
    switch(true).await;
    super::start(core, crate::app(core.clone())).await;
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;

    let p384 = || {
        Arc::new(rustls::crypto::CryptoProvider {
            kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::SECP384R1],
            ..rustls::crypto::aws_lc_rs::default_provider()
        })
    };
    let robots = format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n\r\n");

    // On: the P-384 browser fails in the handshake, before any request.
    let refused = visit_tls_with(&remote_link, relay, "203.0.113.9:40011", p384()).await;
    assert!(refused.is_err(), "the handshake was completed");
    // A browser with the hybrid is served.
    let mut visitor = visit_tls(&remote_link, relay, "203.0.113.9:40012").await.unwrap();
    assert!(homesm_tls::negotiated_post_quantum(visitor.get_ref().1));
    visitor.write_all(robots.as_bytes()).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");

    // Off: the P-384 browser is served, on P-384.
    switch(false).await;
    let mut visitor = visit_tls_with(&remote_link, relay, "203.0.113.9:40013", p384())
        .await
        .unwrap();
    assert!(!homesm_tls::negotiated_post_quantum(visitor.get_ref().1));
    visitor.write_all(robots.as_bytes()).await.unwrap();
    let head = head_of(&mut visitor).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");

    // On again, from that very P-384 connection, in a body that also names
    // the link's switch: the answer arrives with both done, and the
    // connection closes after it. (Turning the link off from away would
    // close the tunnel the answer travels on.)
    let body = json!({ "on": true, "post_quantum_only": true }).to_string();
    let patch = format!(
        "PATCH /api/v1/remote-link HTTP/1.1\r\nhost: {HOST}\r\ncookie: {cookie}\r\nx-requested-with: test\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    visitor.write_all(patch.as_bytes()).await.unwrap();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), visitor.read_to_end(&mut rest))
        .await
        .expect("closed after the answer")
        .unwrap_or_default();
    let all = String::from_utf8_lossy(&rest);
    // Behind what is left of the answer before it.
    let answer = &all[all.rfind("HTTP/1.1 ").unwrap_or(0)..];
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    let json: Json = serde_json::from_str(answer.split("\r\n\r\n").nth(1).unwrap_or_default()).unwrap();
    assert_eq!(
        (json["on"].clone(), json["post_quantum_only"].clone()),
        (json!(true), json!(true))
    );
    assert!(*core.post_quantum_only.borrow());
    assert_eq!(state(core)["on"], json!(true));
}

/// The switch kept in `secrets.db` is read when Remote Link starts, with
/// nothing else telling the core.
#[tokio::test]
async fn post_quantum_only_is_read_from_secrets_at_the_start() {
    let home = home().await;
    let core = &home.core;
    core.db
        .call(|dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO remote_link (part, document) VALUES ('post_quantum_only', 'true')",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(!*core.post_quantum_only.borrow());
    super::start(core, crate::app(core.clone())).await;
    assert!(*core.post_quantum_only.borrow());
    assert_eq!(state(core)["post_quantum_only"], json!(true));
}

/// The app's link through the stand-in relay (docs/contracts/app-link.md):
/// a phone pairs with a code whose address is the home's public name, its
/// TLS ends at the home with the link key (the hybrid key exchange alone),
/// its requests are its person's and are away; pairing is refused to a
/// browser from outside; with "From outside: paired apps only" on a browser
/// gets one plain page and the link is served as before; a removed phone is
/// refused. The same at home, and every other refusal, is app_link/tests.rs.
#[tokio::test]
async fn the_apps_link_through_the_relay() {
    use homesm_link::client;
    PORTS.set(19570);
    let remote_link = RemoteLink::new();
    let _account = serve_account(remote_link.clone()).await;
    for relay in &remote_link.relays {
        relay.start(&remote_link).await;
    }
    let relay = &remote_link.relays[0];
    let home = home().await;
    let core = &home.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let secret = session(core, &amy);
    let cookie = format!("{COOKIE}={secret}");
    crate::app_link::start(core, crate::app(core.clone())).await;
    super::start(core, crate::app(core.clone())).await;
    let r = direct(
        core,
        "POST",
        "/api/v1/remote-link/link",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    remote_link.person_linked.store(true, Ordering::SeqCst);
    remote_link.linked.notify_waiters();
    until(core, "the home to be connected", || {
        state(core)["state"] == "connected"
    })
    .await;

    // Pairing from outside is refused: a browser through the relay.
    let mut browser = visit(&remote_link, relay, "203.0.113.9:40020").await.unwrap();
    let r = browser
        .ask(
            "POST",
            "/api/v1/phones/pairing",
            &[("cookie", cookie.as_str())],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert_eq!(r.json()["error"]["code"], "home_network_only");
    // A link before the home has a link key is refused in its handshake.
    let early = client::outside(relay.open("203.0.113.9:40021", HOST).await, &"A".repeat(43), HOST).await;
    assert!(early.is_err());

    // Pairing at home: the code names the home network's address alone.
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing",
        "192.168.1.20",
        &[("cookie", cookie.as_str()), ("host", "192.168.1.5:8080")],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let code = homesm_link::code::Code::parse(r.json()["code"].as_str().unwrap()).unwrap();
    let port = core.app_link.at_home().unwrap().port();
    assert_eq!(code.addresses, vec![format!("192.168.1.5:{port}")]);
    let hello = || homesm_link::inside::Hello {
        name: "Amy's phone".into(),
        model: "Pixel 9".into(),
    };
    // A pairing through the relay is closed before the inside layer, and
    // leaves the code as it was.
    let through = client::pair(
        relay.open("203.0.113.9:40022", HOST).await,
        HOST,
        &code,
        &hello(),
        |_| {},
    )
    .await;
    assert!(through.is_err());
    assert_eq!(
        crate::app_link::state_json(core, &amy)["pairing"]["state"],
        "waiting"
    );
    // At home it pairs, and the answer gives the public name for its later links.
    let stream = tokio::net::TcpStream::connect(core.app_link.at_home().unwrap())
        .await
        .unwrap();
    let paired =
        tokio::spawn(async move { client::pair(stream, "127.0.0.1", &code, &hello(), |_| {}).await });
    until(core, "the phone to connect", || {
        crate::app_link::state_json(core, &amy)["pairing"]["state"] == "connected"
    })
    .await;
    let r = direct(
        core,
        "POST",
        "/api/v1/phones/pairing/confirm",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let phone = paired.await.unwrap().unwrap();
    assert_eq!(
        phone.addresses,
        vec![format!("192.168.1.5:{port}"), format!("{HOST}:443")]
    );

    // Its link through the relay: the phone's requests, away, post-quantum.
    let link = |remote: &'static str| {
        let phone = phone.clone();
        async move {
            let opened = client::link(relay.open(remote, HOST).await, HOST, &phone).await?;
            client::Session::start(opened).await
        }
    };
    let mut s = link("203.0.113.9:40023").await.unwrap();
    let r = s.request("GET", "/api/v1/session", None).await.unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v = r.json().unwrap();
    assert_eq!(v["person"]["id"], json!(amy));
    assert_eq!(v["linked"], json!(true));
    assert_eq!(v["post_quantum"], json!(true));
    assert_eq!(v["home_network"], json!(false), "a link from outside is away");
    // The phone's token keeps the mark of its connections from outside.
    assert!(
        lock(&core.tokens)
            .values()
            .any(|t| t.id == phone.id && t.pq == Some(true))
    );

    // "Through Remote Link: paired apps only": a browser's connection open
    // when it is turned on closes; then a browser gets the one page, and the
    // link is served.
    let mut open_browser = visit_tls(&remote_link, relay, "203.0.113.9:40028").await.unwrap();
    let mut quiet_browser = visit_tls(&remote_link, relay, "203.0.113.9:40029").await.unwrap();
    let robots = format!("GET /robots.txt HTTP/1.1\r\nhost: {HOST}\r\n\r\n");
    open_browser.write_all(robots.as_bytes()).await.unwrap();
    let head = head_of(&mut open_browser).await;
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    let r = direct(
        core,
        "PATCH",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        Some(json!({ "paired_apps_only": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["paired_apps_only"], json!(true));
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(10), open_browser.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "the open browser's connection was not closed");
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(5), quiet_browser.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "the quiet browser's connection was not closed");
    let mut browser = visit(&remote_link, relay, "203.0.113.9:40024").await.unwrap();
    let r = browser.get("/api/v1/health", &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.text, super::PAIRED_APPS_ONLY_PAGE);
    let mut s = link("203.0.113.9:40025").await.unwrap();
    assert_eq!(
        s.request("GET", "/api/v1/session", None).await.unwrap().status,
        200
    );
    let r = direct(
        core,
        "PATCH",
        "/api/v1/remote-link",
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        Some(json!({ "paired_apps_only": false })),
    )
    .await;
    assert_eq!(r.json()["paired_apps_only"], json!(false));
    let mut browser = visit(&remote_link, relay, "203.0.113.9:40026").await.unwrap();
    assert_eq!(browser.get("/robots.txt", &[]).await.status, StatusCode::OK);

    // A removed phone is refused through the relay too.
    let r = direct(
        core,
        "DELETE",
        &format!("/api/v1/phones/{}", phone.id),
        "192.168.1.20",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text);
    assert!(link("203.0.113.9:40027").await.is_err());
}
