//! MQTT over TLS: HomeSM's own client through a TLS bridge made here (a local
//! TCP port whose every connection is carried over TLS to the broker's TLS
//! port), against a client of the plain port; messages larger than a TLS
//! record both ways; a wrong login refused in words; a client that speaks no
//! TLS; the certificate replaced while the port runs; files read again when
//! they change.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use homesm_mqtt::client::{self, Address, Error, Event, Options};
use homesm_mqttsm::tls::{Certificate, Files};
use homesm_mqttsm::{AccountConfig, Broker, Handle, Limits, Rules, Settings, sha256_secret};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::LocalSet;
use tokio_rustls::TlsConnector;

const A: &str = include_str!("certs/a.pem");
const A_KEY: &str = include_str!("certs/a.key.pem");
const B: &str = include_str!("certs/b.pem");
const B_KEY: &str = include_str!("certs/b.key.pem");
const PASSWORD: &str = "a-random-password-of-32-bytes-at-least";

fn settings() -> Settings {
    Settings {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        unix: None,
        data: None,
        limits: Limits::default(),
        rules: Rules::default(),
        accounts: vec![AccountConfig {
            name: "module".into(),
            password: sha256_secret(PASSWORD.as_bytes()),
            publish: vec!["#".into()],
            subscribe: vec!["#".into()],
            max_packet: None,
            note: String::new(),
        }],
    }
}

/// A broker running until the sender is used or dropped, its plain port and
/// its handle.
async fn broker() -> (
    SocketAddr,
    Handle,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let b = Broker::bind(settings()).await.unwrap();
    let addr = b.local_addrs()[0];
    let handle = b.handle();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::task::spawn_local(b.run(async {
        let _ = stopped.await;
    }));
    (addr, handle, stop, task)
}

fn connector(trusted: &[&str]) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    for pem in trusted {
        roots
            .add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap())
            .unwrap();
    }
    let config = homesm_tls::Link::Outside
        .client()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

/// A local TCP port whose every connection is carried over TLS to `tls`,
/// trusting `trusted`.
async fn bridge(tls: SocketAddr, trusted: &'static [&'static str]) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let c = connector(trusted);
    tokio::task::spawn_local(async move {
        loop {
            let Ok((mut plain, _)) = l.accept().await else {
                return;
            };
            let c = c.clone();
            tokio::task::spawn_local(async move {
                let Ok(tcp) = TcpStream::connect(tls).await else {
                    return;
                };
                let Ok(mut s) = c.connect(ServerName::try_from("localhost").unwrap(), tcp).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut plain, &mut s).await;
            });
        }
    });
    addr
}

fn options(id: &str, addr: SocketAddr) -> Options {
    Options::new(
        id,
        Address::Tcp {
            host: addr.ip().to_string(),
            port: addr.port(),
        },
    )
    .credentials("module", PASSWORD)
}

async fn next(ev: &mut client::Events) -> Event {
    tokio::time::timeout(Duration::from_secs(5), ev.recv())
        .await
        .expect("an event in time")
        .expect("the client runs")
}

/// Subscribes and waits until the subscription is in place: a round trip
/// through the broker on a topic of the client's own.
async fn subscribe(c: &client::Client, ev: &mut client::Events, topic: &str, own: &str) {
    c.try_subscribe_many(vec![topic.into(), own.into()]).unwrap();
    c.try_publish(own.into(), b"ready".to_vec(), false).unwrap();
    let Event::Message(m) = next(ev).await else {
        panic!("no round trip")
    };
    assert_eq!(m.topic, own);
}

