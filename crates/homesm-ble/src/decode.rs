//! What an advertisement says, in the catalogue's terms: the families read
//! here, their readings and button presses, and the AES-CCM that encrypted
//! BTHome and Xiaomi advertisements use.

use homesm_base::Data;
use serde::{Deserialize, Serialize};

use crate::adv::{Addr, Advert};
use crate::{bthome, govee, ibeacon, ruuvi, switchbot, xiaomi};

/// A family of devices, each with its own published format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Bthome,
    Xiaomi,
    Ibeacon,
    Govee,
    Ruuvi,
    Switchbot,
}

/// One reading, already in the catalogue's unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Measure {
    /// °C
    Temperature(f64),
    /// %
    Humidity(f64),
    /// hPa
    Pressure(f64),
    /// lx
    Illuminance(f64),
    /// %
    Battery(f64),
    BatteryLow(bool),
    /// V, of the device's battery
    BatteryVoltage(f64),
    /// W
    Power(f64),
    /// V, of what the device measures
    Voltage(f64),
    /// A
    Current(f64),
    /// Wh
    Energy(f64),
    /// L: a gas meter's total.
    Gas(f64),
    /// L: a water meter's total.
    Water(f64),
    /// L/min: a gas meter's flow, and a water meter's.
    GasFlow(f64),
    WaterFlow(f64),
    /// ppm
    Co2(f64),
    /// µg/m³
    Pm25(f64),
    /// µg/m³
    Pm10(f64),
    Open(bool),
    Leak(bool),
    Occupied(bool),
    Smoke(bool),
    CarbonMonoxide(bool),
}

impl Measure {
    /// The capability and value it is in the catalogue, and its data.
    pub fn target(&self) -> (&'static str, &'static str, Data) {
        use Measure::*;
        let n = |c, v, x: f64| (c, v, Data::Number(x));
        let b = |c, v, x: bool| (c, v, Data::Bool(x));
        match *self {
            Temperature(x) => n("temperature_measurement", "temperature", x),
            Humidity(x) => n("humidity_measurement", "humidity", x),
            Pressure(x) => n("pressure_measurement", "pressure", x),
            Illuminance(x) => n("illuminance_measurement", "illuminance", x),
            Battery(x) => n("battery", "level", x),
            BatteryLow(x) => b("battery", "low", x),
            BatteryVoltage(x) => n("battery", "voltage", x),
            Power(x) => n("power_measurement", "power", x),
            Voltage(x) => n("power_measurement", "voltage", x),
            Current(x) => n("power_measurement", "current", x),
            Energy(x) => n("energy_meter", "imported", x),
            Gas(x) => n("gas_meter", "volume", x),
            Water(x) => n("water_meter", "volume", x),
            GasFlow(x) => n("gas_meter", "flow", x),
            WaterFlow(x) => n("water_meter", "flow", x),
            Co2(x) => n("co2_measurement", "co2", x),
            Pm25(x) => n("pm25_measurement", "pm25", x),
            Pm10(x) => n("pm10_measurement", "pm10", x),
            Open(x) => b("contact", "open", x),
            Leak(x) => b("water_leak", "leak", x),
            Occupied(x) => b("occupancy", "occupied", x),
            Smoke(x) => b("smoke", "detected", x),
            CarbonMonoxide(x) => b("carbon_monoxide", "detected", x),
        }
    }

    /// A short text for the set-up list: "21.4 °C".
    pub fn words(&self) -> String {
        use Measure::*;
        match *self {
            Temperature(x) => format!("{x:.1} °C"),
            Humidity(x) => format!("{x:.0} % humidity"),
            Pressure(x) => format!("{x:.0} hPa"),
            Illuminance(x) => format!("{x:.0} lx"),
            Battery(x) => format!("battery {x:.0} %"),
            BatteryLow(x) => if x { "battery low" } else { "battery fine" }.into(),
            BatteryVoltage(x) => format!("battery {x:.2} V"),
            Power(x) => format!("{x:.1} W"),
            Voltage(x) => format!("{x:.1} V"),
            Current(x) => format!("{x:.2} A"),
            Energy(x) => format!("{:.2} kWh", x / 1000.0),
            Gas(x) => format!("gas {:.3} m³", x / 1000.0),
            Water(x) => format!("water {x:.1} L"),
            GasFlow(x) | WaterFlow(x) => format!("{x:.1} L/min"),
            Co2(x) => format!("CO₂ {x:.0} ppm"),
            Pm25(x) => format!("PM2.5 {x:.0} µg/m³"),
            Pm10(x) => format!("PM10 {x:.0} µg/m³"),
            Open(x) => if x { "open" } else { "closed" }.into(),
            Leak(x) => if x { "wet" } else { "dry" }.into(),
            Occupied(x) => if x { "motion" } else { "no motion" }.into(),
            Smoke(x) => if x { "smoke" } else { "no smoke" }.into(),
            CarbonMonoxide(x) => if x {
                "carbon monoxide"
            } else {
                "no carbon monoxide"
            }
            .into(),
        }
    }
}

