//! Broken input never ends the module: messages from the modem, infrared
//! seen by the receiver and codes people paste, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use crate::sms::{at, pdu};
use crate::{buttons, codes, tones};

#[path = "../../homesm-base/src/broken.rs"]
pub mod broken;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Anybody who knows the number can send one.
#[test]
fn text_messages() {
    let seeds = [
        unhex("07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37"),
        unhex("0011000B916407281553F80000AA0AE8329BFD4697D9EC37"),
        unhex("0011000B918346103254F60008A708017D006900670061"),
        unhex("0051000B918346103254F60000A7A0050003420301"),
        // A sender with a name, and a report.
        unhex("07919333852804000410D0C2F7FB0D0A8740000062115161452280050003CC0201"),
        unhex("0006420B916407281553F8621151614522806211516145228000"),
    ];
    broken::bytes("text message", &seeds, 40_000, |b| {
        let hex: String = b.iter().map(|b| format!("{b:02X}")).collect();
        let _ = pdu::read(&hex);
    });
    broken::text("text message", &["07917283010010F5", "00é1", "0"], 10_000, |t| {
        let _ = pdu::read(t);
        // And one to be sent, whatever a rule puts in it.
        pdu::parts_needed(t);
        pdu::fit("HomeSM: ", t, " (1/2)", 2);
        let _ = pdu::submit("+49123456789", t, 7, 0xAA);
        let _ = pdu::submit(t, "Hallo €", 7, 0xAA);
    });
}

#[test]
fn the_modems_lines() {
    let seeds = ["+CME ERROR: 16", "+CMTI: \"SM\",3", "+CREG: 0,1", "OK", "RING"];
    broken::text("modem's line", &seeds, 40_000, |t| {
        at::error_code(t);
        at::is_stray(t);
    });
}

/// Anybody with a remote control in the room can send these.
#[test]
fn infrared() {
    let seeds: Vec<Vec<u8>> = [
        (codes::Protocol::Nec, 0xFB04, 0xF708, 0, 0),
        (codes::Protocol::Rc5, 5, 0x35, 0, 1),
        (codes::Protocol::Rc6, 4, 12, 0, 0),
        (codes::Protocol::Sony, 1, 21, 12, 0),
    ]
    .into_iter()
    .map(|(protocol, address, command, bits, mode)| {
        let frame = codes::encode(&codes::Code {
            protocol,
            address,
            command,
            bits,
            mode,
        });
        assert!(codes::decode(&frame).is_some());
        [&frame[..], &[40_000], &frame[..]]
            .concat()
            .iter()
            .flat_map(|d| d.to_le_bytes())
            .collect()
    })
    .collect();
    broken::bytes("infrared", &seeds, 15_000, |b| {
        let d: Vec<u32> = b
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        for f in codes::frames(&d) {
            codes::is_repeat(f);
            codes::to_pronto(f);
            codes::raw_match(f, &d);
            if let Some(c) = codes::decode(f) {
                codes::describe(&c);
                codes::encode(&c);
            }
        }
        codes::frames_per_press(codes::decode_press(&d).as_ref());
        buttons::key_events(b);
    });
}

#[test]
fn pasted_codes_and_tunes() {
    let nec = codes::encode(&codes::Code {
        protocol: codes::Protocol::Nec,
        address: 0xFB04,
        command: 0xF708,
        bits: 0,
        mode: 0,
    });
    let seeds = [
        codes::to_pronto(&nec),
        "0000 006D 0002 0000 0001 0002 0003 0004".into(),
        "0000 FFFF 0000".into(),
    ];
    broken::text("Pronto code", &seeds, 10_000, |t| {
        if let Ok((frame, _)) = codes::pronto(t) {
            codes::decode(&frame);
        }
    });
    let seeds = [
        "Doorbell:d=4,o=5,b=120:8e6,8d#6,2c.7,p",
        "x:b=0:c",
        "10000000000000 7 ff9f207ac14057ff",
    ];
    broken::text("tune", &seeds, 40_000, |t| {
        tones::length(t);
        buttons::keys_of(t);
    });
}
