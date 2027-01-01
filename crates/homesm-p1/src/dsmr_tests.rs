//! Telegrams as they are published, each line as written, ended with CR LF:
//! DSMR 5.0, 4.2, 4.0, 3 and 2.2, and Fluvius's e-MUCS with a gas and a
//! water meter. The DSMR 2.2, 3, 4.2 and 5 telegrams and the e-MUCS one are
//! the examples of the dsmr_parser project's tests
//! (github.com/ndokter/dsmr_parser, `test/example_telegrams.py`), the 4.0
//! one arduino-dsmr's (github.com/matthijskooijman/arduino-dsmr); those with
//! a CRC are checked by their own CRC, so not a byte of them differs.

#![allow(clippy::unwrap_used)]

use super::*;
use crate::measure::Medium;
use homesm_base::time::parse_rfc3339;

/// The lines as written, each ended with CR LF.
fn crlf(lines: &str) -> String {
    let mut out = String::new();
    for l in lines.trim_start_matches('\n').lines() {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out
}

pub const DSMR5: &str = r"
/ISk5\2MT382-1000

1-3:0.2.8(50)
0-0:1.0.0(170102192002W)
0-0:96.1.1(4B384547303034303436333935353037)
1-0:1.8.1(000004.426*kWh)
1-0:1.8.2(000002.399*kWh)
1-0:2.8.1(000002.444*kWh)
1-0:2.8.2(000000.000*kWh)
0-0:96.14.0(0002)
1-0:1.7.0(00.244*kW)
1-0:2.7.0(00.000*kW)
0-0:96.7.21(00013)
0-0:96.7.9(00000)
1-0:99.97.0(0)(0-0:96.7.19)
1-0:32.32.0(00000)
1-0:52.32.0(00000)
1-0:72.32.0(00000)
1-0:32.36.0(00000)
1-0:52.36.0(00000)
1-0:72.36.0(00000)
0-0:96.13.0()
1-0:32.7.0(0230.0*V)
1-0:52.7.0(0230.0*V)
1-0:72.7.0(0229.0*V)
1-0:31.7.0(0.48*A)
1-0:51.7.0(0.44*A)
1-0:71.7.0(0.86*A)
1-0:21.7.0(00.070*kW)
1-0:41.7.0(00.032*kW)
1-0:61.7.0(00.142*kW)
1-0:22.7.0(00.000*kW)
1-0:42.7.0(00.000*kW)
1-0:62.7.0(00.000*kW)
0-1:24.1.0(003)
0-1:96.1.0(3232323241424344313233343536373839)
0-1:24.2.1(170102161005W)(00000.107*m3)
0-2:24.1.0(003)
0-2:96.1.0()
!6EEE
";

pub const DSMR42: &str = r"
/KFM5KAIFA-METER

1-3:0.2.8(42)
0-0:1.0.0(161113205757W)
0-0:96.1.1(3960221976967177082151037881335713)
1-0:1.8.1(001581.123*kWh)
1-0:1.8.2(001435.706*kWh)
1-0:2.8.1(000000.000*kWh)
1-0:2.8.2(000000.000*kWh)
0-0:96.14.0(0002)
1-0:1.7.0(02.027*kW)
1-0:2.7.0(00.000*kW)
0-0:96.7.21(00015)
0-0:96.7.9(00007)
1-0:99.97.0(3)(0-0:96.7.19)(000104180320W)(0000237126*s)(000101000001W)(2147583646*s)(000102000003W)(2317482647*s)
1-0:32.32.0(00000)
1-0:52.32.0(00000)
1-0:72.32.0(00000)
1-0:32.36.0(00000)
1-0:52.36.0(00000)
1-0:72.36.0(00000)
0-0:96.13.1()
0-0:96.13.0()
1-0:31.7.0(000*A)
1-0:51.7.0(006*A)
1-0:71.7.0(002*A)
1-0:21.7.0(00.170*kW)
1-0:22.7.0(00.000*kW)
1-0:41.7.0(01.247*kW)
1-0:42.7.0(00.000*kW)
1-0:61.7.0(00.209*kW)
1-0:62.7.0(00.000*kW)
0-1:24.1.0(003)
0-1:96.1.0(4819243993373755377509728609491464)
0-1:24.2.1(161129200000W)(00981.443*m3)
!6796
";

pub const DSMR40: &str = r"
/KFM5KAIFA-METER

1-3:0.2.8(40)
0-0:1.0.0(150117185916W)
0-0:96.1.1(0000000000000000000000000000000000)
1-0:1.8.1(000671.578*kWh)
1-0:1.8.2(000842.472*kWh)
1-0:2.8.1(000000.000*kWh)
1-0:2.8.2(000000.000*kWh)
0-0:96.14.0(0001)
1-0:1.7.0(00.333*kW)
1-0:2.7.0(00.000*kW)
0-0:17.0.0(999.9*kW)
0-0:96.3.10(1)
0-0:96.7.21(00008)
0-0:96.7.9(00007)
1-0:99.97.0(1)(0-0:96.7.19)(000101000001W)(2147483647*s)
1-0:32.32.0(00000)
1-0:32.36.0(00000)
0-0:96.13.1()
0-0:96.13.0()
1-0:31.7.0(001*A)
1-0:21.7.0(00.332*kW)
1-0:22.7.0(00.000*kW)
0-1:24.1.0(003)
0-1:96.1.0(0000000000000000000000000000000000)
0-1:24.2.1(150117180000W)(00473.789*m3)
0-1:24.4.0(1)
!6F4A
";

pub const DSMR3: &str = r"
/ISk5\2MT382-1000

0-0:96.1.1(4B384547303034303436333935353037)
1-0:1.8.1(12345.678*kWh)
1-0:1.8.2(12345.678*kWh)
1-0:2.8.1(12345.678*kWh)
1-0:2.8.2(12345.678*kWh)
0-0:96.14.0(0002)
1-0:1.7.0(001.19*kW)
1-0:2.7.0(000.00*kW)
0-0:17.0.0(016*A)
0-0:96.3.10(1)
0-0:96.13.1(303132333435363738)
0-0:96.13.0(303132333435363738393A3B3C3D3E3F303132333435363738393A3B3C3D3E3F303132333435363738393A3B3C3D3E3F303132333435363738393A3B3C3D3E3F303132333435363738393A3B3C3D3E3F)
0-1:96.1.0(3232323241424344313233343536373839)
0-1:24.1.0(03)
0-1:24.3.0(090212160000)(00)(60)(1)(0-1:24.2.1)(m3)
(00001.001)
0-1:24.4.0(1)
!
";

pub const DSMR22: &str = r"
/ISk5\2MT382-1004

0-0:96.1.1(00000000000000)
1-0:1.8.1(00001.001*kWh)
1-0:1.8.2(00001.001*kWh)
1-0:2.8.1(00001.001*kWh)
1-0:2.8.2(00001.001*kWh)
0-0:96.14.0(0001)
1-0:1.7.0(0001.01*kW)
1-0:2.7.0(0000.00*kW)
0-0:17.0.0(0999.00*kW)
0-0:96.3.10(1)
0-0:96.13.1()
0-0:96.13.0()
0-1:24.1.0(3)
0-1:96.1.0(000000000000)
0-1:24.3.0(161107190000)(00)(60)(1)(0-1:24.2.1)(m3)
(00001.001)
0-1:24.4.0(1)
!
";

pub const EMUCS: &str = r"
/FLU5\253769484_A

0-0:96.1.4(50217)
0-0:96.1.1(3153414733313031303231363035)
0-0:1.0.0(200512135409S)
1-0:1.8.1(000000.034*kWh)
1-0:1.8.2(000015.758*kWh)
1-0:2.8.1(000000.000*kWh)
1-0:2.8.2(000000.011*kWh)
1-0:1.4.0(02.351*kW)
1-0:1.6.0(200509134558S)(02.589*kW)
0-0:98.1.0(3)(1-0:1.6.0)(1-0:1.6.0)(200501000000S)(200423192538S)(03.695*kW)(200401000000S)(200305122139S)(05.980*kW)(200301000000S)(200210035421W)(04.318*kW)
0-0:96.14.0(0001)
1-0:1.7.0(00.000*kW)
1-0:2.7.0(00.000*kW)
1-0:21.7.0(00.000*kW)
1-0:41.7.0(00.000*kW)
1-0:61.7.0(00.000*kW)
1-0:22.7.0(00.000*kW)
1-0:42.7.0(00.000*kW)
1-0:62.7.0(00.000*kW)
1-0:32.7.0(234.7*V)
1-0:52.7.0(234.7*V)
1-0:72.7.0(234.7*V)
1-0:31.7.0(000.00*A)
1-0:51.7.0(000.00*A)
1-0:71.7.0(000.00*A)
0-0:96.3.10(1)
0-0:17.0.0(999.9*kW)
1-0:31.4.0(999*A)
0-0:96.13.0()
0-1:24.1.0(003)
0-1:96.1.1(37464C4F32313139303333373333)
0-1:24.4.0(1)
0-1:24.2.3(200512134558S)(00112.384*m3)
0-2:24.1.0(007)
0-2:96.1.1(3853414731323334353637383930)
0-2:24.2.1(200512134558S)(00872.234*m3)
!3AD7
";

/// A Vattenfall Warmtelink, a district heating meter's P1 port: its heat
/// meter on channel 1 (device type 4) in GJ, no electricity. As a person
/// posted it from their meter on the Home Assistant forum ("DSMR: Add
/// Warmtelink as data source", 6 November 2022); its own CRC holds.
pub const WARMTELINK: &str = r"
/NWA-WARMTELINK

1-3:0.2.8(50)
0-0:1.0.0(221106174315W)
0-0:96.1.1(ADD3100000197602)
0-0:96.13.1()
0-0:96.13.0()
0-1:24.1.0(004)
0-1:96.1.0(724251192D2C340C)
0-1:24.2.1(221106174315W)(4.986*GJ)
!B8BC
";

/// DSMR 5.0's telegram with its second channel's empty gas meter replaced
/// by `lines`, the CRC made anew.
pub fn dsmr5_with(lines: &str) -> Vec<u8> {
    edited(
        DSMR5,
        "0-2:24.1.0(003)
0-2:96.1.0()",
        lines,
    )
}

/// A telegram's bytes as a meter sends them.
pub fn bytes(t: &str) -> Vec<u8> {
    crlf(t).into_bytes()
}

/// A telegram with `from` changed to `to`, given the CRC of what it is then.
pub fn edited(t: &str, from: &str, to: &str) -> Vec<u8> {
    let text = crlf(&t.replacen(from, to, 1));
    let bang = text.rfind("\r\n!").unwrap() + 2;
    let body = &text[..=bang];
    let crc = if text[bang + 1..].trim().is_empty() {
        String::new()
    } else {
        format!("{:04X}", crc16(body.as_bytes()))
    };
    format!("{body}{crc}\r\n").into_bytes()
}

fn one(b: &[u8]) -> Result<Measurement, Bad> {
    let mut f = Framer::default();
    let frames = f.push(b);
    assert_eq!(frames.len(), 1, "{}", String::from_utf8_lossy(b));
    check(&frames[0])
}

#[test]
fn the_crc_is_dsmrs() {
    // CRC-16/ARC's check value.
    assert_eq!(crc16(b"123456789"), 0xBB3D);
    for t in [DSMR5, DSMR42, DSMR40, EMUCS, WARMTELINK] {
        assert!(one(&bytes(t)).is_ok(), "{t}");
    }
}

#[test]
fn dsmr_5() {
    let m = one(&bytes(DSMR5)).unwrap();
    assert_eq!(m.source, Source::Dsmr);
    assert_eq!(m.version.as_deref(), Some("5.0"));
    assert_eq!(m.maker.as_deref(), Some("Iskra"));
    assert_eq!(m.model.as_deref(), Some("MT382-1000"));
    assert_eq!(m.equipment.as_deref(), Some("K8EG004046395507"));
    assert_eq!(m.imported.tariffs, [Some(4426.0), Some(2399.0), None, None]);
    assert_eq!(m.imported.energy(m.imported.mask()), Some(6825.0));
    assert_eq!(m.exported.energy(m.exported.mask()), Some(2444.0));
    assert_eq!(m.tariff, Some(2.0));
    assert_eq!(m.power, Some(244.0));
    assert_eq!(
        m.phases,
        [
            Phase {
                power: Some(70.0),
                voltage: Some(230.0),
                current: Some(0.48)
            },
            Phase {
                power: Some(32.0),
                voltage: Some(230.0),
                current: Some(0.44)
            },
            Phase {
                power: Some(142.0),
                voltage: Some(229.0),
                current: Some(0.86)
            },
        ]
    );
    // The gas meter on channel 1, read at 16:10:05 winter time; channel 2
    // names a gas meter that sends nothing.
    let gas = &m.channels[0];
    assert_eq!((gas.number, gas.medium()), (1, Some(Medium::Gas)));
    assert_eq!(gas.value(), Some(107.0));
    assert_eq!(gas.at, parse_rfc3339("2017-01-02T15:10:05Z"));
    assert_eq!(gas.id.as_deref(), Some("2222ABCD123456789"));
    assert_eq!(m.channels[1].value(), None);
    assert_eq!((m.demand, m.peak), (None, None));
}

#[test]
fn dsmr_4_2() {
    let m = one(&bytes(DSMR42)).unwrap();
    assert_eq!(m.version.as_deref(), Some("4.2"));
    assert_eq!(m.maker.as_deref(), Some("Kaifa"));
    assert_eq!(m.model.as_deref(), Some("KAIFA-METER"));
    assert_eq!(m.imported.energy(m.imported.mask()), Some(3_016_829.0));
    assert_eq!(m.exported.energy(m.exported.mask()), Some(0.0));
    assert_eq!(m.power, Some(2027.0));
    assert_eq!(
        m.phases.map(|p| (p.power, p.voltage, p.current)),
        [
            (Some(170.0), None, Some(0.0)),
            (Some(1247.0), None, Some(6.0)),
            (Some(209.0), None, Some(2.0)),
        ]
    );
    let gas = &m.channels[0];
    assert_eq!(gas.medium(), Some(Medium::Gas));
    assert_eq!(gas.value(), Some(981_443.0));
    assert_eq!(gas.at, parse_rfc3339("2016-11-29T19:00:00Z"));
}

#[test]
fn dsmr_4_0_on_one_phase() {
    let m = one(&bytes(DSMR40)).unwrap();
    assert_eq!(m.version.as_deref(), Some("4.0"));
    // An id of zeros is no id.
    assert_eq!(m.equipment, None);
    assert_eq!(m.tariff, Some(1.0));
    assert_eq!(m.phases[0].power, Some(332.0));
    assert_eq!(m.phases[0].current, Some(1.0));
    assert!(m.phases[1].is_empty() && m.phases[2].is_empty());
    assert_eq!(m.channels[0].value(), Some(473_789.0));
}

#[test]
fn dsmr_3_and_2_2_have_no_crc() {
    let m = one(&bytes(DSMR3)).unwrap();
    assert_eq!(m.version, None);
    assert_eq!(m.imported.energy(m.imported.mask()), Some(24_691_356.0));
    assert_eq!(m.power, Some(1190.0));
    let gas = &m.channels[0];
    assert_eq!(gas.medium(), Some(Medium::Gas));
    assert_eq!(gas.value(), Some(1001.0));
    assert_eq!(gas.at, parse_rfc3339("2009-02-12T15:00:00Z"));

    let m = one(&bytes(DSMR22)).unwrap();
    assert_eq!(m.model.as_deref(), Some("MT382-1004"));
    assert_eq!(m.equipment, None);
    assert_eq!(m.imported.energy(m.imported.mask()), Some(2002.0));
    assert_eq!(m.exported.energy(m.exported.mask()), Some(2002.0));
    assert_eq!(m.tariff, Some(1.0));
    assert_eq!(m.power, Some(1010.0));
    assert!(m.phases.iter().all(Phase::is_empty));
    let gas = &m.channels[0];
    assert_eq!((gas.device_type, gas.value()), (Some(3), Some(1001.0)));
    // November: winter time.
    assert_eq!(gas.at, parse_rfc3339("2016-11-07T18:00:00Z"));
}

#[test]
fn e_mucs_with_its_peaks_gas_and_water() {
    let m = one(&bytes(EMUCS)).unwrap();
    assert_eq!(m.source, Source::Emucs);
    assert_eq!(m.version.as_deref(), Some("50217"));
    assert_eq!(m.maker, None);
    assert_eq!(m.model.as_deref(), Some("53769484_A"));
    assert_eq!(m.equipment.as_deref(), Some("1SAG3101021605"));
    assert_eq!(m.imported.energy(m.imported.mask()), Some(15_792.0));
    assert_eq!(m.exported.energy(m.exported.mask()), Some(11.0));
    assert_eq!(m.demand, Some(2351.0));
    assert_eq!(m.peak, Some(2589.0));
    assert_eq!(m.power, Some(0.0));
    assert_eq!(m.phases[2].voltage, Some(234.7));
    let gas = &m.channels[0];
    assert_eq!(gas.medium(), Some(Medium::Gas));
    assert_eq!(gas.value(), Some(112_384.0));
    assert_eq!(gas.at, parse_rfc3339("2020-05-12T11:45:58Z"));
    assert_eq!(gas.id.as_deref(), Some("7FLO2119033733"));
    let water = &m.channels[1];
    assert_eq!((water.number, water.medium()), (2, Some(Medium::Water)));
    assert_eq!(water.value(), Some(872_234.0));
    assert_eq!(water.id.as_deref(), Some("8SAG1234567890"));
}

#[test]
fn a_water_meter_on_dsmr_5() {
    let t = edited(
        DSMR5,
        "0-2:24.1.0(003)\n0-2:96.1.0()",
        "0-2:24.1.0(007)\n0-2:96.1.0(3333)\n0-2:24.2.1(170102192000W)(00012.345*m3)",
    );
    let m = one(&t).unwrap();
    let water = m.channels.iter().find(|c| c.number == 2).unwrap();
    assert_eq!(water.medium(), Some(Medium::Water));
    assert_eq!(water.value(), Some(12_345.0));
    assert_eq!(water.at, parse_rfc3339("2017-01-02T18:20:00Z"));
}

#[test]
fn a_bad_crc_is_dropped() {
    // One digit of a register changed, the CRC left as it was.
    let t = crlf(DSMR5).replace("1-0:1.8.1(000004.426*kWh)", "1-0:1.8.1(000004.427*kWh)");
    assert_eq!(one(t.as_bytes()), Err(Bad::Checksum));
    // Telegrams of DSMR 4 and later without their CRC are damaged.
    let cut = crlf(DSMR42).replace("!6796", "!");
    assert_eq!(one(cut.as_bytes()), Err(Bad::Damaged));
    let short = crlf(DSMR42).replace("!6796", "!67");
    assert_eq!(one(short.as_bytes()), Err(Bad::Damaged));
    // A byte whose parity failed is read as a zero byte.
    let zero = crlf(DSMR22).replace("00001.001*kWh", "000\u{0}1.001*kWh");
    assert_eq!(one(zero.as_bytes()), Err(Bad::Damaged));
    // A CRC in small letters is the same CRC.
    let small = crlf(DSMR5).replace("!6EEE", "!6eee");
    assert!(one(small.as_bytes()).is_ok());
}

#[test]
fn telegrams_are_found_in_what_a_port_passes_on() {
    let mut f = Framer::default();
    let mut all = b"7.0(00.000*kW)\r\n!1234\r\n".to_vec();
    all.extend(bytes(DSMR5));
    all.extend(bytes(DSMR22));
    // Byte by byte, as a slow port gives them.
    let mut frames = Vec::new();
    for b in &all {
        frames.extend(f.push(std::slice::from_ref(b)));
    }
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].crc, "6EEE");
    assert!(check(&frames[0]).is_ok());
    assert_eq!(frames[1].crc, "");
    assert!(check(&frames[1]).is_ok());
    assert_eq!(f.take_lost(), 0);

    // A telegram cut off by the next is lost, the next one read.
    let mut cut = bytes(DSMR42);
    cut.truncate(200);
    cut.extend(bytes(DSMR42));
    let frames = f.push(&cut);
    assert_eq!(frames.len(), 1);
    assert!(check(&frames[0]).is_ok());
    assert_eq!(f.take_lost(), 1);

    // Noise without a telegram is not kept.
    let frames = f.push(&vec![b'x'; MAX_TELEGRAM * 2]);
    assert!(frames.is_empty());
    assert!(f.buf.len() <= MAX_TELEGRAM);
}

