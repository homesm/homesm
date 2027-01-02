//! Broken input never ends the module that hears it: Bluetooth LE
//! advertisements, damaged (`homesm-base/src/broken.rs`). Anybody in radio
//! range can send them.

#![allow(clippy::unwrap_used)]

use crate::adv::{Addr, unhex};
use crate::decode::{Family, Hint, Measure};
use crate::{ad, adv, bthome, decode, ibeacon, switchbot, xiaomi};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const ADDR: Addr = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA5];
const KEY: [u8; 16] = [0x23; 16];

/// An advertisement as the radio gives it: length, type, data.
fn advert(kind: u8, id: u16, data: &[u8], name: Option<&str>) -> Vec<u8> {
    let mut a = vec![2, 1, 6, data.len() as u8 + 3, kind];
    a.extend(id.to_le_bytes());
    a.extend(data);
    if let Some(n) = name {
        a.extend([n.len() as u8 + 1, 9]);
        a.extend(n.as_bytes());
    }
    a
}

/// Reads an advertisement with and without what is known of the device,
/// and what the module makes of it.
fn hear(a: &adv::Advert) {
    decode::readable(a);
    switchbot::address(a);
    let kept = [
        Hint::default(),
        Hint {
            family: Some(Family::Xiaomi),
            model: None,
            key: Some(&KEY),
        },
        Hint {
            family: Some(Family::Bthome),
            model: None,
            key: Some(&KEY),
        },
        Hint {
            family: Some(Family::Govee),
            model: Some("H5178"),
            key: None,
        },
        Hint {
            family: Some(Family::Switchbot),
            model: Some("Curtain"),
            key: None,
        },
    ];
    for hint in kept {
        let Some(h) = decode::decode(a, hint) else {
            continue;
        };
        h.model(a);
        let Ok(d) = h.result else { continue };
        for (_, m) in &d.measures {
            Measure::target(m);
        }
    }
}

#[test]
fn advertisements() {
    const SERVICE: u8 = 0x16;
    const MAKER: u8 = 0xFF;
    let hex = |s: &str| unhex(s).unwrap();
    let objects =
        hex("0009 0161 04138A01 05138A14 0C020C 4A020C 5C02FBFFFF 57EA 451101 3A02 3C0102 F2000106");
    let mut mi = hex("5050AA01 1A");
    mi.extend(ADDR.iter().rev());
    mi.extend(hex("0D1004 D200 B801"));
    let mut old = vec![0x02, 0x15];
    old.extend([7; 16]);
    old.extend([0, 1, 0, 2, 0xC5]);
    let seeds = [
        advert(
            SERVICE,
            bthome::UUID_V2,
            &bthome::build_v2(&ADDR, &objects, None, true),
            Some("SBHT €"),
        ),
        advert(
            SERVICE,
            bthome::UUID_V2,
            &bthome::build_v2(&ADDR, &objects, Some((&KEY, 7)), false),
            None,
        ),
        advert(SERVICE, bthome::UUID_V1, &hex("0261 2302CA09 0303BF13"), None),
        advert(SERVICE, xiaomi::UUID, &mi, None),
        advert(SERVICE, xiaomi::UUID, &hex("4050AA01 1B 0A1001 5D"), None),
        advert(SERVICE, switchbot::UUID, &hex("5400640096AC"), None),
        advert(SERVICE, switchbot::UUID_OLD, &hex("48C050"), None),
        advert(MAKER, ibeacon::COMPANY, &old, None),
        advert(
            MAKER,
            0x0499,
            &hex("0512FC5394C37C0004FFFC040CAC364200CDCBB8334C884F"),
            None,
        ),
        advert(MAKER, 0x0499, &hex("03291A1ECE1EFC18F94202CA0B53"), None),
        advert(MAKER, 0xEC88, &hex("00031D3A6400"), Some("GVH5075_1234")),
        advert(MAKER, 0xEC88, &hex("00980894115A02"), Some("Govee_H5074_ABCD")),
        advert(MAKER, 0x0001, &hex("010101031D3A640000"), Some("B5178D6FE3")),
        advert(MAKER, 0x8801, &hex("EC000101980894113C"), None),
        advert(MAKER, switchbot::COMPANY, &hex("DA2C1EB18641750300 96AC"), None),
    ];
    for s in &seeds[..14] {
        assert!(decode::decode(&ad::parse(ADDR, Some(-60), s), Hint::default()).is_some());
    }
    broken::bytes("Bluetooth advertisement", &seeds, 40_000, |b| {
        hear(&ad::parse(ADDR, Some(-60), b))
    });
}

/// Behind the encryption: the objects of a sensor whose key is known.
#[test]
fn encrypted_objects() {
    let objects = [
        unhex("0009 0161 04138A01 5C02FBFFFF 57EA 3A02").unwrap(),
        unhex("0D1004DF00C801").unwrap(),
        unhex("024C02 5D").unwrap(),
    ];
    broken::bytes("encrypted objects", &objects, 10_000, |b| {
        for on_event in [false, true] {
            let d = bthome::build_v2(&ADDR, b, Some((&KEY, 7)), on_event);
            let _ = bthome::parse(&ADDR, bthome::UUID_V2, &d, Some(&KEY));
        }
        let d = xiaomi::build(&ADDR, 0x055B, 0x30, b, Some((&KEY, 0x102)));
        let _ = xiaomi::parse(&ADDR, &d, Some(&KEY));
    });
}

/// The same data as BlueZ and as an older proxy give it, already apart.
#[test]
fn texts_and_beacons() {
    let seeds = [
        "54:48:E6:8F:80:A5",
        "0xFCD2",
        "0000fcd2-0000-1000-8000-00805f9b34fb",
        "GVH5075_1234",
        "00ff AA",
    ];
    broken::text("Bluetooth name", &seeds, 40_000, |t| {
        adv::parse_addr(t);
        adv::addr_from_path(t);
        adv::uuid16(t);
        unhex(t);
        decode::parse_key(t);
        crate::govee::model_from_name(t);
        crate::govee::needs_active_scan(t);
    });
    for rssi in [i16::MIN, -127, 0, 127, i16::MAX] {
        for power in [i8::MIN, -59, 0, i8::MAX] {
            ibeacon::distance(rssi, power);
        }
    }
}
