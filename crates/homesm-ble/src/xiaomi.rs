//! Xiaomi's MiBeacon, in service data 0xFE95: thermometers, plant,
//! door, motion and flood sensors. Versions 4 and 5 are encrypted with
//! AES-CCM and the device's 16-byte bind key; the older encryption of
//! versions 2 and 3 is not read.

use crate::adv::Addr;
use crate::decode::{Decoded, Measure, Problem, decrypt, le, le_signed, reversed};

pub const UUID: u16 = 0xFE95;

/// What a model is, by its product id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Climate,
    Plant,
    Motion,
    Door,
    Flood,
}

/// Product ids and models, from public device information.
const MODELS: &[(u16, &str, Sort)] = &[
    (0x0098, "HHCCJCY01", Sort::Plant),
    (0x01AA, "LYWSDCGQ", Sort::Climate),
    (0x0347, "CGG1", Sort::Climate),
    (0x0387, "MHO-C401", Sort::Climate),
    (0x03BC, "GCLS002", Sort::Plant),
    (0x03D6, "CGH1", Sort::Door),
    (0x045B, "LYWSD02", Sort::Climate),
    (0x055B, "LYWSD03MMC", Sort::Climate),
    (0x0576, "CGD1", Sort::Climate),
    (0x066F, "CGDK2", Sort::Climate),
    (0x06D3, "MHO-C303", Sort::Climate),
    (0x0863, "SJWS01LM", Sort::Flood),
    (0x098B, "MCCGQ02HL", Sort::Door),
    (0x0A83, "CGPR1", Sort::Motion),
    (0x0A8D, "RTCGQ02LM", Sort::Motion),
    (0x0B48, "CGG1", Sort::Climate),
    (0x1203, "XMWSDJ04MMC", Sort::Climate),
    (0x16E4, "LYWSD02MMC", Sort::Climate),
    (0x1889, "MS1BB(MI)", Sort::Door),
    (0x2542, "LYWSD02MMC", Sort::Climate),
    (0x2832, "MJWSD05MMC", Sort::Climate),
    (0x3531, "XMPIRO2SXS", Sort::Motion),
    (0x3F0F, "RS1BB(MI)", Sort::Flood),
    (0x4683, "XMOSB01XS", Sort::Motion),
    (0x4C47, "MJWSD05MMC", Sort::Climate),
    (0x4F59, "CGDK3", Sort::Climate),
    (0x520B, "KS2BB", Sort::Climate),
    (0x55B5, "MJWSD06MMC", Sort::Climate),
    (0x5BEA, "MJWSD06MMC", Sort::Climate),
    (0x5DB1, "MBS17", Sort::Climate),
    (0x78DB, "ESM787", Sort::Climate),
];

/// The model and what it is, by product id.
pub fn model(product: u16) -> Option<(&'static str, Sort)> {
    MODELS
        .iter()
        .find(|(p, _, _)| *p == product)
        .map(|(_, m, s)| (*m, *s))
}

/// What a model is, by the name `parse` gave it.
pub fn sort_of(model: &str) -> Option<Sort> {
    MODELS.iter().find(|(_, m, _)| *m == model).map(|(_, _, s)| *s)
}

/// The model's name, or one made of the product id.
fn model_name(product: u16) -> String {
    model(product)
        .map(|(m, _)| m.to_owned())
        .unwrap_or_else(|| format!("MiBeacon {product:04X}"))
}

/// The model its header names, which is not encrypted.
pub fn header_model(data: &[u8]) -> Option<String> {
    let p = data.get(2..4)?;
    Some(model_name(u16::from_le_bytes([p[0], p[1]])))
}

/// Reads the service data (without its UUID) of a MiBeacon advertisement.
pub fn parse(addr: &Addr, data: &[u8], key: Option<&[u8; 16]>) -> Result<Decoded, Problem> {
    if data.len() < 5 {
        return Err(Problem::Malformed);
    }
    let control = u16::from_le_bytes([data[0], data[1]]);
    let version = control >> 12;
    if control & 0x0080 != 0 {
        return Err(Problem::Unsupported("MiBeacon mesh advertisements"));
    }
    if version < 2 {
        return Err(Problem::Unsupported("MiBeacon before version 2"));
    }
    let encrypted = control & 0x0008 != 0;
    let product = u16::from_le_bytes([data[2], data[3]]);
    let frame = data[4];
    let mut i = 5;
    if control & 0x0010 != 0 {
        let mac = data.get(5..11).ok_or(Problem::Malformed)?;
        // Written the other way round; it must be the address it came from.
        if mac != reversed(addr) {
            return Err(Problem::Malformed);
        }
        i += 6;
    }
    if control & 0x0020 != 0 {
        let cap = *data.get(i).ok_or(Problem::Malformed)?;
        i += 1;
        if cap & 0x20 != 0 {
            i += 1;
        }
    }
    let mut d = Decoded {
        model: Some(model_name(product)),
        counter: Some(u32::from(frame)),
        on_event: matches!(model(product), Some((_, Sort::Door | Sort::Flood | Sort::Motion))),
        ..Decoded::default()
    };
    if control & 0x0040 == 0 {
        // Says only what it is: nothing to read.
        return Ok(d);
    }
    let payload = data.get(i..).ok_or(Problem::Malformed)?;
    if !encrypted {
        objects(payload, product, &mut d)?;
        return Ok(d);
    }
    if version <= 3 {
        return Err(Problem::Unsupported(
            "the older MiBeacon encryption (versions 2 and 3)",
        ));
    }
    // Cipher text, a 3-byte extension of the frame counter, a 4-byte tag.
    if payload.len() < 3 + 3 + 4 {
        return Err(Problem::Malformed);
    }
    let key = key.ok_or(Problem::NeedsKey)?;
    let (rest, tag) = payload.split_at(payload.len() - 4);
    let (ct, ext) = rest.split_at(rest.len() - 3);
    let mut nonce = Vec::with_capacity(12);
    nonce.extend_from_slice(&reversed(addr));
    nonce.extend_from_slice(&data[2..5]);
    nonce.extend_from_slice(ext);
    let plain = decrypt(key, &nonce, &[0x11], ct, tag).ok_or(Problem::WrongKey)?;
    d.counter = Some(u32::from(frame) | (le(ext) << 8));
    d.encrypted = true;
    objects(&plain, product, &mut d)?;
    Ok(d)
}