/// A press of a button, in the catalogue's `button` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Pressed,
    Multi(u8),
    Long,
    Released,
}

/// An iBeacon's identity: its UUID, major and minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Beacon {
    pub uuid: [u8; 16],
    pub major: u16,
    pub minor: u16,
}

/// What one advertisement held.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decoded {
    /// The model, where the advertisement says it.
    pub model: Option<String>,
    /// Readings with the instance of their kind (1 for the first
    /// temperature, 2 for a second one).
    pub measures: Vec<(u8, Measure)>,
    /// Presses with the button's number, from 1.
    pub presses: Vec<(u8, Press)>,
    /// A counter that tells a new report from a repeated one.
    pub counter: Option<u32>,
    /// The device reports only when something happens (a button, a door),
    /// so silence is not a fault.
    pub on_event: bool,
    pub firmware: Option<String>,
    pub beacon: Option<Beacon>,
    /// The beacon's signal strength at 1 m, in dBm.
    pub power_1m: Option<i8>,
    /// It was encrypted, and decrypted with the device's key.
    pub encrypted: bool,
    /// Flows (L/min) whose meter the advertisement does not tell: the
    /// device's one gas or water meter's, by what it reported before.
    pub flows: Vec<f64>,
}

/// Why an advertisement of a known family could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Encrypted, and no key was given.
    NeedsKey,
    /// Encrypted, and the key does not open it.
    WrongKey,
    /// A part of the format this module does not read.
    Unsupported(&'static str),
    /// Shorter or otherwise not as the format says.
    Malformed,
}

/// The outcome for an advertisement of a family this module knows.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub family: Family,
    pub result: Result<Decoded, Problem>,
}

impl Heard {
    /// The model, also of an advertisement that could not be read where its
    /// header names it.
    pub fn model(&self, adv: &Advert) -> Option<String> {
        match &self.result {
            Ok(d) => d.model.clone(),
            Err(_) if self.family == Family::Xiaomi => {
                adv.service(xiaomi::UUID).and_then(xiaomi::header_model)
            }
            Err(_) if self.family == Family::Switchbot => switchbot::model(adv).map(|m| m.name().to_owned()),
            Err(_) => None,
        }
    }
}

/// What is known of a device before its advertisement is read: for one that
/// was added, its family, model and key.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hint<'a> {
    pub family: Option<Family>,
    pub model: Option<&'a str>,
    pub key: Option<&'a [u8; 16]>,
}

/// The service data (16-bit UUIDs) and the manufacturer ids the families
/// read here are recognised by; an advertisement with none of them is of
/// no family read here. Company 0x0001 is Govee's only with a Govee name.
pub const SERVICES: [u16; 6] = [
    bthome::UUID_V2,
    bthome::UUID_V1,
    bthome::UUID_V1_ENCRYPTED,
    xiaomi::UUID,
    switchbot::UUID,
    switchbot::UUID_OLD,
];
pub const COMPANIES: [u16; 6] = [
    ibeacon::COMPANY,
    ruuvi::COMPANY,
    switchbot::COMPANY,
    0xEC88,
    0x8801,
    0x0001,
];

/// Whether an advertisement carries data of a family read here: the cheap
/// test a radio makes before it passes an advertisement on. Apple's data
/// counts only when it is an iBeacon's.
pub fn readable(adv: &Advert) -> bool {
    adv.service.iter().flatten().any(|(u, _)| SERVICES.contains(u))
        || adv.manufacturer.iter().flatten().any(|(c, d)| match *c {
            ibeacon::COMPANY => d.starts_with(&[0x02, 0x15]),
            c => COMPANIES.contains(&c),
        })
}

