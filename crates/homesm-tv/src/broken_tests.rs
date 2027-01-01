//! Broken input never ends the module: what televisions send, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use prost::Message;

use crate::proto::{PairingMessage, RemoteMessage};
use crate::{der, http, store, ws};

#[path = "../../homesm-base/src/broken.rs"]
pub mod broken;

#[test]
fn certificates() {
    // A Hue bridge's own certificate: made as a TV makes its own.
    let seeds: [&[u8]; 2] = [
        include_bytes!("../../homesm-hue/tests/certs/bridge-a.der"),
        include_bytes!("../../homesm-hue/tests/certs/bridge-b.der"),
    ];
    assert!(der::cert_info(seeds[0]).is_some());
    broken::bytes("certificate", &seeds, 20_000, |b| {
        der::cert_info(b);
        der::rsa_key(b);
        der::read(b);
    });
}

#[test]
fn addresses_and_descriptions() {
    let seeds = [
        "wss://192.168.1.50:3001/resources/pointer?x=1",
        "ws://[fe80::1]:3000",
        "http://192.168.1.50:8001/api/v2/",
        "<root><friendlyName>TV &amp; more €</friendlyName><modelName>UE55</modelName></root>",
        "AA:BB:CC:DD:EE:FF",
    ];
    broken::text("TV's address", &seeds, 40_000, |t| {
        ws::split_url(t);
        http::split(t);
        http::xml_text(t, "friendlyName");
        store::name(t);
        store::mac(t);
    });
}

#[test]
fn android_messages() {
    let volume = [0x92, 3, 6, 0x30, 100, 0x38, 12, 0x40, 1];
    let ping = [0x42, 4, 8, 1, 0x10, 2];
    let pairing = [8, 2, 0x10, 200, 1, 0x52, 7, 0x0A, 5, b'a', b't', b'v', b'r', b'2'];
    broken::bytes(
        "Android TV message",
        &[&volume[..], &ping, &pairing],
        40_000,
        |b| {
            let _ = RemoteMessage::decode(b);
            let _ = PairingMessage::decode(b);
        },
    );
}
