//! The broker over real sockets, driven by a small client made of
//! homesm-mqtt's packets.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use homesm_mqtt::{
    self as mqtt, Ack, Connect, Disconnect, Packet, Properties, Publish, QoS, SubOptions, Subscribe,
    SubscribeFilter, Version, Will, reason,
};
use homesm_mqttsm::{AccountConfig, Broker, Limits, Rules, Settings, sha256_secret};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::LocalSet;

const PASSWORD: &[u8] = b"a-random-password-of-32-bytes-at-least";

fn settings(limits: Limits) -> Settings {
    Settings {
        listen: vec!["127.0.0.1:0".parse().unwrap()],
        unix: None,
        data: None,
        limits,
        rules: Rules::default(),
        accounts: vec![
            AccountConfig {
                name: "all".into(),
                password: sha256_secret(PASSWORD),
                publish: vec!["#".into()],
                subscribe: vec!["#".into()],
                max_packet: None,
                note: String::new(),
            },
            AccountConfig {
                name: "plug".into(),
                password: sha256_secret(PASSWORD),
                publish: vec!["tele/%c/#".into(), "stat/%c/#".into()],
                subscribe: vec!["cmnd/%c/#".into()],
                max_packet: None,
                note: String::new(),
            },
        ],
    }
}

async fn with_broker<F, Fut>(limits: Limits, test: F)
where
    F: FnOnce(SocketAddr) -> Fut,
    Fut: Future<Output = ()>,
{
    LocalSet::new()
        .run_until(async move {
            let broker = Broker::bind(settings(limits)).await.unwrap();
            let addr = broker.local_addrs()[0];
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::task::spawn_local(broker.run(async {
                let _ = stopped.await;
            }));
            test(addr).await;
            let _ = stop.send(());
            let _ = task.await;
        })
        .await;
}

/// What the client read, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Got {
    ConnAck {
        present: bool,
        code: u8,
    },
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: QoS,
        retain: bool,
        dup: bool,
        pid: u16,
    },
    PubAck(u16, u8),
    PubRec(u16, u8),
    PubRel(u16),
    PubComp(u16),
    SubAck(Vec<u8>),
    UnsubAck(Vec<u8>),
    PingResp,
    Disconnect(u8),
    Other,
}

fn own(p: &Packet<'_>) -> Got {
    match p {
        Packet::ConnAck(a) => Got::ConnAck {
            present: a.session_present,
            code: a.code,
        },
        Packet::Publish(p) => Got::Publish {
            topic: p.topic.into(),
            payload: p.payload.to_vec(),
            qos: p.qos,
            retain: p.retain,
            dup: p.dup,
            pid: p.packet_id,
        },
        Packet::PubAck(a) => Got::PubAck(a.packet_id, a.code),
        Packet::PubRec(a) => Got::PubRec(a.packet_id, a.code),
        Packet::PubRel(a) => Got::PubRel(a.packet_id),
        Packet::PubComp(a) => Got::PubComp(a.packet_id),
        Packet::SubAck(s) => Got::SubAck(s.codes.to_vec()),
        Packet::UnsubAck(u) => Got::UnsubAck(u.codes.to_vec()),
        Packet::PingResp => Got::PingResp,
        Packet::Disconnect(d) => Got::Disconnect(d.code),
        _ => Got::Other,
    }
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
    v: Version,
}

impl Client {
    async fn open(addr: SocketAddr, v: Version) -> Client {
        Client {
            s: TcpStream::connect(addr).await.unwrap(),
            buf: Vec::new(),
            v,
        }
    }

    async fn send(&mut self, p: &Packet<'_>) {
        let mut out = Vec::new();
        mqtt::encode(p, self.v, &mut out).unwrap();
        self.s.write_all(&out).await.unwrap();
    }

    async fn raw(&mut self, bytes: &[u8]) {
        self.s.write_all(bytes).await.unwrap();
    }