/// Reads an advertisement: None when it is of no family this module knows.
pub fn decode(adv: &Advert, hint: Hint<'_>) -> Option<Heard> {
    let wants = |f: Family| hint.family.is_none_or(|h| h == f);
    if wants(Family::Bthome) {
        for uuid in [bthome::UUID_V2, bthome::UUID_V1, bthome::UUID_V1_ENCRYPTED] {
            if let Some(d) = adv.service(uuid) {
                return Some(Heard {
                    family: Family::Bthome,
                    result: bthome::parse(&adv.address, uuid, d, hint.key),
                });
            }
        }
    }
    if wants(Family::Xiaomi)
        && let Some(d) = adv.service(xiaomi::UUID)
    {
        return Some(Heard {
            family: Family::Xiaomi,
            result: xiaomi::parse(&adv.address, d, hint.key),
        });
    }
    if wants(Family::Ruuvi)
        && let Some(d) = adv.manufacturer(ruuvi::COMPANY)
        && let Some(r) = ruuvi::parse(d)
    {
        return Some(Heard {
            family: Family::Ruuvi,
            result: r,
        });
    }
    if wants(Family::Ibeacon)
        && let Some(d) = adv.manufacturer(ibeacon::COMPANY)
        && let Some(b) = ibeacon::parse(d)
    {
        return Some(Heard {
            family: Family::Ibeacon,
            result: Ok(b),
        });
    }
    if wants(Family::Switchbot)
        && let Some((result, _)) = switchbot::parse(
            adv,
            hint.model
                .filter(|_| hint.family == Some(Family::Switchbot))
                .and_then(switchbot::Model::from_name),
        )
    {
        // The Bot, the Curtain and the Lock are moved over a connection,
        // which the Bluetooth module does not make: they are not offered
        // as sensors of their battery alone.
        let moved = result
            .as_ref()
            .ok()
            .and_then(|d| d.model.as_deref())
            .and_then(switchbot::sort_of)
            .is_some_and(|s| {
                matches!(
                    s,
                    switchbot::Sort::Bot | switchbot::Sort::Curtain | switchbot::Sort::Lock
                )
            });
        return Some(Heard {
            family: Family::Switchbot,
            result: if moved {
                Err(Problem::Unsupported(
                    "SwitchBot devices that are moved over a connection",
                ))
            } else {
                result
            },
        });
    }
    if wants(Family::Govee) {
        let model = hint
            .model
            .map(str::to_owned)
            .or_else(|| adv.name.as_deref().and_then(govee::model_from_name));
        for (company, data) in adv.manufacturer.iter().flatten() {
            if let Some(d) = govee::parse(model.as_deref(), *company, data) {
                return Some(Heard {
                    family: Family::Govee,
                    result: Ok(d),
                });
            }
        }
    }
    None
}

/// AES-CCM with a 4-byte tag, as BTHome and Xiaomi use it, for a nonce of
/// 12 or 13 bytes. Returns the plain text, or None when the tag does not
/// match.
pub fn decrypt(key: &[u8; 16], nonce: &[u8], aad: &[u8], ciphertext: &[u8], tag: &[u8]) -> Option<Vec<u8>> {
    use ccm::aead::array::Array;
    use ccm::aead::inout::InOutBuf;
    use ccm::consts::{U4, U12, U13};
    use ccm::{AeadInOut, Ccm, KeyInit};
    let mut buf = ciphertext.to_vec();
    let key = Array::from(*key);
    let tag: Array<u8, U4> = Array::try_from(tag).ok()?;
    let ok = match nonce.len() {
        12 => {
            let c = Ccm::<aes::Aes128, U4, U12>::new(&key);
            let n: Array<u8, U12> = Array::try_from(nonce).ok()?;
            c.decrypt_inout_detached(&n, aad, InOutBuf::from(buf.as_mut_slice()), &tag)
        }
        13 => {
            let c = Ccm::<aes::Aes128, U4, U13>::new(&key);
            let n: Array<u8, U13> = Array::try_from(nonce).ok()?;
            c.decrypt_inout_detached(&n, aad, InOutBuf::from(buf.as_mut_slice()), &tag)
        }
        _ => return None,
    };
    ok.ok().map(|()| buf)
}

