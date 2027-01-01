#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::*;
use crate::client::Phone;
use crate::code::Code;
use crate::inside::{Hello, Preface, Welcome};
use crate::key::LinkKey;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

// ------------------------------------------------------------ derivations

/// Every derivation against a second implementation: the values were
/// computed with OpenSSL through Node.js 24 (`crypto.hkdfSync("sha512",
/// ikm, salt, info, 32)`), with the secret 32 bytes of 0x11 and the
/// exporter value 32 bytes of 0x22.
#[test]
fn derivations_match_openssl() {
    let s = Secret::from_bytes([0x11; 32]);
    let x = Exporter::from_bytes([0x22; 32]);
    let cases: [(&str, Secret); 5] = [
        (
            "42a11075095c8620806ca8be22b1df25172e86ae2056f827660b5413f16dd55d",
            pairing_secret(&s, &x).unwrap(),
        ),
        (
            "3d34c531e669ac609a7b1143046c6274e30bca385e412350279a38a53795605d",
            link_key(&s).unwrap(),
        ),
        (
            "312da2b421883f18f6a8053a2286046d4bb259a0e70155a2b32371576de352aa",
            advance(&s, &x).unwrap(),
        ),
        (
            "0c913ecd21bf878cbd9072870f9f7255cbb93db372cab4f979d55eded6de625e",
            notify_key(&s).unwrap(),
        ),
        (
            "1ad239795226462c8639479ed3008f4f25b6d60142ef4d26f297b84f63791a69",
            beacon_key(&s).unwrap(),
        ),
    ];
    for (want, got) in cases {
        assert_eq!(got.expose().to_vec(), hex(want));
    }
}

#[test]
fn the_prologues_bind_the_exporter_value() {
    let x = Exporter::from_bytes([7; 32]);
    let link = prologue(false, &x);
    assert_eq!(&link[..15], b"homesm-link-v1\n");
    assert_eq!(&link[15..], &[7; 32]);
    let pair = prologue(true, &x);
    assert_eq!(&pair[..20], b"homesm-link-pair-v1\n");
    assert_eq!(&pair[20..], &[7; 32]);
}

#[test]
fn a_secret_is_never_printed_and_compares_whole() {
    let a = Secret::from_bytes([1; 32]);
    assert_eq!(format!("{a:?}"), "Secret(..)");
    let mut other = [1; 32];
    other[31] = 2;
    assert_ne!(a, Secret::from_bytes(other));
    assert_eq!(a, Secret::from_bytes([1; 32]));
}

// ------------------------------------------------------------ the code

fn a_code(key: &LinkKey) -> Code {
    Code {
        fingerprint: key.fingerprint().unwrap(),
        secret: Secret::random().unwrap(),
        phone: "ph_1a2b3c".into(),
        addresses: vec!["192.168.1.20:8443".into(), "k7f2q9.home-sm.com:443".into()],
    }
}

#[test]
fn a_code_is_written_and_read() {
    let key = LinkKey::generate().unwrap();
    let code = a_code(&key);
    let text = code.to_text().unwrap();
    assert!(text.starts_with("homesm-pair:1?f="));
    assert!(text.len() <= code::MAX_CODE);
    assert_eq!(Code::parse(&text).unwrap(), code);
    // An IPv6 address in brackets.
    let six = Code {
        addresses: vec!["[fd00::20]:8443".into()],
        ..code.clone()
    };
    assert_eq!(Code::parse(&six.to_text().unwrap()).unwrap(), six);
}

#[test]
fn anything_but_a_code_is_refused() {
    let key = LinkKey::generate().unwrap();
    let text = a_code(&key).to_text().unwrap();
    let (head, tail) = text.split_once("&a=").unwrap();
    let bad = [
        text.replace("homesm-pair:1?", "homesm-pair:2?"),
        text.replace("homesm-pair:1?", "homesm-pair:1"),
        format!("{text}&x=1"),
        format!("{head}&a="),
        format!("{head}&a={tail},host-without-port"),
        format!("{head}&a=1.2.3.4:0"),
        format!("{head}&a=1.2.3.4:99999"),
        format!("{head}&a=a:1,b:2,c:3,d:4,e:5"),
        // The fields in another order.
        {
            let f = text.split('&').collect::<Vec<_>>();
            format!(
                "{}&{}&{}&{}",
                f[1].replace("s=", "homesm-pair:1?s="),
                f[0].replace("homesm-pair:1?", ""),
                f[2],
                f[3]
            )
        },
        // A secret of 31 bytes.
        {
            let s = text.split("&s=").nth(1).unwrap().split('&').next().unwrap();
            text.replace(s, &b64(&[1; 31]))
        },
        text.replace("p=ph_1a2b3c", "p=ph/1"),
        format!("{text}{}", ",x:1".repeat(200)),
    ];
    for b in bad {
        assert!(Code::parse(&b).is_err(), "{b}");
    }
}