#[test]
fn a_warmtelink_s_heat_meter_in_gj() {
    let m = one(&bytes(WARMTELINK)).unwrap();
    assert_eq!(m.version.as_deref(), Some("5.0"));
    // NWA is no maker this module names; the model is the rest.
    assert_eq!(
        (m.maker.as_deref(), m.model.as_deref()),
        (None, Some("WARMTELINK"))
    );
    assert!(m.imported.is_empty() && m.power.is_none());
    let heat = &m.channels[0];
    assert_eq!(heat.medium(), Some(Medium::Heat));
    // 4.986 GJ is 1,385,000 Wh.
    assert_eq!(heat.value(), Some(1_385_000.0));
    assert_eq!(heat.at, parse_rfc3339("2022-11-06T16:43:15Z"));
    assert!(!m.is_empty());
}

/// The M-Bus meters by their device type, each in its units, beside the
/// gas meter on channel 1: cold water (22) as water, heat at the outlet (4)
/// and the inlet (12), warm water (6), an electricity sub-meter (2),
/// cooling (10, 11); a heat cost allocator (8) and a heat meter in m³ are
/// not read.
#[test]
fn m_bus_meters_by_their_device_type() {
    let cases: [(&str, Option<Medium>, Option<f64>); 12] = [
        (
            "022)\n0-2:24.2.1(170102161005W)(00012.345*m3)",
            Some(Medium::Water),
            Some(12_345.0),
        ),
        (
            "004)
0-2:24.2.1(170102161005W)(00012.345*GJ)",
            Some(Medium::Heat),
            Some(3_429_166.667),
        ),
        (
            "012)
0-2:24.2.1(170102161005W)(01234.5*MJ)",
            Some(Medium::Heat),
            Some(342_916.667),
        ),
        (
            "004)
0-2:24.2.1(170102161005W)(000123.456*kWh)",
            Some(Medium::Heat),
            Some(123_456.0),
        ),
        (
            "004)
0-2:24.2.1(170102161005W)(0001.234567*MWh)",
            Some(Medium::Heat),
            Some(1_234_567.0),
        ),
        (
            "004)
0-2:24.2.1(170102161005W)(00012.345*m3)",
            Some(Medium::Heat),
            None,
        ),
        (
            "006)
0-2:24.2.1(170102161005W)(00012.345*m3)",
            Some(Medium::WarmWater),
            Some(12_345.0),
        ),
        (
            "002)
0-2:24.2.1(170102161005W)(001234.567*kWh)",
            Some(Medium::Electricity),
            Some(1_234_567.0),
        ),
        (
            "010)
0-2:24.2.1(170102161005W)(00001.000*GJ)",
            Some(Medium::Cooling),
            Some(277_777.778),
        ),
        (
            "011)
0-2:24.2.1(170102161005W)(00002.000*GJ)",
            Some(Medium::Cooling),
            Some(555_555.556),
        ),
        (
            "008)
0-2:24.2.1(170102161005W)(00012.345*m3)",
            None,
            None,
        ),
        (
            "013)
0-2:24.2.1(170102161005W)(00001.000*GJ)",
            None,
            None,
        ),
    ];
    for (line, medium, value) in cases {
        let t = dsmr5_with(&format!("0-2:24.1.0({line}"));
        let m = one(&t).unwrap();
        let c = m.channels.iter().find(|c| c.number == 2).unwrap();
        assert_eq!((c.medium(), c.value()), (medium, value), "{line}");
        assert_eq!(c.at, parse_rfc3339("2017-01-02T15:10:05Z"), "{line}");
    }
}
