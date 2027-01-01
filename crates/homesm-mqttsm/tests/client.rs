//! HomeSM's own MQTT client (homesm-mqtt, feature `client`) against mqttsm:
//! messages both ways, a refused login, the broker going away and coming
//! back, and the machine's own socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::Duration;

use homesm_mqtt::client::{self, Address, Error, Event, Options};
use homesm_mqttsm::{AccountConfig, Broker, Limits, Rules, Settings, sha256_secret};
use tokio::task::LocalSet;

const PASSWORD: &str = "a-random-password-of-32-bytes-at-least";

fn settings(listen: SocketAddr, unix: Option<std::path::PathBuf>) -> Settings {
    Settings {
        listen: vec![listen],
        unix,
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

/// Runs a broker until the returned sender is used or dropped.
async fn broker(
    s: Settings,
) -> (
    SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let b = Broker::bind(s).await.unwrap();
    let addr = b.local_addrs()[0];
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::task::spawn_local(b.run(async {
        let _ = stopped.await;
    }));
    (addr, stop, task)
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

#[tokio::test(flavor = "current_thread")]
async fn messages_go_both_ways() {
    LocalSet::new()
        .run_until(async {
            let (addr, stop, task) = broker(settings("127.0.0.1:0".parse().unwrap(), None)).await;
            let (a, mut ae) = client::start(options("a", addr), 16);
            let (b, mut be) = client::start(options("b", addr), 16);
            assert_eq!(next(&mut ae).await, Event::Connected);
            assert_eq!(next(&mut be).await, Event::Connected);
            a.try_subscribe_many(vec!["tele/+/STATE".into(), "stat/#".into()])
                .unwrap();
            // A round trip through the broker, so the subscription is in place.
            a.try_publish("stat/x".into(), b"ready".to_vec(), false).unwrap();
            let Event::Message(m) = next(&mut ae).await else {
                panic!()
            };
            assert_eq!(m.topic, "stat/x");
            b.try_publish("tele/plug/STATE".into(), b"{\"POWER\":\"ON\"}".to_vec(), true)
                .unwrap();
            let Event::Message(m) = next(&mut ae).await else {
                panic!()
            };
            assert_eq!(
                (m.topic.as_str(), m.payload.as_slice(), m.retain),
                ("tele/plug/STATE", &b"{\"POWER\":\"ON\"}"[..], false)
            );
            // A new subscription gets the retained message, flagged.
            let (c, mut ce) = client::start(options("c", addr), 16);
            assert_eq!(next(&mut ce).await, Event::Connected);
            c.try_subscribe_many(vec!["tele/#".into()]).unwrap();
            let Event::Message(m) = next(&mut ce).await else {
                panic!()
            };
            assert!(m.retain);
            drop((a, b, c));
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_wrong_password_is_refused_with_its_code() {
    LocalSet::new()
        .run_until(async {
            let (addr, stop, task) = broker(settings("127.0.0.1:0".parse().unwrap(), None)).await;
            let good = options("t", addr);
            assert_eq!(client::try_connect(&good).await, Ok(()));
            let bad = good.clone().credentials("module", "wrong");
            let e = client::try_connect(&bad).await.unwrap_err();
            assert_eq!(e, Error::Refused(4));
            assert!(e.plain("hub:1883").contains("refused the user name or password"));
            let none = Options::new(
                "n",
                Address::Tcp {
                    host: "127.0.0.1".into(),
                    port: 1,
                },
            );
            assert!(matches!(
                client::try_connect(&none).await,
                Err(Error::Io(_) | Error::Timeout)
            ));
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn the_client_connects_again_when_the_broker_comes_back() {
    LocalSet::new()
        .run_until(async {
            let (addr, stop, task) = broker(settings("127.0.0.1:0".parse().unwrap(), None)).await;
            let (c, mut ev) = client::start(options("again", addr), 16);
            assert_eq!(next(&mut ev).await, Event::Connected);
            let _ = stop.send(());
            let _ = task.await;
            assert!(matches!(next(&mut ev).await, Event::Lost(_)));
            // The same port again, a little later.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let (_, stop, task) = broker(settings(addr, None)).await;
            let mut connected = false;
            for _ in 0..4 {
                match next(&mut ev).await {
                    Event::Connected => {
                        connected = true;
                        break;
                    }
                    Event::Lost(_) => {}
                    other => panic!("{other:?}"),
                }
            }
            assert!(connected, "connected again");
            c.try_subscribe_many(vec!["x".into()]).unwrap();
            c.try_publish("x".into(), b"back".to_vec(), false).unwrap();
            let Event::Message(m) = next(&mut ev).await else {
                panic!()
            };
            assert_eq!(m.payload, b"back");
            drop(c);
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn the_machines_own_socket_needs_no_password() {
    LocalSet::new()
        .run_until(async {
            let dir = std::env::temp_dir().join(format!("mqttsm-sock-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let sock = dir.join("mqttsm.sock");
            let (_, stop, task) = broker(settings("127.0.0.1:0".parse().unwrap(), Some(sock.clone()))).await;
            let (c, mut ev) = client::start(Options::new("local", Address::Unix(sock)), 16);
            assert_eq!(next(&mut ev).await, Event::Connected);
            c.try_subscribe_many(vec!["#".into()]).unwrap();
            c.try_publish("anything".into(), b"1".to_vec(), false).unwrap();
            let Event::Message(m) = next(&mut ev).await else {
                panic!()
            };
            assert_eq!(m.topic, "anything");
            drop(c);
            let _ = stop.send(());
            let _ = task.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}

/// The control topic: HomeSM's own modules (on the machine's socket) reach
/// it; a network client, even one allowed everything else, does not.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn only_the_machines_own_clients_reach_the_control_topic() {
    LocalSet::new()
        .run_until(async {
            let dir = std::env::temp_dir().join(format!("mqttsm-control-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let sock = dir.join("mqttsm.sock");
            let mut b = Broker::bind(settings("127.0.0.1:0".parse().unwrap(), Some(sock.clone())))
                .await
                .unwrap();
            let mut requests = b.control_requests();
            let handle = b.handle();
            let addr = b.local_addrs()[0];
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::task::spawn_local(b.run(async {
                let _ = stopped.await;
            }));
            // A network client allowed '#' publishes and subscribes there in vain.
            let (net, mut ne) = client::start(options("net", addr), 16);
            assert_eq!(next(&mut ne).await, Event::Connected);
            net.try_subscribe_many(vec!["$CONTROL/#".into(), "seen".into()])
                .unwrap();
            net.try_publish(homesm_mqtt::control::TOPIC.into(), b"{}".to_vec(), false)
                .unwrap();
            net.try_publish("seen".into(), b"x".to_vec(), false).unwrap();
            let Event::Message(m) = next(&mut ne).await else {
                panic!()
            };
            assert_eq!(m.topic, "seen", "only its own message came back");
            assert!(requests.try_recv().is_err(), "nothing reached the module role");
            // A local client's request reaches it, and an answer reaches the local client.
            let reply = format!("{}local", homesm_mqtt::control::REPLY);
            let (local, mut le) = client::start(Options::new("local", Address::Unix(sock.clone())), 16);
            assert_eq!(next(&mut le).await, Event::Connected);
            local.try_subscribe_many(vec![reply.clone()]).unwrap();
            local
                .try_publish(
                    homesm_mqtt::control::TOPIC.into(),
                    b"{\"request\":1}".to_vec(),
                    false,
                )
                .unwrap();
            let got = tokio::time::timeout(Duration::from_secs(5), requests.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(got, b"{\"request\":1}");
            handle.publish(&reply, b"{\"ok\":true}");
            let Event::Message(m) = next(&mut le).await else {
                panic!()
            };
            assert_eq!(
                (m.topic.as_str(), m.payload.as_slice()),
                (reply.as_str(), &b"{\"ok\":true}"[..])
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(300), ne.recv())
                    .await
                    .is_err(),
                "the network client heard nothing"
            );
            drop((net, local));
            let _ = stop.send(());
            let _ = task.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await;
}
