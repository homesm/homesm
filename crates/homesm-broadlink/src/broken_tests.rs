//! Broken input never ends the module: what Broadlink's remotes answer and
//! the codes people paste, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use crate::packet::{self, Family, HEADER, KEY};
use crate::{code, codes, device};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

/// A Samsung TV's button as an RM learned it.
const LEARNED: &str = "JgBGAJKVETkRORA6ERQRFBEUERQRFBE5ETkQOhAVEBUQFREUEBUQOhEUERQRORE5EBURFBA6EBUQOhE5EBUQFRA6EDoRFBEADQUAAA==";

fn learned(b: &[u8]) {
    if let Ok(p) = code::parse(b, crate::MAX_RAW) {
        let press = code::press(&p);
        let c = codes::decode_press(&press);
        codes::frames_per_press(c.as_ref());
        if let Some(c) = &c {
            codes::describe(c);
            codes::encode(c);
        }
        codes::raw_match(&press, &press);
        codes::to_pronto(&press);
        code::infrared(&press, 3, 110_000);
        code::build(p.kind, p.repeat, &p.timings);
    }
    code::duration_us(b);
}

#[test]
fn hellos() {
    let mut a = vec![0u8; 0x80];
    a[0x34..0x36].copy_from_slice(&0x6026u16.to_le_bytes());
    a[0x3a..0x40].copy_from_slice(&[0x31, 0x3f, 0xc4, 0x34, 0xea, 0x34]);
    a[0x40..0x48].copy_from_slice(b"Garage\0x");
    broken::bytes("Broadlink hello", &[a, packet::hello(0).to_vec()], 40_000, |b| {
        packet::parse_hello(b);
    });
}

#[test]
fn answers() {
    let mac = [1, 2, 3, 4, 5, 6];
    let infrared = code::from_text(LEARNED, crate::MAX_RAW).unwrap();
    let infrared = code::build(infrared.kind, infrared.repeat, &infrared.timings);
    let inner = [
        packet::auth_payload().to_vec(),
        packet::rm_payload(Family::Rm, packet::rm::CHECK, &infrared),
        packet::rm_payload(Family::Rm4, packet::rm::CHECK, &infrared),
        packet::rm_payload(Family::Rm4, packet::rm::SENSORS, &[21, 50, 40, 0]),
    ];
    let whole = inner
        .clone()
        .map(|p| packet::request(0x6026, packet::CONTROL, 1, &mac, 7, &KEY, &p));
    broken::bytes("Broadlink answer", &whole, 10_000, |b| {
        let _ = packet::parse_answer(b, &KEY);
        // And with the checksum put right again.
        let mut b = b.to_vec();
        if b.len() >= HEADER {
            b[0x20..0x24].fill(0);
            let sum = packet::checksum(&b);
            b[0x20..0x22].copy_from_slice(&sum.to_le_bytes());
            let _ = packet::parse_answer(&b, &KEY);
        }
    });
    broken::bytes("Broadlink payload", &inner, 10_000, |b| {
        packet::parse_auth(b);
        packet::parse_firmware(b);
        for f in [Family::Rm, Family::Rm4] {
            if let Some(d) = packet::rm_data(f, b) {
                device::glitch(device::cable(d), Some(21.0));
                device::builtin(d);
                learned(d);
            }
        }
    });
}

#[test]
fn codes_learned_and_pasted() {
    let p = code::from_text(LEARNED, crate::MAX_RAW).unwrap();
    let nec = codes::Code {
        protocol: codes::Protocol::Nec,
        address: 0xFB04,
        command: 0xF708,
        bits: 0,
        mode: 0,
    };
    let seeds = [
        code::build(p.kind, p.repeat, &p.timings),
        code::infrared(&codes::encode(&nec), 2, 110_000),
    ];
    broken::bytes("Broadlink code", &seeds, 10_000, learned);
    let pronto = codes::to_pronto(&codes::encode(&nec));
    broken::text("pasted code", &[pronto.as_str(), LEARNED], 6_000, |t| {
        let _ = code::from_text(t, crate::MAX_RAW);
        if let Ok((frame, _)) = codes::pronto(t) {
            codes::decode(&frame);
        }
    });
}