#[tokio::test(flavor = "current_thread")]
async fn messages_cross_between_tls_and_plain_clients() {
    LocalSet::new()
        .run_until(async {
            let (plain_addr, handle, stop, task) = broker().await;
            let cert = Certificate::from_pem(A, A_KEY).unwrap();
            let port = handle.listen_tls("127.0.0.1:0".parse().unwrap(), &cert).unwrap();
            let via = bridge(port.addr(), &[A]).await;

            let (t, mut te) = client::start(options("over-tls", via), 64);
            assert_eq!(next(&mut te).await, Event::Connected);
            let (p, mut pe) = client::start(options("plain", plain_addr), 64);
            assert_eq!(next(&mut pe).await, Event::Connected);
            subscribe(&t, &mut te, "from/plain", "ready/t").await;
            subscribe(&p, &mut pe, "from/tls", "ready/p").await;

            // Larger than a TLS record (16 KiB), each way.
            let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
            t.try_publish("from/tls".into(), big.clone(), false).unwrap();
            let Event::Message(m) = next(&mut pe).await else {
                panic!()
            };
            assert_eq!((m.topic.as_str(), m.payload.len()), ("from/tls", big.len()));
            assert_eq!(m.payload, big);
            p.try_publish("from/plain".into(), big.clone(), false).unwrap();
            let Event::Message(m) = next(&mut te).await else {
                panic!()
            };
            assert_eq!(m.payload, big);

            // Many small ones, in order, none left behind in the TLS session.
            for i in 0..50u32 {
                p.try_publish("from/plain".into(), i.to_be_bytes().to_vec(), false)
                    .unwrap();
                if i % 10 == 9 {
                    tokio::task::yield_now().await;
                }
            }
            for i in 0..50u32 {
                let Event::Message(m) = next(&mut te).await else {
                    panic!()
                };
                assert_eq!(m.payload, i.to_be_bytes());
            }
            assert_eq!(handle.status().clients, 2);

            drop((t, p, port));
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_wrong_password_over_tls_is_refused_in_words() {
    LocalSet::new()
        .run_until(async {
            let (_, handle, stop, task) = broker().await;
            let cert = Certificate::from_pem(A, A_KEY).unwrap();
            let port = handle.listen_tls("127.0.0.1:0".parse().unwrap(), &cert).unwrap();
            let via = bridge(port.addr(), &[A]).await;
            let wrong = Options::new(
                "intruder",
                Address::Tcp {
                    host: "127.0.0.1".into(),
                    port: via.port(),
                },
            )
            .credentials("module", "not the password");
            // The refusal arrives (it is flushed out of the TLS session), not
            // a closed connection.
            let e = client::try_connect(&wrong).await.unwrap_err();
            assert!(matches!(e, Error::Refused(_)), "{e:?}");
            drop(port);
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_client_without_tls_is_closed_and_the_port_goes_on() {
    LocalSet::new()
        .run_until(async {
            let (_, handle, stop, task) = broker().await;
            let cert = Certificate::from_pem(A, A_KEY).unwrap();
            let port = handle.listen_tls("127.0.0.1:0".parse().unwrap(), &cert).unwrap();
            // A plain MQTT CONNECT on the TLS port.
            let mut raw = TcpStream::connect(port.addr()).await.unwrap();
            raw.write_all(&[0x10, 0x0c, 0, 4, b'M', b'Q', b'T', b'T', 4, 2, 0, 30, 0, 0])
                .await
                .unwrap();
            let mut got = Vec::new();
            let r = tokio::time::timeout(Duration::from_secs(11), raw.read_to_end(&mut got)).await;
            assert!(r.is_ok(), "the connection is closed");
            assert!(!got.starts_with(&[0x20]), "no CONNACK in the clear");
            // Garbage, then nothing: also closed.
            let mut raw = TcpStream::connect(port.addr()).await.unwrap();
            raw.write_all(&[0xff; 64]).await.unwrap();
            let r = tokio::time::timeout(Duration::from_secs(11), raw.read_to_end(&mut got)).await;
            assert!(r.is_ok());
            // A client with TLS still gets in.
            let via = bridge(port.addr(), &[A]).await;
            assert_eq!(client::try_connect(&options("after", via)).await, Ok(()));
            drop(port);
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_certificate_replaced_serves_new_connections() {
    LocalSet::new()
        .run_until(async {
            let (_, handle, stop, task) = broker().await;
            let a = Certificate::from_pem(A, A_KEY).unwrap();
            let port = handle.listen_tls("127.0.0.1:0".parse().unwrap(), &a).unwrap();
            let via = bridge(port.addr(), &[A]).await;
            let (c, mut ce) = client::start(options("before", via), 16);
            assert_eq!(next(&mut ce).await, Event::Connected);

            let b = Certificate::from_pem(B, B_KEY).unwrap();
            assert_ne!(a.sha256, b.sha256);
            port.replace(&b);
            let name = ServerName::try_from("localhost").unwrap();
            let tcp = TcpStream::connect(port.addr()).await.unwrap();
            assert!(
                connector(&[A]).connect(name.clone(), tcp).await.is_err(),
                "A no longer"
            );
            let tcp = TcpStream::connect(port.addr()).await.unwrap();
            let s = connector(&[B]).connect(name, tcp).await.unwrap();
            let shown = s.get_ref().1.peer_certificates().unwrap()[0].clone();
            assert_eq!(shown, CertificateDer::from_pem_slice(B.as_bytes()).unwrap());
            // The connection made before goes on.
            subscribe(&c, &mut ce, "x", "ready/before").await;

            drop((c, s, port));
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[test]
fn files_are_read_again_when_they_change() {
    let dir = std::env::temp_dir().join(format!("mqttsm-tls-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("c.pem"), dir.join("k.pem"));
    std::fs::write(&cert, A).unwrap();
    std::fs::write(&key, A_KEY).unwrap();
    let mut f = Files::new(cert.clone(), key.clone());
    let a = f.load().unwrap();
    assert!(f.changed().is_none(), "nothing changed");
    std::fs::write(&cert, B).unwrap();
    std::fs::write(&key, B_KEY).unwrap();
    let b = f.changed().expect("changed").unwrap();
    assert_ne!(a.sha256, b.sha256);
    assert!(f.changed().is_none());
    // A key that does not fit is an error, and read again once fixed.
    std::fs::write(&key, A_KEY).unwrap();
    assert!(f.changed().expect("changed").is_err());
    std::fs::write(&key, B_KEY).unwrap();
    assert!(f.changed().expect("changed").is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
