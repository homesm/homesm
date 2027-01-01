//! Broken input never ends the module: telegrams of smart meters and
//! HomeWizard's answers, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_modkit::mdns;
use homesm_protocol::Availability;
use serde_json::Value;

use crate::dsmr::tests as telegrams;
use crate::dsmr::{self, Framer};
use crate::homewizard;
use crate::measure::Measurement;
use crate::meter::{Meter, Seen};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

/// What the module makes of a measurement, one meter after another.
fn take(meter: &mut Meter, m: &Measurement, nth: i64) {
    let u = meter.update(m, 1_796_500_000_000 + nth * 10_000);
    if u.seen_changed {
        meter.describe(Availability::Online);
    }
    m.is_empty();
}

#[test]
fn telegrams_from_a_port() {
    let seeds: Vec<Vec<u8>> = [
        telegrams::DSMR5,
        telegrams::DSMR42,
        telegrams::DSMR40,
        telegrams::DSMR3,
        telegrams::DSMR22,
        telegrams::EMUCS,
        telegrams::WARMTELINK,
    ]
    .iter()
    .map(|t| telegrams::bytes(t))
    .collect();
    let mut meter = Meter::new("p1_x", Seen::default(), "192.168.1.60");
    let (mut nth, mut read) = (0, 0);
    broken::bytes("telegram", &seeds, 2_500, |b| {
        let mut s = Framer::default();
        let (first, rest) = b.split_at(b.len() / 2);
        for mut f in s.push(first).into_iter().chain(s.push(rest)) {
            let _ = dsmr::check(&f);
            // And with a CRC that is right.
            if !f.crc.is_empty() {
                f.crc = format!("{:04X}", dsmr::crc16(&f.body));
            }
            if let Ok(m) = dsmr::check(&f) {
                nth += 1;
                read += 1;
                take(&mut meter, &m, nth);
            }
        }
        s.take_lost();
    });
    assert!(read > 500, "{read}");
    // Their lines, whatever they hold.
    let texts: Vec<String> = seeds
        .iter()
        .map(|b| String::from_utf8(b.clone()).unwrap())
        .collect();
    broken::text("telegram's lines", &texts, 2_500, |t| {
        nth += 1;
        take(&mut meter, &dsmr::parse(t), nth);
    });
}

#[test]
fn homewizards_answers() {
    let first = homewizard::tests::three_phase().to_string();
    let second = r#"{"protocol_version":50,"meter_model":"ISKRA 2M550T-101","unique_id":"4E47475955","timestamp":"2024-06-28T14:12:34",
        "energy_import_kwh":13779.338,"energy_import_t1_kwh":10830.511,"power_w":-543,"power_l1_w":-676,"voltage_l1_v":235.1,"current_l1_a":-4,
        "tariff":2,"monthly_power_peak_w":1111,"monthly_power_peak_timestamp":"2023-01-01T08:00:10",
        "external":[{"unique_id":"4730303233353631","type":"gas_meter","timestamp":"2024-06-28T14:00:00","value":2569.646,"unit":"m3"}]}"#;
    let info = r#"{"product_type":"HWE-P1","product_name":"P1 meter €","serial":"3c39e7aabbcc","firmware_version":"5.19","api_version":"v1"}"#;
    let mut meter = Meter::new("p1_x", Seen::default(), "192.168.1.60");
    let mut nth = 0;
    broken::json("HomeWizard", &[first.as_str(), second, info], 15_000, |t| {
        nth += 1;
        let v: Value = serde_json::from_str(t).unwrap();
        homewizard::info(&v);
        take(&mut meter, &homewizard::measurement(&v), nth);
        take(&mut meter, &homewizard::measurement_v2(&v), nth);
    });
}

/// Unasked and in clear text: anybody at home can announce a meter.
#[test]
fn announcements() {
    const SERVICE: &str = "_hwenergy._tcp.local";
    let txt = [
        "api_enabled=1",
        "path=/api/v1",
        "serial=3c39e7aabbcc",
        "product_type=HWE-P1",
        "product_name=P1 €",
    ];
    let seed = mdns::build::answer(SERVICE, "p1meter-AABBCC", 80, &txt, [192, 168, 1, 60]);
    let from = "192.168.1.60".parse().unwrap();
    broken::bytes("HomeWizard announcement", &[seed], 20_000, |b| {
        if let Some(a) = mdns::parse(b, &[SERVICE]) {
            homewizard::found(from, &a);
        }
    });
}
