//! Broken input never panics the decoder, and what it accepts survives a
//! round trip: every kind of packet, mutated a hundred thousand times with a
//! fixed seed (bits flipped, bytes cut, inserted and changed, lengths made
//! wrong), and random bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use homesm_mqtt::{
    Ack, Auth, ConnAck, Connect, Disconnect, Packet, Properties, Publish, QoS, SubAck, SubOptions, Subscribe,
    SubscribeFilter, UnsubAck, Unsubscribe, Version, Will, decode, encode, frame_len,
};

/// xorshift64*: fixed and small, so a failure is the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn samples() -> Vec<(Vec<u8>, Version)> {
    let props = Properties {
        payload_format_indicator: Some(1),
        message_expiry_interval: Some(60),
        content_type: Some("text/plain"),
        response_topic: Some("r/t"),
        correlation_data: Some(b"id"),
        user_properties: vec![("k", "v")],
        ..Properties::default()
    };
    let connect = |v: Version| Connect {
        version: v,
        clean_start: false,
        keep_alive: 30,
        properties: if v == Version::V5 {
            Properties {
                session_expiry_interval: Some(60),
                receive_maximum: Some(5),
                ..Properties::default()
            }
        } else {
            Properties::default()
        },
        client_id: "client",
        will: Some(Will {
            qos: QoS::AtLeastOnce,
            retain: true,
            properties: Properties::default(),
            topic: "w/t",
            payload: b"bye",
        }),
        username: Some("u"),
        password: Some(b"p"),
    };
    let mut out = Vec::new();
    for v in [Version::V311, Version::V5] {
        let p5 = if v == Version::V5 {
            props.clone()
        } else {
            Properties::default()
        };
        let packets = vec![
            Packet::Connect(Box::new(connect(v))),
            Packet::ConnAck(ConnAck {
                session_present: true,
                code: 0,
                properties: Properties::default(),
            }),
            Packet::Publish(Publish {
                dup: true,
                qos: QoS::ExactlyOnce,
                retain: true,
                topic: "a/b/c",
                packet_id: 77,
                properties: p5.clone(),
                payload: b"{\"temperature\":21.5}",
            }),
            Packet::Publish(Publish {
                dup: false,
                qos: QoS::AtMostOnce,
                retain: false,
                topic: "t",
                packet_id: 0,
                properties: Properties::default(),
                payload: b"",
            }),
            Packet::PubAck(Ack::new(1)),
            Packet::PubRec(Ack {
                packet_id: 2,
                code: 0x10,
                properties: Properties::default(),
            }),
            Packet::PubRel(Ack::new(3)),
            Packet::PubComp(Ack::new(4)),
            Packet::Subscribe(Subscribe {
                packet_id: 5,
                properties: Properties::default(),
                filters: vec![
                    SubscribeFilter {
                        filter: "a/#",
                        options: SubOptions::qos(QoS::AtLeastOnce),
                    },
                    SubscribeFilter {
                        filter: "+/b",
                        options: SubOptions::qos(QoS::ExactlyOnce),
                    },
                ],
            }),
            Packet::SubAck(SubAck {
                packet_id: 5,
                properties: Properties::default(),
                codes: &[1, 2, 0x80],
            }),
            Packet::Unsubscribe(Unsubscribe {
                packet_id: 6,
                properties: Properties::default(),
                filters: vec!["a/#"],
            }),
            Packet::UnsubAck(UnsubAck {
                packet_id: 6,
                properties: Properties::default(),
                codes: if v == Version::V5 { &[0] } else { &[] },
            }),
            Packet::PingReq,
            Packet::PingResp,
            Packet::Disconnect(Disconnect {
                code: 0,
                properties: Properties::default(),
            }),
        ];
        for p in &packets {
            let mut b = Vec::new();
            encode(p, v, &mut b).unwrap();
            out.push((b, v));
        }
        if v == Version::V5 {
            let mut b = Vec::new();
            encode(
                &Packet::Auth(Auth {
                    code: 0x18,
                    properties: Properties {
                        authentication_method: Some("m"),
                        ..Properties::default()
                    },
                }),
                v,
                &mut b,
            )
            .unwrap();
            out.push((b, v));
        }
    }
    out
}

fn mutate(rng: &mut Rng, b: &mut Vec<u8>) {
    for _ in 0..=rng.below(3) {
        match rng.below(6) {
            0 if !b.is_empty() => {
                let i = rng.below(b.len());
                b[i] ^= 1 << rng.below(8);
            }
            1 if !b.is_empty() => {
                let i = rng.below(b.len());
                b[i] = rng.next() as u8;
            }
            2 => b.truncate(rng.below(b.len() + 1)),
            3 => {
                let i = rng.below(b.len() + 1);
                b.insert(i, rng.next() as u8);
            }
            4 if b.len() > 1 => {
                // The remaining length, made wrong.
                b[1] = rng.next() as u8;
            }
            _ => {
                let i = rng.below(b.len() + 1);
                b.splice(i..i, [0xff, 0xff, 0xff, 0x7f]);
            }
        }
    }
}

/// Decodes a whole buffer as the broker would; an accepted packet must
/// survive encoding and decoding again unchanged.
fn check(b: &[u8], v: Version) {
    let Ok(Some(n)) = frame_len(b, 1 << 20) else {
        return;
    };
    let Some(frame) = b.get(..n) else { return };
    for version in [None, Some(v)] {
        if let Ok(p) = decode(frame, version) {
            let pv = match &p {
                Packet::Connect(c) => c.version,
                _ => v,
            };
            let mut again = Vec::new();
            encode(&p, pv, &mut again).unwrap_or_else(|e| panic!("{p:?} decoded but does not encode: {e}"));
            let back =
                decode(&again, Some(pv)).unwrap_or_else(|e| panic!("{p:?} re-encoded does not decode: {e}"));
            assert_eq!(back, p);
        }
    }
}

#[test]
fn mutated_packets_never_panic_and_what_is_accepted_round_trips() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let seeds = samples();
    for _ in 0..100_000 {
        let (seed, v) = &seeds[rng.below(seeds.len())];
        let mut b = seed.clone();
        mutate(&mut rng, &mut b);
        check(&b, *v);
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(42);
    for _ in 0..100_000 {
        let n = rng.below(64);
        let mut b: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        if let Some(first) = b.first_mut() {
            // Mostly real packet types, so decoding goes past the header.
            *first = (*first & 0x0f) | ((1 + rng.below(15) as u8) << 4);
        }
        check(
            &b,
            if rng.below(2) == 0 {
                Version::V311
            } else {
                Version::V5
            },
        );
    }
}
