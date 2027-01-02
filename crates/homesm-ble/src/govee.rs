//! Govee thermometers and hygrometers, in their manufacturer data. The
//! model comes from the name the device announces (`GVH5075_1A2B`,
//! `Govee_H5074_1A2B`); the layout from the company id and the length.
//! Some models (H5072, H5075, H5074, H5179) send their readings only in
//! answer to an active scan.

use crate::decode::{Decoded, Measure};

/// The models whose readings come only in a scan response.
const ACTIVE: &[&str] = &["H5072", "H5075", "H5129", "H5074", "H5179"];

/// Whether a model answers only active scans.
pub fn needs_active_scan(model: &str) -> bool {
    ACTIVE.contains(&model)
}

/// `H5075` from `GVH5075_1A2B`, `Govee_H5074_1A2B`, `GV5179_1A2B` or
/// `B5178_1A2B`.
pub fn model_from_name(name: &str) -> Option<String> {
    let rest = name
        .strip_prefix("GVH")
        .or_else(|| name.strip_prefix("Govee_H"))
        .or_else(|| name.strip_prefix("GV"))
        .or_else(|| name.strip_prefix("B"))?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() != 4 || !digits.starts_with('5') {
        return None;
    }
    Some(format!("H{digits}"))
}

/// Three bytes, big-endian: the temperature in tenths times 1,000 plus the
/// humidity in tenths; the top bit says the temperature is below zero.
fn packed(b: &[u8]) -> (f64, f64) {
    let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    let negative = v & 0x80_0000 != 0;
    let v = v & 0x7F_FFFF;
    let t = f64::from(v / 1000) / 10.0;
    let h = f64::from(v % 1000) / 10.0;
    (if negative { -t } else { t }, h)
}

fn plausible(t: f64, h: f64) -> bool {
    (-40.0..=100.0).contains(&t) && (0.0..=100.0).contains(&h)
}

/// Reads manufacturer data (without the company id). `model` is the model
/// from the device's name, when known: company id 0x0001 is read only then,
/// because it is not Govee's alone.
pub fn parse(model: Option<&str>, company: u16, d: &[u8]) -> Option<Decoded> {
    let mut out = Decoded {
        model: model.map(str::to_owned),
        ..Decoded::default()
    };
    let mut put = |instance: u8, t: f64, h: f64, battery: Option<u8>| {
        if plausible(t, h) {
            out.measures.push((instance, Measure::Temperature(t)));
            out.measures.push((instance, Measure::Humidity(h)));
        }
        if let Some(b) = battery.filter(|b| *b <= 100) {
            out.measures.push((1, Measure::Battery(f64::from(b))));
        }
    };
    let le16 = |i: usize| f64::from(i16::from_le_bytes([d[i], d[i + 1]])) / 100.0;
    let leu16 = |i: usize| f64::from(u16::from_le_bytes([d[i], d[i + 1]])) / 100.0;
    match (company, d.len()) {
        // H5072, H5075 and their kind: packed, then the battery with an
        // error flag in its top bit.
        (0xEC88, 6) => {
            if d[4] & 0x80 == 0 {
                let (t, h) = packed(&d[1..4]);
                put(1, t, h, Some(d[4] & 0x7F));
            }
        }
        // H5074, and H5051, H5052, H5071: hundredths, little-endian.
        (0xEC88, 7) | (0xEC88, 9) => put(1, le16(1), leu16(3), Some(d[5])),
        // H5179.
        (0x8801, 9) => put(1, le16(4), leu16(6), Some(d[8])),
        // H5100 to H5105, H5108, H5110, H5174, H5177.
        (0x0001, 6) | (0x0001, 8) if model.is_some() => {
            if d[5] & 0x80 == 0 {
                let (t, h) = packed(&d[2..5]);
                put(1, t, h, Some(d[5] & 0x7F));
            }
        }
        // H5178: a main sensor and a remote one, told apart by d[2].
        (0x0001, 9) if model.is_some() => {
            if d[6] & 0x80 == 0 {
                let (t, h) = packed(&d[3..6]);
                let instance = if d[2] == 1 { 2 } else { 1 };
                put(instance, t, h, Some(d[6] & 0x7F));
            }
        }
        _ => return None,
    }
    if out.model.is_none() {
        out.model = Some(
            match (company, d.len()) {
                (0xEC88, 6) => "H5075",
                (0xEC88, 7) => "H5074",
                (0xEC88, _) => "H5051",
                _ => "H5179",
            }
            .to_owned(),
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::unhex;

    #[test]
    fn names() {
        assert_eq!(model_from_name("GVH5075_1A2B").as_deref(), Some("H5075"));
        assert_eq!(model_from_name("Govee_H5074_ABCD").as_deref(), Some("H5074"));
        assert_eq!(model_from_name("GV5179_1234").as_deref(), Some("H5179"));
        assert_eq!(model_from_name("B5178_1234").as_deref(), Some("H5178"));
        assert_eq!(model_from_name("Bedroom"), None);
        assert_eq!(model_from_name("GVH60_1"), None);
        assert!(needs_active_scan("H5075"));
        assert!(!needs_active_scan("H5101"));
    }

    #[test]
    fn layouts() {
        // 0x031D3A = 204090: 20.4 °C, 9.0 %; battery 100 %.
        let d = parse(Some("H5075"), 0xEC88, &unhex("00031D3A6400").unwrap()).unwrap();
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Temperature(20.4)),
                (1, Measure::Humidity(9.0)),
                (1, Measure::Battery(100.0))
            ]
        );
        // Below zero: the top bit. 0x80 | 0x00, 0x30D4 = 12500: -1.2 °C, 50.0 %.
        let d = parse(None, 0xEC88, &unhex("008030D43200").unwrap()).unwrap();
        assert_eq!(d.model.as_deref(), Some("H5075"));
        assert_eq!(d.measures[0], (1, Measure::Temperature(-1.2)));
        assert_eq!(d.measures[1], (1, Measure::Humidity(50.0)));
        // The error flag in the battery byte: no readings.
        assert!(
            parse(None, 0xEC88, &unhex("00031D3AE400").unwrap())
                .unwrap()
                .measures
                .is_empty()
        );
        // H5074: 0x0898 = 22.00 °C, 0x1194 = 45.00 %, battery 0x5A.
        let d = parse(Some("H5074"), 0xEC88, &unhex("0098089411 5A02").unwrap()).unwrap();
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Temperature(22.0)),
                (1, Measure::Humidity(45.0)),
                (1, Measure::Battery(90.0))
            ]
        );
        // H5101: company 0x0001, read only with a model.
        let data = unhex("0101031D3A64").unwrap();
        assert!(parse(None, 0x0001, &data).is_none());
        assert_eq!(parse(Some("H5101"), 0x0001, &data).unwrap().measures.len(), 3);
        // H5179: hundredths at 4.
        let d = parse(None, 0x8801, &unhex("EC000101 9808 9411 3C").unwrap()).unwrap();
        assert_eq!(d.measures[0], (1, Measure::Temperature(22.0)));
        // H5178's remote sensor is the second instance.
        let d = parse(Some("H5178"), 0x0001, &unhex("01010103 1D3A 64 0000").unwrap()).unwrap();
        assert_eq!(d.measures[0], (2, Measure::Temperature(20.4)));
        assert!(parse(None, 0x0499, &unhex("05").unwrap()).is_none());
    }
}