// ------------------------------------------------------------ the link key

#[test]
fn the_link_key_is_p384_and_its_fingerprint_is_its_public_keys() {
    let key = LinkKey::generate().unwrap();
    let f = key.fingerprint().unwrap();
    assert_eq!(f.len(), 43);
    // The fingerprint is SHA-256 of the SubjectPublicKeyInfo.
    let pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
        &rustls::pki_types::PrivatePkcs8KeyDer::from(key.key.to_vec()),
        &rcgen::PKCS_ECDSA_P384_SHA384,
    )
    .unwrap();
    let spki = rcgen::PublicKeyData::subject_public_key_info(&pair);
    let want = b64(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &spki).as_ref());
    assert_eq!(f, want);
    // Kept and read again; a certificate of another key is refused.
    let again = LinkKey::from_parts(key.certificate.clone(), key.key.to_vec()).unwrap();
    assert_eq!(again.fingerprint().unwrap(), f);
    let other = LinkKey::generate().unwrap();
    assert!(LinkKey::from_parts(other.certificate.clone(), key.key.to_vec()).is_err());
    assert_ne!(other.fingerprint().unwrap(), f);
}

// ------------------------------------------------------------ a home in a test

/// What the test's home knows: its phones (generation and secret), its
/// open codes; and what each connection ended with.
struct Home {
    key: LinkKey,
    config: Arc<rustls::ServerConfig>,
    phones: Mutex<HashMap<String, (u64, Secret)>>,
    codes: Mutex<HashMap<String, Secret>>,
}

impl Home {
    fn new() -> Arc<Home> {
        let key = LinkKey::generate().unwrap();
        let config = tls::server_config(&key).unwrap();
        Arc::new(Home {
            key,
            config,
            phones: Mutex::new(HashMap::new()),
            codes: Mutex::new(HashMap::new()),
        })
    }

    fn code(&self, phone: &str) -> Code {
        let code = Code {
            fingerprint: self.key.fingerprint().unwrap(),
            secret: Secret::random().unwrap(),
            phone: phone.into(),
            addresses: vec!["127.0.0.1:8443".into()],
        };
        self.codes
            .lock()
            .unwrap()
            .insert(phone.into(), code.secret.clone());
        code
    }

    /// Serves one connection: a pairing, or a paired phone's `ping` with
    /// `pong <id>`. Gives what the home saw.
    async fn serve(self: Arc<Self>, io: DuplexStream) -> Result<String, Error> {
        let mut tls = tokio_rustls::TlsAcceptor::from(self.config.clone())
            .accept(io)
            .await
            .map_err(|e| Error::Tls(e.to_string()))?;
        assert!(tls::is_link(tls.get_ref().1.alpn_protocol()));
        assert!(homesm_tls::negotiated_post_quantum(tls.get_ref().1));
        let x = exporter(tls.get_ref().1)?;
        let preface = inside::read_preface(&mut tls).await?;
        let key = match &preface {
            Preface::Pair { code } => self.codes.lock().unwrap().get(code).cloned(),
            Preface::Phone { id, generation } => self
                .phones
                .lock()
                .unwrap()
                .get(id)
                .filter(|(g, _)| g == generation)
                .map(|(_, s)| link_key(s).unwrap()),
        };
        let Some(key) = key else {
            return Err(Error::Preface("unknown".into()));
        };
        let mut stream = inside::respond(tls, &key, &prologue(preface.pairing(), &x)).await?;
        match preface {
            Preface::Pair { code } => {
                let secret = self.codes.lock().unwrap().remove(&code).unwrap();
                let hello: Hello = inside::read_json(&mut stream).await?;
                let s = pairing_secret(&secret, &x)?;
                self.phones
                    .lock()
                    .unwrap()
                    .insert(code.clone(), (inside::FIRST_GENERATION, s));
                inside::write_json(
                    &mut stream,
                    &Welcome {
                        phone: Some(code.clone()),
                        generation: Some(inside::FIRST_GENERATION),
                        addresses: None,
                        refused: None,
                    },
                )
                .await?;
                Ok(format!("paired {} {}", hello.name, hello.model))
            }
            Preface::Phone { id, .. } => {
                let mut line = [0u8; 5];
                stream.read_exact(&mut line).await?;
                assert_eq!(&line, b"ping\n");
                stream.write_all(format!("pong {id}\n").as_bytes()).await?;
                stream.flush().await?;
                Ok(format!("served {id}"))
            }
        }
    }
}