    /// The next packet, or `None` when the broker closed the connection or
    /// nothing came within `wait`.
    async fn recv_within(&mut self, wait: Duration) -> Option<Got> {
        loop {
            if let Ok(Some(n)) = mqtt::frame_len(&self.buf, usize::MAX)
                && n <= self.buf.len()
            {
                let got = own(&mqtt::decode(&self.buf[..n], Some(self.v)).unwrap());
                self.buf.drain(..n);
                return Some(got);
            }
            let mut chunk = [0u8; 4096];
            match tokio::time::timeout(wait, self.s.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    async fn recv(&mut self) -> Option<Got> {
        self.recv_within(Duration::from_secs(3)).await
    }

    /// True when the broker closed the connection.
    async fn closed(&mut self) -> bool {
        loop {
            match self.recv_within(Duration::from_secs(5)).await {
                None => return true,
                Some(Got::Disconnect(_)) => {}
                Some(_) => {}
            }
        }
    }

    async fn subscribe(&mut self, filter: &str, qos: QoS) -> Vec<u8> {
        self.send(&Packet::Subscribe(Subscribe {
            packet_id: 1,
            properties: Properties::default(),
            filters: vec![SubscribeFilter {
                filter,
                options: SubOptions::qos(qos),
            }],
        }))
        .await;
        match self.recv().await {
            Some(Got::SubAck(codes)) => codes,
            other => panic!("no SUBACK: {other:?}"),
        }
    }

    async fn publish(&mut self, topic: &str, payload: &[u8], qos: QoS, retain: bool, pid: u16) {
        self.send(&Packet::Publish(Publish {
            dup: false,
            qos,
            retain,
            topic,
            packet_id: if qos == QoS::AtMostOnce { 0 } else { pid },
            properties: Properties::default(),
            payload,
        }))
        .await;
    }
}

fn login<'a>(v: Version, id: &'a str, user: Option<&'a str>, clean: bool) -> Connect<'a> {
    Connect {
        version: v,
        clean_start: clean,
        keep_alive: 60,
        properties: Properties::default(),
        client_id: id,
        will: None,
        username: user,
        password: user.map(|_| PASSWORD),
    }
}

async fn connect(addr: SocketAddr, c: &Connect<'_>) -> (Client, Got) {
    let mut cl = Client::open(addr, c.version).await;
    cl.send(&Packet::Connect(Box::new(c.clone()))).await;
    let ack = cl.recv().await.expect("a CONNACK");
    (cl, ack)
}

async fn connected(addr: SocketAddr, v: Version, id: &str) -> Client {
    let (cl, ack) = connect(addr, &login(v, id, Some("all"), true)).await;
    assert_eq!(
        ack,
        Got::ConnAck {
            present: false,
            code: 0
        }
    );
    cl
}

#[tokio::test(flavor = "current_thread")]
async fn a_client_without_a_login_or_with_a_wrong_one_is_refused() {
    with_broker(Limits::default(), |addr| async move {
        let (mut c, ack) = connect(addr, &login(Version::V311, "a", None, true)).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: reason::v311::NOT_AUTHORIZED
            }
        );
        assert!(c.closed().await);
        let mut wrong = login(Version::V5, "b", Some("all"), true);
        wrong.password = Some(b"wrong");
        let (mut c, ack) = connect(addr, &wrong).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: reason::BAD_USER_NAME_OR_PASSWORD
            }
        );
        assert!(c.closed().await);
        let (_, ack) = connect(addr, &login(Version::V5, "c", Some("nobody"), true)).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: reason::BAD_USER_NAME_OR_PASSWORD
            }
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn mqtt_3_1_gets_return_code_1() {
    with_broker(Limits::default(), |addr| async move {
        let mut c = Client::open(addr, Version::V311).await;
        let mut p = vec![
            0x10, 0, 0, 6, b'M', b'Q', b'I', b's', b'd', b'p', 3, 0x02, 0, 60, 0, 1, b'a',
        ];
        p[1] = (p.len() - 2) as u8;
        c.raw(&p).await;
        assert_eq!(
            c.recv().await,
            Some(Got::ConnAck {
                present: false,
                code: 1
            })
        );
        assert!(c.closed().await);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn messages_flow_at_every_qos_in_both_versions() {
    with_broker(Limits::default(), |addr| async move {
        for (sv, pv) in [(Version::V311, Version::V5), (Version::V5, Version::V311)] {
            let mut sub = connected(addr, sv, "sub").await;
            let mut pubr = connected(addr, pv, "pub").await;
            assert_eq!(sub.subscribe("x/#", QoS::ExactlyOnce).await, vec![2]);
            pubr.publish("x/0", b"zero", QoS::AtMostOnce, false, 0).await;
            pubr.publish("x/1", b"one", QoS::AtLeastOnce, false, 11).await;
            assert_eq!(pubr.recv().await, Some(Got::PubAck(11, 0)));
            pubr.publish("x/2", b"two", QoS::ExactlyOnce, false, 12).await;
            assert_eq!(pubr.recv().await, Some(Got::PubRec(12, 0)));
            pubr.send(&Packet::PubRel(Ack::new(12))).await;
            assert_eq!(pubr.recv().await, Some(Got::PubComp(12)));
            let Some(Got::Publish { topic, qos, .. }) = sub.recv().await else {
                panic!()
            };
            assert_eq!((topic.as_str(), qos), ("x/0", QoS::AtMostOnce));
            let Some(Got::Publish { topic, qos, pid, .. }) = sub.recv().await else {
                panic!()
            };
            assert_eq!((topic.as_str(), qos), ("x/1", QoS::AtLeastOnce));
            sub.send(&Packet::PubAck(Ack::new(pid))).await;
            let Some(Got::Publish {
                topic,
                qos,
                pid,
                payload,
                ..
            }) = sub.recv().await
            else {
                panic!()
            };
            assert_eq!(
                (topic.as_str(), qos, payload.as_slice()),
                ("x/2", QoS::ExactlyOnce, &b"two"[..])
            );
            sub.send(&Packet::PubRec(Ack::new(pid))).await;
            assert_eq!(sub.recv().await, Some(Got::PubRel(pid)));
            sub.send(&Packet::PubComp(Ack::new(pid))).await;
            sub.send(&Packet::PingReq).await;
            assert_eq!(sub.recv().await, Some(Got::PingResp));
            sub.send(&Packet::Disconnect(Disconnect {
                code: 0,
                properties: Properties::default(),
            }))
            .await;
            pubr.send(&Packet::Disconnect(Disconnect {
                code: 0,
                properties: Properties::default(),
            }))
            .await;
            assert!(sub.closed().await);
            assert!(pubr.closed().await);
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_subscriber_gets_two_thousand_retained_configs_through_one_socket() {
    with_broker(Limits::default(), |addr| async move {
        let mut p = connected(addr, Version::V311, "z2m").await;
        let payload = vec![b'c'; 640];
        for i in 0..2000 {
            p.publish(
                &format!("homeassistant/sensor/d{i}/config"),
                &payload,
                QoS::AtMostOnce,
                true,
                0,
            )
            .await;
        }
        // A round trip, so every publish was handled.
        p.send(&Packet::PingReq).await;
        assert_eq!(p.recv().await, Some(Got::PingResp));
        let mut s = connected(addr, Version::V5, "consumer").await;
        assert_eq!(s.subscribe("homeassistant/#", QoS::AtMostOnce).await, vec![0]);
        let mut n = 0;
        while let Some(Got::Publish {
            retain, payload: got, ..
        }) = s.recv_within(Duration::from_secs(2)).await
        {
            assert!(retain);
            assert_eq!(got.len(), 640);
            n += 1;
        }
        assert_eq!(n, 2000);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_will_is_published_when_a_client_vanishes() {
    with_broker(Limits::default(), |addr| async move {
        let mut s = connected(addr, Version::V311, "watcher").await;
        s.subscribe("tele/+/LWT", QoS::AtMostOnce).await;
        let mut c = login(Version::V311, "plug-1", Some("plug"), true);
        c.will = Some(Will {
            qos: QoS::AtMostOnce,
            retain: true,
            properties: Properties::default(),
            topic: "tele/plug-1/LWT",
            payload: b"Offline",
        });
        let (plug, ack) = connect(addr, &c).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: 0
            }
        );
        drop(plug);
        let Some(Got::Publish { topic, payload, .. }) = s.recv().await else {
            panic!("no will")
        };
        assert_eq!(
            (topic.as_str(), payload.as_slice()),
            ("tele/plug-1/LWT", &b"Offline"[..])
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_will_on_a_topic_the_account_may_not_use_refuses_the_login() {
    with_broker(Limits::default(), |addr| async move {
        let mut c = login(Version::V5, "plug-2", Some("plug"), true);
        c.will = Some(Will {
            qos: QoS::AtMostOnce,
            retain: false,
            properties: Properties::default(),
            topic: "other/plug-2",
            payload: b"x",
        });
        let (_, ack) = connect(addr, &c).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: reason::NOT_AUTHORIZED
            }
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn permissions_follow_the_account_with_its_client_id() {
    with_broker(Limits::default(), |addr| async move {
        let (mut plug, _) = connect(addr, &login(Version::V5, "plug-3", Some("plug"), true)).await;
        assert_eq!(plug.subscribe("cmnd/plug-3/#", QoS::AtMostOnce).await, vec![0]);
        assert_eq!(
            plug.subscribe("cmnd/plug-4/#", QoS::AtMostOnce).await,
            vec![reason::NOT_AUTHORIZED]
        );
        plug.publish("tele/plug-3/STATE", b"{}", QoS::AtLeastOnce, false, 5)
            .await;
        assert_eq!(plug.recv().await, Some(Got::PubAck(5, 0)));
        plug.publish("tele/plug-4/STATE", b"{}", QoS::AtLeastOnce, false, 6)
            .await;
        assert_eq!(plug.recv().await, Some(Got::PubAck(6, reason::NOT_AUTHORIZED)));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_second_connection_with_the_same_id_takes_over() {
    with_broker(Limits::default(), |addr| async move {
        let mut first = connected(addr, Version::V5, "same").await;
        let _second = connected(addr, Version::V5, "same").await;
        assert_eq!(
            first.recv().await,
            Some(Got::Disconnect(reason::SESSION_TAKEN_OVER))
        );
        assert!(first.closed().await);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_persistent_session_gets_what_came_while_it_was_away() {
    with_broker(Limits::default(), |addr| async move {
        let (mut s, ack) = connect(addr, &login(Version::V311, "keeper", Some("all"), false)).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: 0
            }
        );
        s.subscribe("q", QoS::AtLeastOnce).await;
        s.send(&Packet::Disconnect(Disconnect {
            code: 0,
            properties: Properties::default(),
        }))
        .await;
        assert!(s.closed().await);
        let mut p = connected(addr, Version::V311, "p").await;
        p.publish("q", b"while away", QoS::AtLeastOnce, false, 1).await;
        assert_eq!(p.recv().await, Some(Got::PubAck(1, 0)));
        let (mut s, ack) = connect(addr, &login(Version::V311, "keeper", Some("all"), false)).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: true,
                code: 0
            }
        );
        let Some(Got::Publish { payload, .. }) = s.recv().await else {
            panic!()
        };
        assert_eq!(payload, b"while away");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_silent_client_is_dropped_after_one_and_a_half_keep_alives() {
    with_broker(Limits::default(), |addr| async move {
        let mut c = login(Version::V5, "sleepy", Some("all"), true);
        c.keep_alive = 1;
        let (mut cl, ack) = connect(addr, &c).await;
        assert_eq!(
            ack,
            Got::ConnAck {
                present: false,
                code: 0
            }
        );
        let start = tokio::time::Instant::now();
        assert_eq!(
            cl.recv_within(Duration::from_secs(4)).await,
            Some(Got::Disconnect(reason::KEEP_ALIVE_TIMEOUT))
        );
        assert!(start.elapsed() >= Duration::from_millis(1400));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn topic_aliases_from_a_client_are_resolved() {
    with_broker(Limits::default(), |addr| async move {
        let mut s = connected(addr, Version::V311, "s").await;
        s.subscribe("long/topic/name", QoS::AtMostOnce).await;
        let mut p = connected(addr, Version::V5, "p").await;
        let props = Properties {
            topic_alias: Some(3),
            ..Properties::default()
        };
        for (topic, payload) in [("long/topic/name", &b"1"[..]), ("", &b"2"[..])] {
            p.send(&Packet::Publish(Publish {
                dup: false,
                qos: QoS::AtMostOnce,
                retain: false,
                topic,
                packet_id: 0,
                properties: props.clone(),
                payload,
            }))
            .await;
        }
        for want in [b"1", b"2"] {
            let Some(Got::Publish { topic, payload, .. }) = s.recv().await else {
                panic!()
            };
            assert_eq!(
                (topic.as_str(), payload.as_slice()),
                ("long/topic/name", &want[..])
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_packet_over_the_limit_ends_the_connection() {
    let limits = Limits {
        packet: 1024,
        ..Limits::default()
    };
    with_broker(limits, |addr| async move {
        let mut p = connected(addr, Version::V5, "big").await;
        p.publish("t", &[0u8; 2000], QoS::AtMostOnce, false, 0).await;
        assert_eq!(p.recv().await, Some(Got::Disconnect(reason::PACKET_TOO_LARGE)));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_flooding_client_is_slowed_then_disconnected() {
    let limits = Limits {
        rate: 20,
        burst: 5,
        flood_grace: Duration::from_millis(500),
        ..Limits::default()
    };
    with_broker(limits, |addr| async move {
        let mut s = connected(addr, Version::V311, "s").await;
        s.subscribe("f", QoS::AtMostOnce).await;
        let mut p = connected(addr, Version::V5, "flood").await;
        let start = tokio::time::Instant::now();
        for _ in 0..200 {
            p.publish("f", b"x", QoS::AtMostOnce, false, 0).await;
        }
        assert_eq!(
            p.recv_within(Duration::from_secs(5)).await,
            Some(Got::Disconnect(reason::MESSAGE_RATE_TOO_HIGH))
        );
        let mut n = 0;
        while let Some(Got::Publish { .. }) = s.recv_within(Duration::from_millis(300)).await {
            n += 1;
        }
        let secs = start.elapsed().as_secs_f64();
        // The burst and then 20 a second, not 200 at once.
        assert!(n < 5 + (secs * 20.0) as usize + 5, "{n} messages in {secs:.1} s");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn retained_messages_and_a_persistent_session_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("mqttsm-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = |dir: std::path::PathBuf, phase: u8| async move {
        LocalSet::new()
            .run_until(async move {
                let mut s = settings(Limits::default());
                s.data = Some(dir);
                let broker = Broker::bind(s).await.unwrap();
                assert_eq!(broker.loaded, None);
                let addr = broker.local_addrs()[0];
                let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
                let task = tokio::task::spawn_local(broker.run(async {
                    let _ = stopped.await;
                }));
                if phase == 0 {
                    let mut p = connected(addr, Version::V311, "p").await;
                    p.publish("hall/temp", b"21.5", QoS::AtLeastOnce, true, 1).await;
                    assert_eq!(p.recv().await, Some(Got::PubAck(1, 0)));
                    let (mut k, _) = connect(addr, &login(Version::V311, "keeper", Some("all"), false)).await;
                    k.subscribe("alerts/#", QoS::AtLeastOnce).await;
                } else {
                    let mut s = connected(addr, Version::V5, "reader").await;
                    s.subscribe("hall/#", QoS::AtMostOnce).await;
                    let Some(Got::Publish {
                        topic,
                        payload,
                        retain,
                        ..
                    }) = s.recv().await
                    else {
                        panic!("the retained message did not come back")
                    };
                    assert_eq!(
                        (topic.as_str(), payload.as_slice(), retain),
                        ("hall/temp", &b"21.5"[..], true)
                    );
                    let (_k, ack) = connect(addr, &login(Version::V311, "keeper", Some("all"), false)).await;
                    assert_eq!(
                        ack,
                        Got::ConnAck {
                            present: true,
                            code: 0
                        },
                        "the session came back"
                    );
                }
                let _ = stop.send(());
                let _ = task.await;
            })
            .await;
    };
    run(dir.clone(), 0).await;
    run(dir.clone(), 1).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn garbage_ends_only_its_own_connection() {
    with_broker(Limits::default(), |addr| async move {
        let mut good = connected(addr, Version::V311, "good").await;
        good.subscribe("t", QoS::AtMostOnce).await;
        // Before CONNECT, and after it.
        let mut early = Client::open(addr, Version::V311).await;
        early.raw(&[0x30, 0xff, 0xff, 0xff, 0xff, 0x7f]).await;
        assert!(early.closed().await);
        let mut late = connected(addr, Version::V5, "late").await;
        late.raw(&[0x62, 0x02, 0x00]).await;
        assert!(late.closed().await);
        let mut p = connected(addr, Version::V311, "p").await;
        p.publish("t", b"still here", QoS::AtMostOnce, false, 0).await;
        let Some(Got::Publish { payload, .. }) = good.recv().await else {
            panic!()
        };
        assert_eq!(payload, b"still here");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn topic_aliases_are_used_towards_a_client_that_allows_them() {
    with_broker(Limits::default(), |addr| async move {
        let mut c = login(Version::V5, "aliased", Some("all"), true);
        c.properties.topic_alias_maximum = Some(1);
        let (mut s, _) = connect(addr, &c).await;
        s.subscribe("al/#", QoS::AtMostOnce).await;
        let mut p = connected(addr, Version::V311, "p").await;
        for t in ["al/one", "al/one", "al/two"] {
            p.publish(t, b"x", QoS::AtMostOnce, false, 0).await;
        }
        let mut topics = Vec::new();
        for _ in 0..3 {
            let Some(Got::Publish { topic, .. }) = s.recv().await else {
                panic!()
            };
            topics.push(topic);
        }
        // The first sets alias 1, the second uses it, the third has no room.
        assert_eq!(topics, vec!["al/one", "", "al/two"]);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_later_protocol_version_gets_mqtt5s_reason() {
    with_broker(Limits::default(), |addr| async move {
        let mut c = Client::open(addr, Version::V5).await;
        let mut p = vec![
            0x10, 0, 0, 4, b'M', b'Q', b'T', b'T', 6, 0x02, 0, 60, 0, 0, 1, b'a',
        ];
        p[1] = (p.len() - 2) as u8;
        c.raw(&p).await;
        assert_eq!(
            c.recv().await,
            Some(Got::ConnAck {
                present: false,
                code: reason::UNSUPPORTED_PROTOCOL_VERSION
            })
        );
        assert!(c.closed().await);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_response_topic_with_a_wildcard_is_a_protocol_error() {
    with_broker(Limits::default(), |addr| async move {
        let mut p = connected(addr, Version::V5, "rt").await;
        p.send(&Packet::Publish(Publish {
            dup: false,
            qos: QoS::AtMostOnce,
            retain: false,
            topic: "req",
            packet_id: 0,
            properties: Properties {
                response_topic: Some("reply/+"),
                ..Properties::default()
            },
            payload: b"x",
        }))
        .await;
        assert_eq!(p.recv().await, Some(Got::Disconnect(reason::PROTOCOL_ERROR)));
    })
    .await;
}