fn objects(b: &[u8], product: u16, d: &mut Decoded) -> Result<(), Problem> {
    let sort = model(product).map(|(_, s)| s);
    let mut i = 0;
    while i + 3 <= b.len() {
        let id = u16::from_le_bytes([b[i], b[i + 1]]);
        let len = usize::from(b[i + 2]);
        let v = b.get(i + 3..i + 3 + len).ok_or(Problem::Malformed)?;
        i += 3 + len;
        let f32le = || (len == 4).then(|| f64::from(f32::from_le_bytes([v[0], v[1], v[2], v[3]])));
        let first = v.first().copied();
        let mut put = |m: Measure| d.measures.push((1, m));
        match id {
            0x1004 if len == 2 => put(Measure::Temperature(f64::from(le_signed(v)) / 10.0)),
            0x1006 if len == 2 => put(Measure::Humidity(f64::from(le(v)) / 10.0)),
            0x100D if len == 4 => {
                put(Measure::Temperature(f64::from(le_signed(&v[..2])) / 10.0));
                put(Measure::Humidity(f64::from(le(&v[2..])) / 10.0));
            }
            0x100A | 0x4803 | 0x4C03 => {
                if let Some(x) = first.filter(|x| *x <= 100) {
                    put(Measure::Battery(f64::from(x)));
                }
            }
            // A light level in lux on plant and motion sensors; on others a
            // flag of light, which is not read.
            0x1007 if len == 3 && matches!(sort, Some(Sort::Plant | Sort::Motion)) => {
                put(Measure::Illuminance(f64::from(le(v))))
            }
            0x4805 => {
                if let Some(x) = f32le() {
                    put(Measure::Illuminance(round(x)));
                }
            }
            0x1014 | 0x4806 => {
                if let Some(x) = first {
                    put(Measure::Leak(x > 0));
                }
            }
            0x1015 => {
                if let Some(x) = first {
                    put(Measure::Smoke(x > 0));
                }
            }
            // 0 open, 1 closed, 2 left open.
            0x1019 => match first {
                Some(0 | 2) => put(Measure::Open(true)),
                Some(1) => put(Measure::Open(false)),
                _ => {}
            },
            // 1 opened, 2 closed.
            0x4804 => match first {
                Some(1) => put(Measure::Open(true)),
                Some(2) => put(Measure::Open(false)),
                _ => {}
            },
            // Motion; with a light level on some.
            0x0003 => put(Measure::Occupied(true)),
            0x000F if len == 3 => {
                put(Measure::Occupied(true));
                if product == 0x0A83 {
                    put(Measure::Illuminance(f64::from(le(v))));
                }
            }
            0x4A08 => {
                put(Measure::Occupied(true));
                if let Some(x) = f32le() {
                    put(Measure::Illuminance(round(x)));
                }
            }
            // "No motion for so many seconds": motion has ended.
            0x1017 | 0x4818 if le(v) > 0 => put(Measure::Occupied(false)),
            0x4C01 => {
                if let Some(x) = f32le() {
                    put(Measure::Temperature(round(x)));
                }
            }
            0x4C02 => {
                if let Some(x) = first.filter(|x| *x <= 100) {
                    put(Measure::Humidity(f64::from(x)));
                }
            }
            0x4C08 => {
                if let Some(x) = f32le() {
                    put(Measure::Humidity(round(x)));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn round(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Builds the service data of a version 5 advertisement, encrypted when a
/// key is given: for tests and the simulated radio.
pub fn build(addr: &Addr, product: u16, frame: u8, objects: &[u8], key: Option<(&[u8; 16], u32)>) -> Vec<u8> {
    let control: u16 = 0x5000 | 0x0040 | if key.is_some() { 0x0008 } else { 0 };
    let mut out = control.to_le_bytes().to_vec();
    out.extend_from_slice(&product.to_le_bytes());
    out.push(frame);
    match key {
        None => out.extend_from_slice(objects),
        Some((key, ext)) => {
            let ext = &ext.to_le_bytes()[..3];
            let mut nonce = reversed(addr).to_vec();
            nonce.extend_from_slice(&out[2..5]);
            nonce.extend_from_slice(ext);
            let sealed = crate::decode::encrypt(key, &nonce, &[0x11], objects).unwrap_or_default();
            let (ct, tag) = sealed.split_at(sealed.len().saturating_sub(4));
            out.extend_from_slice(ct);
            out.extend_from_slice(ext);
            out.extend_from_slice(tag);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::{parse_addr, unhex};
    use crate::decode::parse_key;

    #[test]
    fn plain_objects() {
        let addr = parse_addr("58:2D:34:35:93:21").unwrap();
        // Version 5, objects, the MAC included: temperature and humidity.
        let mut data = unhex("5050AA01 1A").unwrap();
        data.extend_from_slice(&reversed(&addr));
        data.extend_from_slice(&unhex("0D1004 D200 B801").unwrap());
        let d = parse(&addr, &data, None).unwrap();
        assert_eq!(d.model.as_deref(), Some("LYWSDCGQ"));
        assert_eq!(d.counter, Some(0x1A));
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(21.0)), (1, Measure::Humidity(44.0))]
        );
        // The MAC must be the address it came from.
        let other = parse_addr("58:2D:34:35:93:22").unwrap();
        assert_eq!(parse(&other, &data, None), Err(Problem::Malformed));
        // A battery object, and one with no objects at all.
        let d = parse(&addr, &unhex("4050AA01 1B 0A1001 5D").unwrap(), None).unwrap();
        assert_eq!(d.measures, vec![(1, Measure::Battery(93.0))]);
        let d = parse(&addr, &unhex("2020AA01 1B 08").unwrap(), None).unwrap();
        assert!(d.measures.is_empty());
        assert!(matches!(
            parse(&addr, &unhex("C850AA01 1B").unwrap(), None),
            Err(Problem::Unsupported(_))
        ));
    }

    #[test]
    fn encrypted_v5() {
        let addr = parse_addr("A4:C1:38:56:53:84").unwrap();
        let key = parse_key("b2d46f0b4ed6c1b7ad38ec8bf5ac07f4").unwrap();
        // Temperature 22.3 °C and humidity 45.6 %, then the battery.
        let data = build(
            &addr,
            0x055B,
            0x30,
            &unhex("0D1004DF00C801").unwrap(),
            Some((&key, 0x000102)),
        );
        let d = parse(&addr, &data, Some(&key)).unwrap();
        assert_eq!(d.model.as_deref(), Some("LYWSD03MMC"));
        assert!(d.encrypted);
        assert_eq!(d.counter, Some(0x00010230));
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(22.3)), (1, Measure::Humidity(45.6))]
        );
        assert_eq!(parse(&addr, &data, None), Err(Problem::NeedsKey));
        let wrong = parse_key("00d46f0b4ed6c1b7ad38ec8bf5ac07f4").unwrap();
        assert_eq!(parse(&addr, &data, Some(&wrong)), Err(Problem::WrongKey));
        // The battery and the newer objects of version 5.
        let data = build(
            &addr,
            0x055B,
            0x31,
            &unhex("0A10015A 014C04 0000B441 024C0132").unwrap(),
            Some((&key, 3)),
        );
        let d = parse(&addr, &data, Some(&key)).unwrap();
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Battery(90.0)),
                (1, Measure::Temperature(22.5)),
                (1, Measure::Humidity(50.0))
            ]
        );
    }

    #[test]
    fn sensors() {
        let addr = parse_addr("E7:2E:01:00:00:01").unwrap();
        let open = parse(
            &addr,
            &build(&addr, 0x098B, 1, &unhex("191001 00").unwrap(), None),
            None,
        )
        .unwrap();
        assert_eq!(open.measures, vec![(1, Measure::Open(true))]);
        assert!(open.on_event);
        let moved = parse(
            &addr,
            &build(&addr, 0x3531, 2, &unhex("084A04 00002042").unwrap(), None),
            None,
        )
        .unwrap();
        assert_eq!(
            moved.measures,
            vec![(1, Measure::Occupied(true)), (1, Measure::Illuminance(40.0))]
        );
        let ended = parse(
            &addr,
            &build(&addr, 0x3531, 3, &unhex("184802 7800").unwrap(), None),
            None,
        )
        .unwrap();
        assert_eq!(ended.measures, vec![(1, Measure::Occupied(false))]);
        let plant = parse(
            &addr,
            &build(&addr, 0x0098, 4, &unhex("071003 E80300").unwrap(), None),
            None,
        )
        .unwrap();
        assert_eq!(plant.measures, vec![(1, Measure::Illuminance(1000.0))]);
        // A length running past the end.
        assert_eq!(
            parse(
                &addr,
                &build(&addr, 0x0098, 5, &unhex("071009 E8").unwrap(), None),
                None
            ),
            Err(Problem::Malformed)
        );
    }
}