/// A connection to the test's home, served on its own task.
fn connect(home: &Arc<Home>) -> (DuplexStream, tokio::task::JoinHandle<Result<String, Error>>) {
    let (phone, at_home) = tokio::io::duplex(256 * 1024);
    let served = tokio::spawn(home.clone().serve(at_home));
    (phone, served)
}

/// A test that would wait for ever fails instead: no step here takes 10 s.
async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(10), f)
        .await
        .expect("a step did not finish in 10 s")
}

fn hello() -> Hello {
    Hello {
        name: "Amy's phone".into(),
        model: "Pixel 9".into(),
    }
}

async fn pair(home: &Arc<Home>) -> Phone {
    let code = home.code("ph_amy");
    let (io, served) = connect(home);
    let phone = client::pair(io, "127.0.0.1", &code, &hello(), |_| {})
        .await
        .unwrap();
    assert_eq!(
        within(served).await.unwrap().unwrap(),
        "paired Amy's phone Pixel 9"
    );
    phone
}

async fn ping(home: &Arc<Home>, phone: &Phone) -> (Result<String, Error>, Result<String, Error>) {
    let (io, served) = connect(home);
    let mine = within(async {
        let mut opened = client::link(io, "127.0.0.1", phone).await?;
        opened.stream.write_all(b"ping\n").await?;
        opened.stream.flush().await?;
        let mut answer = vec![0u8; 64];
        let n = opened.stream.read(&mut answer).await?;
        Ok(String::from_utf8_lossy(&answer[..n]).into_owned())
    })
    .await;
    (mine, within(served).await.unwrap())
}

#[tokio::test]
async fn a_phone_pairs_and_links_with_the_secret_both_derived() {
    let home = Home::new();
    let phone = pair(&home).await;
    assert_eq!(phone.id, "ph_amy");
    assert_eq!(phone.generation, 1);
    // Both ends derived the same secret, which was never sent.
    let kept = home.phones.lock().unwrap().get("ph_amy").unwrap().1.clone();
    assert_eq!(kept, phone.secret);
    let (mine, home_saw) = ping(&home, &phone).await;
    assert_eq!(mine.unwrap(), "pong ph_amy\n");
    assert_eq!(home_saw.unwrap(), "served ph_amy");
    // The code was good once.
    let code = Code {
        phone: "ph_amy".into(),
        ..home.code("ph_other")
    };
    let (io, served) = connect(&home);
    assert!(
        client::pair(io, "127.0.0.1", &code, &hello(), |_| {})
            .await
            .is_err()
    );
    assert!(matches!(within(served).await.unwrap(), Err(Error::Preface(_))));
}

/// The secret: a phone with another secret fails the inside layer, and
/// the home sees [`Error::Inside`], which it counts.
#[tokio::test]
async fn a_wrong_secret_fails_the_inside_layer() {
    let home = Home::new();
    let mut phone = pair(&home).await;
    phone.secret = Secret::random().unwrap();
    let (mine, home_saw) = ping(&home, &phone).await;
    assert!(mine.is_err());
    assert_eq!(home_saw.unwrap_err(), Error::Inside);
    // A code's wrong secret too.
    let mut code = home.code("ph_ben");
    code.secret = Secret::random().unwrap();
    let (io, served) = connect(&home);
    assert!(
        client::pair(io, "127.0.0.1", &code, &hello(), |_| {})
            .await
            .is_err()
    );
    assert_eq!(within(served).await.unwrap().unwrap_err(), Error::Inside);
}

/// A generation the home does not hold, and a phone it does not know:
/// the home closes after the first line, before the inside layer.
#[tokio::test]
async fn an_unknown_phone_or_generation_is_closed_without_an_answer() {
    let home = Home::new();
    let mut phone = pair(&home).await;
    phone.generation = 7;
    let (mine, home_saw) = ping(&home, &phone).await;
    assert!(matches!(mine, Err(Error::Refused(_))), "{mine:?}");
    assert!(matches!(home_saw, Err(Error::Preface(_))));
    phone.generation = 1;
    phone.id = "ph_nobody".into();
    let (mine, home_saw) = ping(&home, &phone).await;
    assert!(matches!(mine, Err(Error::Refused(_))));
    assert!(matches!(home_saw, Err(Error::Preface(_))));
}

