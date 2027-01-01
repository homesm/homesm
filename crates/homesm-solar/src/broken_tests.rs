//! Broken input never ends the module: what inverters, meters and
//! batteries answer over Modbus and HTTP, in clear text, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::Availability;
use serde_json::Value;

use crate::device::{self, Seen, Sender};
use crate::modbus::{self, Block, Order};
use crate::model::Thing;
use crate::{fronius, huawei, sungrow, sunspec, tesla};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

/// What the module makes of the things of one read.
fn take(sender: &mut Sender, things: &[Thing], nth: i64) {
    for t in things {
        let mut seen = Seen::new(t.kind);
        seen.take(t);
        device::describe("solar", &t.key, &seen, Availability::Online);
        sender.readings(
            &device::device_id("solar", &t.key),
            t,
            true,
            1_796_500_000_000 + nth * 10_000,
        );
    }
}

fn bytes(regs: &[u16]) -> Vec<u8> {
    regs.iter().flat_map(|r| r.to_be_bytes()).collect()
}

fn regs(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c))
        .collect()
}

#[test]
fn modbus_answers() {
    broken::bytes(
        "Modbus answer",
        &[&[3u8, 4, 0, 1, 0xff, 0xff][..], &[0x83, 2]],
        40_000,
        |b| {
            let _ = modbus::answer(3, 2, b).map_err(|e| e.to_string());
            let r = regs(b);
            let _ = modbus::answer(b.first().copied().unwrap_or(3), r.len() as u16, b);
            for start in [0, 0xFFFE] {
                let block = Block::new(start, r.clone());
                for a in [0, 1, 0xFFFE, 0xFFFF] {
                    block.f32(a, Order::High);
                    block.i32(a, Order::Low);
                    block.text(a, 0xFFFF);
                    modbus::scaled(1e9, block.i16(a).unwrap_or(0));
                }
            }
        },
    );
}

#[test]
fn sunspec_models() {
    use sunspec::tests as s;
    let seeds = [
        s::map(40000, &[])[4..70].to_vec(),
        s::inverter_103(12345, -1, 12_345_678, 0),
        s::mppt_160(1000, 2000),
        s::meter_203(-500, 1000, 2000, 0),
        s::battery_802(650, 3, -200),
    ];
    broken::bytes("SunSpec model", &seeds.map(|r| bytes(&r)), 15_000, |b| {
        let b = Block::new(0, regs(b));
        sunspec::common(&b);
        let modules = sunspec::modules(&b, true);
        sunspec::mppt(&modules);
        sunspec::pv_side(&modules);
        sunspec::storage_side(&modules);
        for v in [
            sunspec::inverter_int(&b),
            sunspec::inverter_float(&b),
            sunspec::meter_int(&b),
            sunspec::meter_float(&b),
        ] {
            sunspec::inverter_side(v, &modules, Some(&sunspec::storage(&b)), true);
        }
        sunspec::battery(&b);
    });
}

#[test]
fn huaweis_and_sungrows_registers() {
    let mut sender = Sender::default();
    let mut nth = 0;
    let (day, night) = (huawei::tests::day(), huawei::tests::night());
    let seeds = [day, night].map(|i| bytes(&[&i.power[..], &i.strings, &i.meter, &i.battery].concat()));
    broken::bytes("Huawei", &seeds, 15_000, |b| {
        nth += 1;
        let r = regs(b);
        let part = |from: usize, len: usize| r.iter().skip(from).take(len).copied().collect::<Vec<u16>>();
        let power = Block::new(32064, part(0, 18));
        let strings = Block::new(32016, part(18, 4));
        let yields = Block::new(32106, part(0, 6));
        let mode = Block::new(47086, part(1, 1));
        let reserve = Block::new(47102, part(2, 1));
        let n = r.first().copied().unwrap_or(0);
        let battery = huawei::battery(&Block::new(37758, part(45, 26)), Some((&mode, &reserve)));
        let inverter = huawei::inverter(&power, &strings, n, Some(&yields), battery.is_some());
        let meter = huawei::meter(&Block::new(37100, part(22, 23)));
        take(&mut sender, &huawei::things(inverter, meter, battery), nth);
    });
    let (day, night) = (sungrow::tests::day(), sungrow::tests::night());
    let seeds = [day, night].map(|i| bytes(&[&i.pv[..], &i.state, &i.totals].concat()));
    broken::bytes("Sungrow", &seeds, 15_000, |b| {
        nth += 1;
        let r = regs(b);
        let part = |from: usize, len: usize| r.iter().skip(from).take(len).copied().collect::<Vec<u16>>();
        let pv = Block::new(sungrow::doc(5017), part(0, 2));
        let state = Block::new(sungrow::doc(13000), part(2, 25));
        let totals = Block::new(sungrow::doc(13026), part(27, 22));
        let extra = sungrow::Extra::default();
        take(
            &mut sender,
            &sungrow::things(&pv, &state, Some(&totals), &extra, true),
            nth,
        );
    });
}

#[test]
fn froniuss_answers() {
    let seeds = [
        include_str!("../tests/fixtures/fronius/gen24_storage_powerflow.json"),
        include_str!("../tests/fixtures/fronius/symo_night_powerflow.json"),
        include_str!("../tests/fixtures/fronius/gen24_storage_inverter.json"),
        include_str!("../tests/fixtures/fronius/gen24_storage_meter.json"),
        include_str!("../tests/fixtures/fronius/gen24_storage_storage.json"),
        include_str!("../tests/fixtures/fronius/gen24_storage_inverter_info.json"),
    ];
    let read = |t: &str| serde_json::from_str::<Value>(t).unwrap();
    let flow = fronius::flow(&read(seeds[0])).unwrap();
    let mut sender = Sender::default();
    let mut nth = 0;
    broken::json("Fronius", &seeds, 5_000, |t| {
        nth += 1;
        let v = read(t);
        fronius::data(&v);
        let kept = fronius::Kept {
            meter: fronius::meter(&v),
            storage: fronius::storage(&v),
            serials: fronius::serials(&v),
        };
        let data = [("1".to_owned(), fronius::inverter_data(&v))].into();
        let f = fronius::flow(&v);
        let f = f.as_ref().unwrap_or(&flow);
        fronius::battery_inverters(f);
        take(&mut sender, &fronius::things(f, &data, &kept), nth);
    });
}

#[test]
fn teslas_answers() {
    let seeds = [
        include_str!("../tests/fixtures/tesla/aggregates.json"),
        include_str!("../tests/fixtures/tesla/soe.json"),
        include_str!("../tests/fixtures/tesla/operation.json"),
        include_str!("../tests/fixtures/tesla/system_status.json"),
        include_str!("../tests/fixtures/tesla/status.json"),
    ];
    let mut sender = Sender::default();
    let mut nth = 0;
    let whole: Value = serde_json::from_str(seeds[0]).unwrap();
    broken::json("Powerwall", &seeds, 5_000, |t| {
        nth += 1;
        let v: Value = serde_json::from_str(t).unwrap();
        let (reserve, mode) = tesla::operation(&v);
        let kept = tesla::Kept {
            gateway: tesla::status(&v),
            capacity: tesla::system_status(&v),
            reserve,
            mode,
        };
        for agg in [&v, &whole] {
            take(
                &mut sender,
                &tesla::things(agg, Some(&v), &kept).unwrap_or_default(),
                nth,
            );
        }
    });
}
