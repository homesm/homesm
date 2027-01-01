//! Broken input never ends the module: what printers answer, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::Availability;

use crate::ipp::build::{answer, ints, texts};
use crate::snmp::{self, Pdu, Version};
use crate::{api, brother, ipp, mib};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const INTEGER: u8 = 0x21;
const ENUM: u8 = 0x23;
const TEXT: u8 = 0x41;
const KEYWORD: u8 = 0x44;
const URI: u8 = 0x45;

#[test]
fn ipp_answers() {
    let seed = answer(
        0,
        &[
            ints("printer-state", ENUM, &[3]),
            texts("printer-state-reasons", KEYWORD, &["toner-low-warning", "none"]),
            texts("printer-info", TEXT, &["Büro €"]),
            texts("printer-make-and-model", TEXT, &["HP OfficeJet Pro 9010 series"]),
            texts(
                "printer-uuid",
                URI,
                &["urn:uuid:4509A320-7AB2-4C5C-8F8A-6C2B8E7D1F30"],
            ),
            texts(
                "marker-names",
                TEXT,
                &["Black Cartridge", "Cyan Cartridge", "Waste Ink"],
            ),
            texts(
                "marker-types",
                KEYWORD,
                &["ink-cartridge", "ink-cartridge", "waste-ink"],
            ),
            ints("marker-levels", INTEGER, &[40, -3, 7]),
            ints("marker-low-levels", INTEGER, &[10, 10, 0]),
        ],
    );
    broken::bytes(
        "IPP answer",
        &[seed, ipp::request("ipp://10.0.0.5:631/ipp/print", 1)],
        30_000,
        |b| {
            let Some(a) = ipp::parse(b) else { return };
            let p = api::Profile::build(&a);
            api::describe("printer_x", "10.0.0.5", &p, Availability::Online);
            api::readings(&p, &a);
            for u in a.texts("printer-uuid") {
                api::device_id(u);
            }
            api::reasons(&a.texts("printer-state-reasons"));
        },
    );
}

/// SNMP comes over UDP: anybody at home can answer in the printer's name.
#[test]
fn snmp_answers() {
    // A request has the shape of an answer; its tag is changed to one.
    let oids: [&[u32]; 3] = [
        &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 9, 1, 1],
        &[1, 3, 6, 1, 4, 1, 2435, 2, 3, 9, 4, 2, 1, 5, 5, 8, 0],
        &[1, 3, 6, 1, 2, 1, 1, 1, 0],
    ];
    let mut seeds = Vec::new();
    for v in [Version::V1, Version::V2c] {
        let mut p = snmp::request(v, b"public", 77, Pdu::Get, &oids);
        let at = p.iter().position(|b| *b == 0xA0).unwrap();
        p[at] = 0xA2;
        assert!(snmp::parse(&p).is_some());
        seeds.push(p);
    }
    // By hand: version 2c, one variable with a number of four bytes.
    seeds.push(vec![
        0x30, 0x28, 2, 1, 1, 4, 6, b'p', b'u', b'b', b'l', b'i', b'c', 0xA2, 0x1B, 2, 1, 77, 2, 1, 0, 2, 1,
        0, 0x30, 0x10, 0x30, 0x0E, 6, 8, 0x2B, 6, 1, 2, 1, 1, 3, 0, 0x41, 2, 0x7F, 0xFF,
    ]);
    broken::bytes("SNMP answer", &seeds, 40_000, |b| {
        snmp::parse(b);
    });
}

#[test]
fn a_brothers_records_and_the_supplies_table() {
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let seeds = [
        hex("000104000003daff"),
        hex(
            "63010400000001110104000003da410104000023f0310104000000016f010400001d4c810104000000508601040000000aff",
        ),
    ];
    let numbers = [i64::MIN, -3, -1, 0, 1, 100, i64::MAX / 2, i64::MAX];
    let mut nth = 0;
    broken::bytes("Brother's records", &seeds, 20_000, |b| {
        nth += 1;
        let records = brother::records(b);
        for r in &records {
            let _ = (r.number(), r.percent());
        }
        brother::units(&records);
        let a = mib::Answer {
            life_count: Some(u64::MAX),
            counter_unit: None,
            supplies: vec![mib::Row {
                index: 1,
                class: Some(3),
                kind: Some(nth as i64 % 40),
                name: "Drum €".into(),
                max: Some(numbers[nth % 8]),
                level: Some(numbers[nth / 8 % 8]),
            }],
            counters: records.clone(),
            maintenance: records,
        };
        let (pages, units) = mib::describe(&[], &a);
        let p = api::Profile {
            pages,
            units,
            ..api::Profile::default()
        };
        mib::readings(&p, &a);
    });
}