/// The pinned certificate: a home with another link key is refused in the
/// TLS handshake, before anything of the inside layer is sent.
#[tokio::test]
async fn another_certificate_than_the_pinned_one_is_refused() {
    let home = Home::new();
    let phone = pair(&home).await;
    let impostor = Home::new();
    impostor
        .phones
        .lock()
        .unwrap()
        .insert(phone.id.clone(), (phone.generation, phone.secret.clone()));
    let (mine, home_saw) = ping(&impostor, &phone).await;
    assert_eq!(mine.unwrap_err(), Error::Pin);
    assert!(home_saw.is_err());
}

/// Someone in the middle who ends the phone's TLS and opens one of their
/// own to the home, and passes the bytes between them: even with the link
/// key itself (so the pin passes), and with the phone's secret unknown to
/// them, the inside layer fails, because its prologue carries each TLS
/// connection's own exporter value. Two outside layers, one inside layer
/// across them.
#[tokio::test]
async fn a_tls_connection_ended_in_the_middle_fails_the_inside_layer() {
    let home = Home::new();
    let phone = pair(&home).await;
    // The middle answers the phone with the home's own certificate and key.
    let middle_config = tls::server_config(&home.key).unwrap();
    let (phone_io, middle_in) = tokio::io::duplex(64 * 1024);
    let (middle_out, served) = connect(&home);
    let pin = home.key.fingerprint().unwrap();
    let middle = tokio::spawn(async move {
        let from_phone = tokio_rustls::TlsAcceptor::from(middle_config)
            .accept(middle_in)
            .await
            .unwrap();
        let (to_home, _) = client::outside(middle_out, &pin, "127.0.0.1").await.unwrap();
        let (mut a, mut b) = (from_phone, to_home);
        let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
    });
    let mine = within(client::link(phone_io, "127.0.0.1", &phone)).await;
    assert!(mine.is_err());
    assert_eq!(within(served).await.unwrap().unwrap_err(), Error::Inside);
    middle.abort();
}

