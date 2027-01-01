//! BTHome, the open format for broadcasting sensors (bthome.io): version 2
//! in service data 0xFCD2, and the older version 1 in 0x181C (plain) and
//! 0x181E (encrypted). Encrypted advertisements use AES-CCM with the
//! device's 16-byte key.

use crate::adv::Addr;
use crate::decode::{Decoded, Measure, Press, Problem, decrypt, le, le_signed};

pub const UUID_V2: u16 = 0xFCD2;
pub const UUID_V1: u16 = 0x181C;
pub const UUID_V1_ENCRYPTED: u16 = 0x181E;

/// Reads the service data (without its UUID) of a BTHome advertisement.
pub fn parse(addr: &Addr, uuid: u16, data: &[u8], key: Option<&[u8; 16]>) -> Result<Decoded, Problem> {
    match uuid {
        UUID_V2 => v2(addr, data, key),
        UUID_V1 => v1_objects(data, Decoded::default()),
        UUID_V1_ENCRYPTED => {
            // Cipher text, a 4-byte counter, a 4-byte tag.
            if data.len() < 9 {
                return Err(Problem::Malformed);
            }
            let key = key.ok_or(Problem::NeedsKey)?;
            let (rest, tag) = data.split_at(data.len() - 4);
            let (ct, counter) = rest.split_at(rest.len() - 4);
            let mut nonce = Vec::with_capacity(12);
            nonce.extend_from_slice(addr);
            nonce.extend_from_slice(&UUID_V1_ENCRYPTED.to_le_bytes());
            nonce.extend_from_slice(counter);
            let plain = decrypt(key, &nonce, &[0x11], ct, tag).ok_or(Problem::WrongKey)?;
            let d = Decoded {
                counter: Some(le(counter)),
                encrypted: true,
                ..Decoded::default()
            };
            v1_objects(&plain, d)
        }
        _ => Err(Problem::Malformed),
    }
}

fn v2(addr: &Addr, data: &[u8], key: Option<&[u8; 16]>) -> Result<Decoded, Problem> {
    let (&info, body) = data.split_first().ok_or(Problem::Malformed)?;
    if info >> 5 != 2 {
        return Err(Problem::Unsupported("a BTHome version other than 1 and 2"));
    }
    let mut d = Decoded {
        on_event: info & 0x04 != 0,
        ..Decoded::default()
    };
    if info & 0x01 == 0 {
        return v2_objects(body, d);
    }
    if body.len() < 9 {
        return Err(Problem::Malformed);
    }
    let key = key.ok_or(Problem::NeedsKey)?;
    let (rest, tag) = body.split_at(body.len() - 4);
    let (ct, counter) = rest.split_at(rest.len() - 4);
    let mut nonce = Vec::with_capacity(13);
    nonce.extend_from_slice(addr);
    nonce.extend_from_slice(&UUID_V2.to_le_bytes());
    nonce.push(info);
    nonce.extend_from_slice(counter);
    let plain = decrypt(key, &nonce, &[], ct, tag).ok_or(Problem::WrongKey)?;
    d.counter = Some(le(counter));
    d.encrypted = true;
    v2_objects(&plain, d)
}

/// The length of an object's value after its id, or None for an id this
/// table does not have (reading stops there, as the format says).
fn value_len(id: u8, rest: &[u8]) -> Option<usize> {
    Some(match id {
        0x00 | 0x01 | 0x09 | 0x0F..=0x11 | 0x15..=0x2F | 0x3A | 0x46 | 0x57..=0x59 | 0x60 | 0x64 | 0x65 => 1,
        0x02
        | 0x03
        | 0x06..=0x08
        | 0x0C..=0x0E
        | 0x12..=0x14
        | 0x3C
        | 0x3D
        | 0x3F
        | 0x40
        | 0x41
        | 0x43..=0x45
        | 0x47..=0x4A
        | 0x51
        | 0x52
        | 0x56
        | 0x5A
        | 0x5D..=0x5F
        | 0x61
        | 0xF0 => 2,
        0x04 | 0x05 | 0x0A | 0x0B | 0x42 | 0x4B | 0xF2 => 3,
        0x3E | 0x4C..=0x50 | 0x55 | 0x5B | 0x5C | 0x62 | 0x63 | 0xF1 => 4,
        // Text and raw: a length byte, then that many bytes.
        0x53 | 0x54 => 1 + usize::from(*rest.first()?),
        // A command: a length byte (low 5 bits), an opcode, the arguments.
        0x3B => 2 + usize::from(*rest.first()? & 0x1F),
        _ => return None,
    })
}