/// The other way round, for tests and the simulated radio: the cipher text
/// followed by the 4-byte tag.
pub fn encrypt(key: &[u8; 16], nonce: &[u8], aad: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
    use ccm::aead::array::Array;
    use ccm::aead::inout::InOutBuf;
    use ccm::consts::{U4, U12, U13};
    use ccm::{AeadInOut, Ccm, KeyInit};
    let mut buf = plain.to_vec();
    let key = Array::from(*key);
    let tag = match nonce.len() {
        12 => {
            let c = Ccm::<aes::Aes128, U4, U12>::new(&key);
            let n: Array<u8, U12> = Array::try_from(nonce).ok()?;
            c.encrypt_inout_detached(&n, aad, InOutBuf::from(buf.as_mut_slice()))
                .ok()?
                .to_vec()
        }
        13 => {
            let c = Ccm::<aes::Aes128, U4, U13>::new(&key);
            let n: Array<u8, U13> = Array::try_from(nonce).ok()?;
            c.encrypt_inout_detached(&n, aad, InOutBuf::from(buf.as_mut_slice()))
                .ok()?
                .to_vec()
        }
        _ => return None,
    };
    buf.extend_from_slice(&tag);
    Some(buf)
}

/// A key written as 32 hexadecimal characters.
pub fn parse_key(s: &str) -> Option<[u8; 16]> {
    let b = crate::adv::unhex(s.trim())?;
    b.try_into().ok()
}

/// Little-endian unsigned integer of up to 4 bytes.
pub fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0u32, |acc, x| (acc << 8) | u32::from(*x))
}

/// Little-endian signed integer of 1 to 4 bytes.
pub fn le_signed(b: &[u8]) -> i32 {
    let bits = 8 * b.len().clamp(1, 4) as u32;
    let v = le(b);
    let shift = 32 - bits;
    ((v << shift) as i32) >> shift
}

/// The address the other way round, as Xiaomi writes it.
pub fn reversed(a: &Addr) -> [u8; 6] {
    let mut r = *a;
    r.reverse();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_readable() {
        let with = |m: Option<Vec<(u16, Vec<u8>)>>, s: Option<Vec<(u16, Vec<u8>)>>| Advert {
            manufacturer: m,
            service: s,
            ..Advert::default()
        };
        assert!(readable(&with(None, Some(vec![(0xFCD2, vec![0x40])]))));
        assert!(readable(&with(
            None,
            Some(vec![(0x180F, vec![]), (0xFE95, vec![])])
        )));
        assert!(readable(&with(Some(vec![(0x0499, vec![5])]), None)));
        assert!(readable(&with(Some(vec![(0x004C, vec![0x02, 0x15, 0])]), None)));
        // Apple's other data (a phone's), a heart-rate service, nothing.
        assert!(!readable(&with(Some(vec![(0x004C, vec![0x10, 0x05])]), None)));
        assert!(!readable(&with(None, Some(vec![(0x180D, vec![1])]))));
        assert!(!readable(&Advert::default()));
    }

    #[test]
    fn integers() {
        assert_eq!(le(&[0xc4, 0x09]), 2500);
        assert_eq!(le_signed(&[0xea]), -22);
        assert_eq!(le_signed(&[0xea, 0xea]), -5398);
        assert_eq!(le_signed(&[0x02, 0xfb, 0xff, 0xff]), -1278);
        assert_eq!(le(&[0x13, 0x8a, 0x14]), 1346067);
    }

    #[test]
    fn ccm_round_trip() {
        let key = parse_key("231d39c1d7cc1ab1aee224cd096db932").unwrap();
        let nonce = crate::adv::unhex("5448e68f80a5d2fc4133221100").unwrap();
        let sealed = encrypt(&key, &nonce, &[], &[0x02, 0xca, 0x09, 0x03, 0xbf, 0x13]).unwrap();
        // The example of BTHome's encryption page.
        assert_eq!(crate::adv::hex(&sealed), "e445f3c9962b6c7c4519");
        let (ct, tag) = sealed.split_at(sealed.len() - 4);
        assert_eq!(
            decrypt(&key, &nonce, &[], ct, tag),
            Some(vec![0x02, 0xca, 0x09, 0x03, 0xbf, 0x13])
        );
        let mut bad = key;
        bad[0] ^= 1;
        assert_eq!(decrypt(&bad, &nonce, &[], ct, tag), None);
        assert!(parse_key("231d39").is_none());
    }
}