/// A first message recorded on one connection and sent again on another:
/// refused, since the new connection's exporter value differs.
#[tokio::test]
async fn a_replayed_first_message_is_refused() {
    let home = Home::new();
    let phone = pair(&home).await;
    // The phone's first bytes inside TLS: its preface and first message.
    let first = {
        let (tls, x) = {
            let (io, served) = connect(&home);
            let r = client::outside(io, &phone.fingerprint, "127.0.0.1")
                .await
                .unwrap();
            served.abort();
            r
        };
        drop(tls);
        let preface = Preface::Phone {
            id: phone.id.clone(),
            generation: phone.generation,
        };
        let mut initiator = homesm_noise::Initiator::new(
            inside::HASH,
            link_key(&phone.secret).unwrap().expose(),
            &prologue(false, &x),
            [5; 32],
        );
        let m1 = initiator.write_message(&[]).unwrap();
        let mut bytes = preface.to_line();
        bytes.extend_from_slice(&(m1.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&m1);
        bytes
    };
    let (io, served) = connect(&home);
    let (mut tls, _) = client::outside(io, &phone.fingerprint, "127.0.0.1")
        .await
        .unwrap();
    tls.write_all(&first).await.unwrap();
    tls.flush().await.unwrap();
    assert_eq!(within(served).await.unwrap().unwrap_err(), Error::Inside);
}

// ------------------------------------------------------------ the framing

#[tokio::test]
async fn large_writes_cross_in_messages_and_a_tampered_one_ends_the_connection() {
    let key = Secret::random().unwrap();
    let (a, b) = tokio::io::duplex(1024 * 1024);
    let prologue = b"p".to_vec();
    let (k2, p2) = (key.clone(), prologue.clone());
    let server = tokio::spawn(async move {
        let mut b = b;
        let _ = inside::read_preface(&mut b).await.unwrap();
        let mut s = inside::respond(b, &k2, &p2).await.unwrap();
        let mut got = vec![0u8; 300_000];
        s.read_exact(&mut got).await.unwrap();
        s.write_all(&got).await.unwrap();
        s.flush().await.unwrap();
        s
    });
    let preface = Preface::Pair { code: "c".into() };
    let mut s = inside::initiate(a, &preface, &key, &prologue).await.unwrap();
    let sent: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    s.write_all(&sent).await.unwrap();
    s.flush().await.unwrap();
    let mut back = vec![0u8; 300_000];
    s.read_exact(&mut back).await.unwrap();
    assert_eq!(back, sent);
    let server_side = server.await.unwrap();
    drop(server_side);

    // A message whose bytes were changed on the way ends the connection.
    let (a, b) = tokio::io::duplex(64 * 1024);
    let (k2, p2) = (key.clone(), prologue.clone());
    let server = tokio::spawn(async move {
        let mut b = b;
        let _ = inside::read_preface(&mut b).await.unwrap();
        let mut s = inside::respond(b, &k2, &p2).await.unwrap();
        let mut got = [0u8; 4];
        let first = s.read_exact(&mut got).await;
        (first.is_ok(), s.read(&mut got).await.is_err())
    });
    let (mut raw, relay_side) = tokio::io::duplex(64 * 1024);
    // The phone's side, with a relay in between that flips a bit of the
    // second transport message.
    let relay = tokio::spawn(async move {
        let mut a = a;
        let mut relay_side = relay_side;
        let mut buf = vec![0u8; 4096];
        let mut back = vec![0u8; 4096];
        let mut seen = 0usize;
        loop {
            tokio::select! {
                n = relay_side.read(&mut buf) => {
                    let n = n.unwrap();
                    if n == 0 { break; }
                    seen += n;
                    // The preface (22 bytes), the first message (50), the
                    // first transport message (22): the next is changed.
                    if seen > 22 + 50 + 22 { buf[n - 1] ^= 1; }
                    a.write_all(&buf[..n]).await.unwrap();
                }
                n = a.read(&mut back) => {
                    let n = n.unwrap();
                    if n == 0 { break; }
                    relay_side.write_all(&back[..n]).await.unwrap();
                }
            }
        }
    });
    let preface = Preface::Pair { code: "c".into() };
    assert_eq!(preface.to_line().len(), 22);
    let mut s = inside::initiate(&mut raw, &preface, &key, &prologue)
        .await
        .unwrap();
    s.write_all(b"good").await.unwrap();
    s.flush().await.unwrap();
    s.write_all(b"evil").await.unwrap();
    s.flush().await.unwrap();
    assert_eq!(server.await.unwrap(), (true, true));
    relay.abort();
}

#[test]
fn a_preface_is_read_strictly() {
    let good = Preface::Phone {
        id: "ph_1".into(),
        generation: 3,
    };
    let line = good.to_line();
    assert_eq!(line, b"{\"link\":1,\"phone\":\"ph_1\",\"gen\":3}\n");
    assert_eq!(Preface::parse(&line[..line.len() - 1]).unwrap(), good);
    assert_eq!(
        Preface::Pair { code: "ph_2".into() }.to_line(),
        b"{\"link\":1,\"pair\":\"ph_2\"}\n"
    );
    for bad in [
        &br#"{"link":2,"pair":"ph_2"}"#[..],
        br#"{"link":1}"#,
        br#"{"link":1,"phone":"ph_1"}"#,
        br#"{"link":1,"phone":"ph_1","gen":1,"pair":"x"}"#,
        br#"{"link":1,"pair":"ph_2","x":1}"#,
        br#"{"link":1,"pair":"a b"}"#,
        b"GET / HTTP/1.1",
    ] {
        assert!(Preface::parse(bad).is_err(), "{}", String::from_utf8_lossy(bad));
    }
}

// ------------------------------------------------------------ added checks

/// The home refuses a first message that carries a payload: the pattern's
/// first message is the ephemeral key and the tag alone.
#[tokio::test]
async fn a_first_message_with_a_payload_is_refused() {
    let key = Secret::random().unwrap();
    let prologue = b"p".to_vec();
    let (mut a, b) = tokio::io::duplex(64 * 1024);
    let (k2, p2) = (key.clone(), prologue.clone());
    let home = tokio::spawn(async move {
        let mut b = b;
        let _ = inside::read_preface(&mut b).await.unwrap();
        inside::respond(b, &k2, &p2).await.map(|_| ())
    });
    let mut initiator = homesm_noise::Initiator::new(inside::HASH, key.expose(), &prologue, [3; 32]);
    let m1 = initiator.write_message(&[0; 4]).unwrap();
    assert_eq!(m1.len(), 52);
    let mut bytes = Preface::Pair { code: "c".into() }.to_line();
    bytes.extend_from_slice(&(m1.len() as u16).to_be_bytes());
    bytes.extend_from_slice(&m1);
    a.write_all(&bytes).await.unwrap();
    assert!(matches!(within(home).await.unwrap(), Err(Error::Framing(_))));
}

/// The connection ending inside a transport message is an error, never a
/// clean end that would cut an answer short unseen.
#[tokio::test]
async fn an_end_inside_a_message_is_an_error() {
    let key = Secret::random().unwrap();
    let prologue = b"p".to_vec();
    let (a, b) = tokio::io::duplex(64 * 1024);
    let (k2, p2) = (key.clone(), prologue.clone());
    let home = tokio::spawn(async move {
        let mut b = b;
        let _ = inside::read_preface(&mut b).await.unwrap();
        let mut s = inside::respond(b, &k2, &p2).await.unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).await
    });
    let preface = Preface::Pair { code: "c".into() };
    let (mut raw, relay) = tokio::io::duplex(64 * 1024);
    // The phone's bytes pass a relay that cuts its last transport message short.
    let pass = tokio::spawn(async move {
        let (mut a, mut relay) = (a, relay);
        let mut buf = vec![0u8; 4096];
        let mut back = vec![0u8; 4096];
        let mut seen = 0usize;
        loop {
            tokio::select! {
                n = relay.read(&mut buf) => {
                    let n = n.unwrap();
                    if n == 0 { break; }
                    seen += n;
                    // The preface (22), the first message (50); then the
                    // transport message is let through but its last 5 bytes.
                    if seen > 22 + 50 {
                        a.write_all(&buf[..n - 5]).await.unwrap();
                        break;
                    }
                    a.write_all(&buf[..n]).await.unwrap();
                }
                n = a.read(&mut back) => {
                    let n = n.unwrap();
                    if n == 0 { break; }
                    relay.write_all(&back[..n]).await.unwrap();
                }
            }
        }
    });
    let mut s = inside::initiate(&mut raw, &preface, &key, &prologue)
        .await
        .unwrap();
    s.write_all(b"a whole request").await.unwrap();
    s.flush().await.unwrap();
    within(pass).await.unwrap();
    let read = within(home).await.unwrap();
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
}

