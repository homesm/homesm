//! Ruuvi tags, in manufacturer data of company 0x0499: data formats 3
//! and 5, as Ruuvi publishes them. A value the tag marks as not available
//! is left out.

use crate::decode::{Decoded, Measure, Problem};

pub const COMPANY: u16 = 0x0499;

/// Reads Ruuvi manufacturer data; None for a data format this module does
/// not read.
pub fn parse(d: &[u8]) -> Option<Result<Decoded, Problem>> {
    match d.first()? {
        3 => Some(format3(d)),
        5 => Some(format5(d)),
        _ => None,
    }
}

fn be16(d: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([d[i], d[i + 1]])
}

fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round() / f
}

/// Format 5 ("RAWv2"), 24 bytes.
fn format5(d: &[u8]) -> Result<Decoded, Problem> {
    if d.len() < 18 {
        return Err(Problem::Malformed);
    }
    let mut out = Decoded {
        model: Some("RuuviTag".into()),
        ..Decoded::default()
    };
    let t = i16::from_be_bytes([d[1], d[2]]);
    if t != i16::MIN {
        out.measures
            .push((1, Measure::Temperature(round(f64::from(t) * 0.005, 3))));
    }
    let h = be16(d, 3);
    if h != u16::MAX {
        out.measures
            .push((1, Measure::Humidity(round(f64::from(h) * 0.0025, 3))));
    }
    let p = be16(d, 5);
    if p != u16::MAX {
        out.measures
            .push((1, Measure::Pressure(round((f64::from(p) + 50_000.0) / 100.0, 2))));
    }
    let power = be16(d, 13);
    let mv = power >> 5;
    if mv != 0x7FF {
        out.measures
            .push((1, Measure::BatteryVoltage(f64::from(mv + 1600) / 1000.0)));
    }
    let seq = be16(d, 16);
    if seq != u16::MAX {
        out.counter = Some(u32::from(seq));
    }
    Ok(out)
}

/// Format 3 ("RAWv1"), 14 bytes.
fn format3(d: &[u8]) -> Result<Decoded, Problem> {
    if d.len() < 14 {
        return Err(Problem::Malformed);
    }
    let mut out = Decoded {
        model: Some("RuuviTag".into()),
        ..Decoded::default()
    };
    out.measures.push((1, Measure::Humidity(f64::from(d[1]) / 2.0)));
    let whole = f64::from(d[2] & 0x7F) + f64::from(d[3]) / 100.0;
    let t = if d[2] & 0x80 != 0 { -whole } else { whole };
    out.measures.push((1, Measure::Temperature(round(t, 2))));
    let p = be16(d, 4);
    out.measures
        .push((1, Measure::Pressure(round((f64::from(p) + 50_000.0) / 100.0, 2))));
    out.measures
        .push((1, Measure::BatteryVoltage(f64::from(be16(d, 12)) / 1000.0)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::unhex;

    #[test]
    fn format_5() {
        // Ruuvi's published example of format 5.
        let d = parse(&unhex("0512FC5394C37C0004FFFC040CAC364200CDCBB8334C884F").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Temperature(24.3)),
                (1, Measure::Humidity(53.49)),
                (1, Measure::Pressure(1000.44)),
                (1, Measure::BatteryVoltage(2.977)),
            ]
        );
        assert_eq!(d.counter, Some(205));
        // Every value marked as not available.
        let d = parse(&unhex("058000FFFFFFFF800080008000FFFFFFFFFFFFFFFFFFFFFF").unwrap())
            .unwrap()
            .unwrap();
        assert!(d.measures.is_empty());
        assert_eq!(d.counter, None);
        assert_eq!(parse(&unhex("0512FC").unwrap()), Some(Err(Problem::Malformed)));
        assert_eq!(parse(&unhex("08").unwrap()), None);
    }

    #[test]
    fn format_3() {
        // Ruuvi's published example of format 3.
        let d = parse(&unhex("03291A1ECE1EFC18F94202CA0B53").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Humidity(20.5)),
                (1, Measure::Temperature(26.3)),
                (1, Measure::Pressure(1027.66)),
                (1, Measure::BatteryVoltage(2.899)),
            ]
        );
        let d = parse(&unhex("03FF FF63 0000 000000000000 0000").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(d.measures[1], (1, Measure::Temperature(-127.99)));
    }
}
