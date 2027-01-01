//! A load test: a DSMR 5 meter on three phases with a gas meter sends a
//! telegram every second for an hour of simulated time, from 06:30 to 07:30
//! on a winter morning (the tariff turns from 1 to 2 at 07:00, a kettle
//! runs on L1 for three minutes, solar panels on L2 return power from
//! 07:15), and the bytes go through the framer, the check and the meter as
//! a port passes them on, 64 bytes at a time. What reaches the core is
//! counted: readings by value, `values.changed` messages and their bytes.
//! The module kit sends a reading that follows 100 ms without one at once,
//! alone, and gathers the others for 100 ms: a telegram's first reading
//! goes in a message of its own, the rest of it in a second. `cargo test -p homesm-p1 load -- --nocapture` prints it.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use serde_json::json;

use crate::dsmr::{self, Framer, crc16};
use crate::meter::{Meter, Seen};

/// 15 January 2026, 06:30:00 winter time (05:30 UTC).
const START_UTC_MS: i64 = 1_768_455_000_000;
const SECONDS: u32 = 3600;

/// `YYMMDDhhmmssW` of a second of the simulated hour.
fn local(second: u32) -> String {
    let t = 6 * 3600 + 30 * 60 + second;
    format!("260115{:02}{:02}{:02}W", t / 3600, (t / 60) % 60, t % 60)
}

struct Sim {
    import: [f64; 2],
    export: [f64; 2],
    gas: u64,
}

fn telegram(second: u32, s: &mut Sim) -> (Vec<u8>, (u64, u64)) {
    let minute = second / 60;
    let tariff = if minute >= 30 { 2 } else { 1 };
    // Each phase's power drawn (W) and returned.
    let base = [310.0, 180.0, 240.0];
    let wobble = |k: u32| f64::from((second * 7919 + k * 104_729) % 41) - 20.0;
    let mut drawn = [base[0] + wobble(1), base[1] + wobble(2), base[2] + wobble(3)];
    if (15..18).contains(&minute) {
        drawn[0] += 2000.0;
    }
    let mut returned = [0.0; 3];
    if minute >= 45 {
        returned[1] = 1500.0 + wobble(4);
        drawn[1] = 0.0;
    }
    let net: f64 = drawn.iter().sum::<f64>() - returned.iter().sum::<f64>();
    let t = tariff - 1;
    if net >= 0.0 {
        s.import[t] += net / 3600.0;
    } else {
        s.export[t] -= net / 3600.0;
    }
    // A gas meter that reports every 5 minutes; the boiler burns 9 L a minute.
    let gas_at = second - second % 300;
    if second.is_multiple_of(300) {
        s.gas += 45;
    }
    let kwh = |wh: f64| wh.floor() / 1000.0;
    let kw = |w: f64| w / 1000.0;
    let volts = |k: u32| 230.0 + (wobble(k + 10) / 10.0);
    let amps = |w: f64, k: u32| (w / volts(k)).round();
    let (p_in, p_out) = (net.max(0.0), (-net).max(0.0));
    let mut text = format!(
        "/ISk5\\2MT382-1000\r\n\r\n1-3:0.2.8(50)\r\n0-0:1.0.0({})\r\n0-0:96.1.1(4B384547303034303436333935353037)\r\n",
        local(second)
    );
    for (code, wh) in [
        ("1-0:1.8.1", s.import[0]),
        ("1-0:1.8.2", s.import[1]),
        ("1-0:2.8.1", s.export[0]),
        ("1-0:2.8.2", s.export[1]),
    ] {
        text.push_str(&format!("{code}({:010.3}*kWh)\r\n", kwh(wh)));
    }
    text.push_str(&format!("0-0:96.14.0({tariff:04})\r\n"));
    text.push_str(&format!(
        "1-0:1.7.0({:06.3}*kW)\r\n1-0:2.7.0({:06.3}*kW)\r\n",
        kw(p_in),
        kw(p_out)
    ));
    text.push_str(
        "0-0:96.7.21(00004)\r\n0-0:96.7.9(00002)\r\n1-0:99.97.0(0)(0-0:96.7.19)\r\n0-0:96.13.0()\r\n",
    );
    for (k, code) in ["1-0:32.7.0", "1-0:52.7.0", "1-0:72.7.0"].iter().enumerate() {
        text.push_str(&format!("{code}({:06.1}*V)\r\n", volts(k as u32)));
    }
    for (k, code) in ["1-0:31.7.0", "1-0:51.7.0", "1-0:71.7.0"].iter().enumerate() {
        text.push_str(&format!(
            "{code}({:03}*A)\r\n",
            amps(drawn[k] + returned[k], k as u32)
        ));
    }
    for (k, (a, b)) in [("21", "22"), ("41", "42"), ("61", "62")].iter().enumerate() {
        text.push_str(&format!(
            "1-0:{a}.7.0({:06.3}*kW)\r\n1-0:{b}.7.0({:06.3}*kW)\r\n",
            kw(drawn[k]),
            kw(returned[k])
        ));
    }
    text.push_str(&format!(
        "0-1:24.1.0(003)\r\n0-1:96.1.0(3232323241424344313233343536373839)\r\n0-1:24.2.1({})({:09.3}*m3)\r\n!",
        local(gas_at),
        s.gas as f64 / 1000.0
    ));
    let crc = crc16(text.as_bytes());
    text.push_str(&format!("{crc:04X}\r\n"));
    let registers = (
        (s.import[0].floor() + s.import[1].floor()) as u64,
        (s.export[0].floor() + s.export[1].floor()) as u64,
    );
    (text.into_bytes(), registers)
}