/// What an object id means, and its factor; `signed` as version 2 defines it.
fn meaning(id: u8, v: &[u8], signed: bool) -> Option<Measure> {
    let n = |f: f64| {
        let raw = if signed {
            f64::from(le_signed(v))
        } else {
            f64::from(le(v))
        };
        round(raw * f)
    };
    let on = || v.first().is_some_and(|b| *b != 0);
    Some(match id {
        0x01 => Measure::Battery(n(1.0)),
        0x02 | 0x45 | 0x57 | 0x58 => Measure::Temperature(n(match id {
            0x02 => 0.01,
            0x45 => 0.1,
            0x57 => 1.0,
            _ => 0.35,
        })),
        0x03 => Measure::Humidity(n(0.01)),
        0x2E => Measure::Humidity(n(1.0)),
        0x04 => Measure::Pressure(n(0.01)),
        0x05 => Measure::Illuminance(n(0.01)),
        // kWh with three decimals is Wh.
        0x0A | 0x4D => Measure::Energy(n(1.0)),
        0x0B | 0x5C => Measure::Power(n(0.01)),
        // Millivolts: the device's battery. Tenths of a volt: what it measures.
        0x0C => Measure::BatteryVoltage(n(0.001)),
        0x4A => Measure::Voltage(n(0.1)),
        0x43 | 0x5D => Measure::Current(n(0.001)),
        0x0D => Measure::Pm25(n(1.0)),
        0x0E => Measure::Pm10(n(1.0)),
        0x12 => Measure::Co2(n(1.0)),
        0x15 => Measure::BatteryLow(on()),
        0x17 => Measure::CarbonMonoxide(on()),
        0x11 | 0x1A | 0x1B | 0x2D => Measure::Open(on()),
        0x20 => Measure::Leak(on()),
        0x21 | 0x23 => Measure::Occupied(on()),
        0x29 => Measure::Smoke(on()),
        _ => return None,
    })
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Whether version 2 reads an object id as signed.
fn signed_v2(id: u8) -> bool {
    matches!(id, 0x02 | 0x08 | 0x3F | 0x45 | 0x57..=0x5D | 0x62 | 0x63)
}

fn press(event: u8) -> Option<Press> {
    Some(match event {
        0x01 => Press::Pressed,
        0x02 => Press::Multi(2),
        0x03 => Press::Multi(3),
        0x04..=0x06 | 0x80 => Press::Long,
        0x81 => Press::Released,
        _ => return None,
    })
}

/// Numbers the readings of each kind: the second temperature is instance 2.
fn add(d: &mut Decoded, m: Measure) {
    let (cap, value, _) = m.target();
    let n = d
        .measures
        .iter()
        .filter(|(_, x)| {
            let (c, v, _) = x.target();
            c == cap && v == value
        })
        .count();
    d.measures.push((n as u8 + 1, m));
}

fn v2_objects(b: &[u8], mut d: Decoded) -> Result<Decoded, Problem> {
    let mut i = 0;
    let mut buttons = 0u8;
    let mut flows = Vec::new();
    while i < b.len() {
        let id = b[i];
        let rest = &b[i + 1..];
        let Some(len) = value_len(id, rest) else { break };
        let Some(v) = rest.get(..len) else {
            return Err(Problem::Malformed);
        };
        i += 1 + len;
        match id {
            0x00 => {
                // The packet id tells a new report from a repeated one; an
                // encrypted advertisement's counter does that already.
                if d.counter.is_none() {
                    d.counter = Some(u32::from(v[0]));
                }
            }
            0x3A => {
                buttons = buttons.saturating_add(1);
                if let Some(p) = press(v[0]) {
                    d.presses.push((buttons, p));
                }
            }
            0xF1 => d.firmware = Some(format!("{}.{}.{}.{}", v[3], v[2], v[1], v[0])),
            0xF2 => d.firmware = Some(format!("{}.{}.{}", v[2], v[1], v[0])),
            // Gas in thousandths of a m³ (litres), as uint24 and uint32;
            // water in thousandths of a litre; a volume flow rate in
            // thousandths of a m³ an hour, to litres a minute.
            0x4B | 0x4C => add(&mut d, Measure::Gas(round(f64::from(le(v))))),
            0x4F => add(&mut d, Measure::Water(round(f64::from(le(v)) * 0.001))),
            0x49 => flows.push(round(f64::from(le(v)) / 60.0)),
            _ => {
                if let Some(m) = meaning(id, v, signed_v2(id)) {
                    add(&mut d, m);
                }
            }
        }
    }
    // A flow is the flow of the one meter the advertisement holds, gas or
    // water; with both or neither, of the device's meter it reported.
    let has = |d: &Decoded, gas: bool| {
        d.measures
            .iter()
            .any(|(_, m)| matches!((m, gas), (Measure::Gas(_), true) | (Measure::Water(_), false)))
    };
    for f in flows {
        match (has(&d, true), has(&d, false)) {
            (true, false) => add(&mut d, Measure::GasFlow(f)),
            (false, true) => add(&mut d, Measure::WaterFlow(f)),
            _ => d.flows.push(f),
        }
    }
    Ok(d)
}

/// Version 1: each object starts with a byte that holds its format (high
/// 3 bits: 0 unsigned, 1 signed, 2 float) and its length counting the id.
fn v1_objects(b: &[u8], mut d: Decoded) -> Result<Decoded, Problem> {
    let mut i = 0;
    while i < b.len() {
        let control = b[i];
        let len = usize::from(control & 0x1F);
        let format = control >> 5;
        let Some(obj) = b.get(i + 1..i + 1 + len) else {
            return Err(Problem::Malformed);
        };
        i += 1 + len;
        let Some((&id, v)) = obj.split_first() else {
            continue;
        };
        if v.is_empty() || v.len() > 4 {
            continue;
        }
        let m = match format {
            0 => meaning(id, v, false),
            1 => meaning(id, v, true),
            2 if v.len() == 4 => {
                // A float is taken as it is, without the factor.
                let x = f64::from(f32::from_le_bytes([v[0], v[1], v[2], v[3]]));
                meaning(id, &[0], false).map(|m| with_value(m, round(x)))
            }
            _ => None,
        };
        if let Some(m) = m {
            add(&mut d, m);
        }
    }
    Ok(d)
}

fn with_value(m: Measure, x: f64) -> Measure {
    use Measure::*;
    match m {
        Temperature(_) => Temperature(x),
        Humidity(_) => Humidity(x),
        Pressure(_) => Pressure(x),
        Illuminance(_) => Illuminance(x),
        Battery(_) => Battery(x),
        BatteryVoltage(_) => BatteryVoltage(x),
        Power(_) => Power(x),
        Voltage(_) => Voltage(x),
        Current(_) => Current(x),
        Energy(_) => Energy(x),
        Co2(_) => Co2(x),
        Pm25(_) => Pm25(x),
        Pm10(_) => Pm10(x),
        other => other,
    }
}

/// Builds the service data of a version 2 advertisement, encrypted when a
/// key is given: for tests and the simulated radio.
pub fn build_v2(addr: &Addr, objects: &[u8], key: Option<(&[u8; 16], u32)>, on_event: bool) -> Vec<u8> {
    let flag = if on_event { 0x04 } else { 0 };
    match key {
        None => {
            let mut out = vec![0x40 | flag];
            out.extend_from_slice(objects);
            out
        }
        Some((key, counter)) => {
            let info = 0x41 | flag;
            let mut nonce = Vec::with_capacity(13);
            nonce.extend_from_slice(addr);
            nonce.extend_from_slice(&UUID_V2.to_le_bytes());
            nonce.push(info);
            nonce.extend_from_slice(&counter.to_le_bytes());
            let sealed = crate::decode::encrypt(key, &nonce, &[], objects).unwrap_or_default();
            let (ct, tag) = sealed.split_at(sealed.len().saturating_sub(4));
            let mut out = vec![info];
            out.extend_from_slice(ct);
            out.extend_from_slice(&counter.to_le_bytes());
            out.extend_from_slice(tag);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::unhex;
    use crate::decode::parse_key;

    const ADDR: Addr = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA5];

    fn v2_hex(s: &str) -> Decoded {
        parse(&ADDR, UUID_V2, &unhex(s).unwrap(), None).unwrap()
    }

    #[test]
    fn the_formats_example() {
        // 0A16D2FC4002C40903BF13 from bthome.io: 25.00 °C and 50.55 %.
        let d = v2_hex("4002C40903BF13");
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(25.0)), (1, Measure::Humidity(50.55))]
        );
        assert!(!d.on_event && !d.encrypted);
    }

    #[test]
    fn objects_and_factors() {
        let d = v2_hex(
            "40 0009 0161 04138A01 05138A14 0C020C 0D120C 12E204 4A020C 5C02FBFFFF 4d12138a14 57EA 58EA 451101",
        );
        assert_eq!(d.counter, Some(9));
        assert_eq!(
            d.measures,
            vec![
                (1, Measure::Battery(97.0)),
                (1, Measure::Pressure(1008.83)),
                (1, Measure::Illuminance(13460.67)),
                (1, Measure::BatteryVoltage(3.074)),
                (1, Measure::Pm25(3090.0)),
                (1, Measure::Co2(1250.0)),
                (1, Measure::Voltage(307.4)),
                (1, Measure::Power(-12.78)),
                (1, Measure::Energy(344593170.0)),
                (1, Measure::Temperature(-22.0)),
                (2, Measure::Temperature(-7.7)),
                (3, Measure::Temperature(27.3)),
            ]
        );
    }

    #[test]
    fn binary_events_and_unknown_ids() {
        // Door open, motion, a button pressed twice and a second one held,
        // then an id this table does not have: reading stops there.
        let d = v2_hex("44 1A01 2101 3A02 3A04 F2000106 EE01 0161");
        assert!(d.on_event);
        assert_eq!(
            d.measures,
            vec![(1, Measure::Open(true)), (1, Measure::Occupied(true))]
        );
        assert_eq!(d.presses, vec![(1, Press::Multi(2)), (2, Press::Long)]);
        assert_eq!(d.firmware.as_deref(), Some("6.1.0"));
        // Text, raw and command objects are skipped by their length.
        let d = v2_hex("40 530C48656C6C6F20576F726C6421 3B010305 0161");
        assert_eq!(d.measures, vec![(1, Measure::Battery(97.0))]);
        assert_eq!(
            parse(&ADDR, UUID_V2, &unhex("4002C4").unwrap(), None),
            Err(Problem::Malformed)
        );
        assert!(matches!(
            parse(&ADDR, UUID_V2, &unhex("6002C409").unwrap(), None),
            Err(Problem::Unsupported(_))
        ));
    }

    #[test]
    fn encrypted_v2() {
        // The example of bthome.io's encryption page.
        let key = parse_key("231d39c1d7cc1ab1aee224cd096db932").unwrap();
        let data = unhex("41e445f3c9962b332211006c7c4519").unwrap();
        let d = parse(&ADDR, UUID_V2, &data, Some(&key)).unwrap();
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(25.06)), (1, Measure::Humidity(50.55))]
        );
        assert_eq!(d.counter, Some(1122867));
        assert!(d.encrypted);
        assert_eq!(parse(&ADDR, UUID_V2, &data, None), Err(Problem::NeedsKey));
        let mut wrong = key;
        wrong[5] ^= 0x40;
        assert_eq!(parse(&ADDR, UUID_V2, &data, Some(&wrong)), Err(Problem::WrongKey));
        assert_eq!(
            build_v2(
                &ADDR,
                &unhex("02ca0903bf13").unwrap(),
                Some((&key, 1122867)),
                false
            ),
            data
        );
    }

    #[test]
    fn version_1() {
        // 1C18 2302C409 0303BF13 from bthome.io's page on version 1.
        let d = parse(&ADDR, UUID_V1, &unhex("2302C4090303BF13").unwrap(), None).unwrap();
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(25.0)), (1, Measure::Humidity(50.55))]
        );
        // Encrypted version 1: the nonce has the UUID 0x181E and no info byte,
        // and 0x11 is the associated data.
        let key = parse_key("231d39c1d7cc1ab1aee224cd096db932").unwrap();
        let plain = unhex("2302C4090303BF13").unwrap();
        let counter = 7u32.to_le_bytes();
        let mut nonce = ADDR.to_vec();
        nonce.extend_from_slice(&[0x1E, 0x18]);
        nonce.extend_from_slice(&counter);
        let sealed = crate::decode::encrypt(&key, &nonce, &[0x11], &plain).unwrap();
        let (ct, tag) = sealed.split_at(sealed.len() - 4);
        let mut data = ct.to_vec();
        data.extend_from_slice(&counter);
        data.extend_from_slice(tag);
        let d = parse(&ADDR, UUID_V1_ENCRYPTED, &data, Some(&key)).unwrap();
        assert_eq!(d.counter, Some(7));
        assert_eq!(d.measures.len(), 2);
    }

    /// The format's gas, water and volume flow objects, as its examples
    /// write them (`4B138A14`: 1346.067 m³; `4C41018A01`: 25821.505 m³;
    /// `4F87562A01`: 19551.879 L; `49DC87`: 34.780 m³/h): gas and water in
    /// litres, a flow in litres a minute, the flow the one meter's its
    /// advertisement holds.
    #[test]
    fn gas_water_and_their_flow() {
        use Measure::{Gas, GasFlow, Water, WaterFlow};
        assert_eq!(v2_hex("40 4B138A14").measures, vec![(1, Gas(1_346_067.0))]);
        assert_eq!(v2_hex("40 4C41018A01").measures, vec![(1, Gas(25_821_505.0))]);
        assert_eq!(v2_hex("40 4F87562A01").measures, vec![(1, Water(19_551.879))]);
        let d = v2_hex("40 49DC87 4F87562A01");
        assert_eq!(d.measures, vec![(1, Water(19_551.879)), (1, WaterFlow(579.667))]);
        assert!(d.flows.is_empty());
        assert_eq!(
            v2_hex("40 49DC87 4B138A14").measures,
            vec![(1, Gas(1_346_067.0)), (1, GasFlow(579.667))]
        );
        // Alone, or beside both, the flow's meter is the device's.
        let d = v2_hex("40 49DC87");
        assert!(d.measures.is_empty());
        assert_eq!(d.flows, [579.667]);
        let d = v2_hex("40 49DC87 4B138A14 4F87562A01");
        assert_eq!(d.measures, vec![(1, Gas(1_346_067.0)), (1, Water(19_551.879))]);
        assert_eq!(d.flows, [579.667]);
        // A second gas meter is the second instance.
        assert_eq!(
            v2_hex("40 4B138A14 4C41018A01").measures,
            vec![(1, Gas(1_346_067.0)), (2, Gas(25_821_505.0))]
        );
        // Each in its meter, never an energy meter's.
        for (m, cap, value) in [
            (Gas(1.0), "gas_meter", "volume"),
            (Water(1.0), "water_meter", "volume"),
            (GasFlow(1.0), "gas_meter", "flow"),
            (WaterFlow(1.0), "water_meter", "flow"),
        ] {
            assert_eq!((m.target().0, m.target().1), (cap, value));
        }
    }
}