/// Both ends of a pairing connection show the same six digits.
#[tokio::test]
async fn the_comparison_code_is_the_same_on_both_ends() {
    let key = Secret::random().unwrap();
    let (a, b) = tokio::io::duplex(64 * 1024);
    let k2 = key.clone();
    let home = tokio::spawn(async move {
        let mut b = b;
        let _ = inside::read_preface(&mut b).await.unwrap();
        let s = inside::respond(b, &k2, b"p").await.unwrap();
        inside::comparison(s.handshake_hash()).unwrap()
    });
    let s = inside::initiate(a, &Preface::Pair { code: "c".into() }, &key, b"p")
        .await
        .unwrap();
    let mine = inside::comparison(s.handshake_hash()).unwrap();
    assert_eq!(mine.len(), 6);
    assert!(mine.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(within(home).await.unwrap(), mine);
    // A fixed hash, against OpenSSL through Node.js 24: hkdfSync("sha512",
    // 64 zero bytes, empty salt, the info, 64), the first word below the bound.
    assert_eq!(inside::comparison(&[0u8; 64]).unwrap(), "208771");
}

#[test]
fn a_name_holds_letters_digits_spaces_and_common_punctuation_only() {
    assert_eq!(
        inside::clean_name("  Amy's Pixel 9 (work) ").as_deref(),
        Some("Amy's Pixel 9 (work)")
    );
    assert_eq!(inside::clean_name("Телефон Мії").as_deref(), Some("Телефон Мії"));
    for bad in [
        "",
        "   ",
        "a\u{0007}b",
        "a\u{202E}b",
        "a\u{200B}b",
        "a\u{2066}b",
        "a\u{FEFF}b",
        "a\u{00A0}b",
        "a\tb",
        "e\u{0301}",
        "<script>",
        "a`b",
        "a|b",
    ] {
        assert_eq!(inside::clean_name(bad), None, "{bad:?}");
    }
    assert!(inside::clean_name(&"a".repeat(64)).is_some());
    assert!(inside::clean_name(&"a".repeat(65)).is_none());
}