#[test]
fn load_a_telegram_a_second_for_an_hour() {
    let mut sim = Sim {
        import: [12_345_678.0, 6_543_210.0],
        export: [1_000.0, 2_000.0],
        gas: 4_321_000,
    };
    let mut framer = Framer::default();
    let mut meter = Meter::new("p1_load", Seen::default(), "/dev/ttyUSB0");
    let mut by_value: BTreeMap<String, u32> = BTreeMap::new();
    let (mut telegrams, mut messages, mut readings, mut bytes, mut wire) =
        (0u32, 0u32, 0usize, 0usize, 0usize);
    let mut expected_imported = 0u32;
    let mut expected_exported = 0u32;
    let mut last_registers: Option<(u64, u64)> = None;
    let started = std::time::Instant::now();
    for second in 0..SECONDS {
        let (t, regs) = telegram(second, &mut sim);
        wire += t.len();
        let now = START_UTC_MS + i64::from(second) * 1000;
        // The first telegram of a clock hour as the core counts a total's,
        // 06:00:01 UTC (07:00:01 here; the one at 06:00:00 closes the hour
        // before), sends the registers whether they changed or not.
        let new_hour = second > 1 && (now - 1000).rem_euclid(3_600_000) == 0;
        if new_hour || last_registers.is_none_or(|l| l.0 != regs.0) {
            expected_imported += 1;
        }
        if new_hour || last_registers.is_none_or(|l| l.1 != regs.1) {
            expected_exported += 1;
        }
        last_registers = Some(regs);
        for chunk in t.chunks(64) {
            for f in framer.push(chunk) {
                let m = dsmr::check(&f).unwrap();
                telegrams += 1;
                let u = meter.update(&m, now);
                if u.readings.is_empty() {
                    continue;
                }
                for r in &u.readings {
                    *by_value
                        .entry(format!("{}.{}.{}", r.part, r.capability, r.value))
                        .or_default() += 1;
                }
                readings += u.readings.len();
                let (head, rest) = u.readings.split_at(1);
                for batch in [head, rest] {
                    if batch.is_empty() {
                        continue;
                    }
                    messages += 1;
                    let msg = json!({"jsonrpc": "2.0", "method": "values.changed",
                        "params": {"readings": batch, "cursor": {"session": "2iz5sagkeeq6", "seq": messages}}});
                    bytes += msg.to_string().len();
                }
            }
        }
    }
    let took = started.elapsed();
    assert_eq!(telegrams, SECONDS);
    assert_eq!(framer.take_lost(), 0);
    // Every telegram's power values.
    for p in [
        "grid.power_measurement.power",
        "l1.power_measurement.power",
        "l3.power_measurement.current",
    ] {
        assert_eq!(by_value[p], SECONDS, "{p}");
    }
    // The registers as they change and at 07:00:01, the first telegram of a
    // clock hour; the tariff twice (its first value and 07:00), the gas
    // meter at each of its 12 reports.
    assert_eq!(by_value["grid.energy_meter.imported"], expected_imported);
    assert_eq!(by_value["grid.energy_meter.exported"], expected_exported);
    assert_eq!(by_value["grid.reading.number"], 2);
    assert_eq!(by_value["gas.gas_meter.volume"], 12);
    assert_eq!(messages, 2 * SECONDS);
    let power_values = 10 * SECONDS as usize;
    assert_eq!(
        readings,
        power_values + (expected_imported + expected_exported + 2 + 12) as usize
    );
    eprintln!("an hour of a DSMR 5 meter on three phases with gas, a telegram a second:");
    eprintln!("  from the meter: {telegrams} telegrams, {wire} bytes");
    eprintln!(
        "  to the core: {messages} values.changed messages, {readings} readings, {bytes} bytes ({:.1} readings and {} bytes a second)",
        readings as f64 / f64::from(SECONDS),
        bytes / SECONDS as usize
    );
    for (v, n) in &by_value {
        eprintln!("    {v}: {n}");
    }
    eprintln!("  read, checked and turned into readings in {took:?}");
}
