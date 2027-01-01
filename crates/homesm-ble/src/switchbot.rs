//! SwitchBot devices, as SwitchBot's own BLE document describes their
//! advertisements (OpenWonderLabs, "SwitchBotAPI-BLE"): service data with
//! the UUID 0xFD3D (0x0D00 on older firmware) whose first byte is the
//! device type, and manufacturer data of SwitchBot's company id 0x0969
//! that begins with the device's address.
//!
//! The service data comes in a scan response, so it is heard only while
//! some radio scans actively; the thermometers also put their readings in
//! the manufacturer data of every advertisement, which is read when the
//! service data is missing. The Bot, the Curtain and the Lock are read for
//! what they broadcast (battery, state, position); moving them needs a
//! connection ([`crate::switchbot::gatt`]).

use crate::adv::Advert;
use crate::decode::{Decoded, Measure, Problem};

/// SwitchBot's company id (Bluetooth SIG), and the service data UUIDs.
pub const COMPANY: u16 = 0x0969;
pub const UUID: u16 = 0xFD3D;
pub const UUID_OLD: u16 = 0x0D00;

/// What a SwitchBot device is, by the type byte of its service data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Meter,
    MeterPlus,
    OutdoorMeter,
    MeterPro,
    MeterProCo2,
    Contact,
    Motion,
    Bot,
    Curtain,
    Curtain3,
    Lock,
    LockPro,
    LockLite,
}

/// The sort of device a model is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Climate,
    Contact,
    Motion,
    Bot,
    Curtain,
    Lock,
}

impl Model {
    /// From the type byte (bit 7 is the encryption flag on some devices).
    pub fn from_type(b: u8) -> Option<Model> {
        Some(match b & 0x7F {
            b'T' | b't' => Model::Meter,
            b'i' | b'I' => Model::MeterPlus,
            b'w' | b'W' => Model::OutdoorMeter,
            b'4' => Model::MeterPro,
            b'5' => Model::MeterProCo2,
            b'd' | b'D' => Model::Contact,
            b's' | b'S' => Model::Motion,
            b'H' => Model::Bot,
            b'c' | b'C' => Model::Curtain,
            b'{' | b'[' => Model::Curtain3,
            b'o' | b'O' => Model::Lock,
            b'$' => Model::LockPro,
            b'-' => Model::LockLite,
            _ => return None,
        })
    }

    /// The model as SwitchBot names it.
    pub fn name(self) -> &'static str {
        match self {
            Model::Meter => "Meter",
            Model::MeterPlus => "Meter Plus",
            Model::OutdoorMeter => "Indoor/Outdoor Thermo-Hygrometer",
            Model::MeterPro => "Meter Pro",
            Model::MeterProCo2 => "Meter Pro CO2",
            Model::Contact => "Contact Sensor",
            Model::Motion => "Motion Sensor",
            Model::Bot => "Bot",
            Model::Curtain => "Curtain",
            Model::Curtain3 => "Curtain 3",
            Model::Lock => "Lock",
            Model::LockPro => "Lock Pro",
            Model::LockLite => "Lock Lite",
        }
    }

    /// The model from its name, as it is kept.
    pub fn from_name(name: &str) -> Option<Model> {
        ALL.iter().copied().find(|m| m.name() == name)
    }

    pub fn sort(self) -> Sort {
        match self {
            Model::Meter | Model::MeterPlus | Model::OutdoorMeter | Model::MeterPro | Model::MeterProCo2 => {
                Sort::Climate
            }
            Model::Contact => Sort::Contact,
            Model::Motion => Sort::Motion,
            Model::Bot => Sort::Bot,
            Model::Curtain | Model::Curtain3 => Sort::Curtain,
            Model::Lock | Model::LockPro | Model::LockLite => Sort::Lock,
        }
    }
}

const ALL: [Model; 13] = [
    Model::Meter,
    Model::MeterPlus,
    Model::OutdoorMeter,
    Model::MeterPro,
    Model::MeterProCo2,
    Model::Contact,
    Model::Motion,
    Model::Bot,
    Model::Curtain,
    Model::Curtain3,
    Model::Lock,
    Model::LockPro,
    Model::LockLite,
];

/// The sort of a model kept by its name.
pub fn sort_of(name: &str) -> Option<Sort> {
    Model::from_name(name).map(Model::sort)
}

/// What a Bot, a Curtain or a Lock broadcasts of its state, beside its
/// battery: for the module to show while it cannot move them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    /// A Bot in switch mode: on.
    pub on: Option<bool>,
    /// A Curtain's position as SwitchBot counts it, 0 to 100 % from open.
    pub position: Option<u8>,
    pub moving: Option<bool>,
    pub calibrated: Option<bool>,
    /// A Lock: locked (true), unlocked (false); None while it moves or is
    /// stuck.
    pub locked: Option<bool>,
    pub jammed: Option<bool>,
}

/// The device's address in its manufacturer data, when it carries one.
pub fn address(adv: &Advert) -> Option<[u8; 6]> {
    adv.manufacturer(COMPANY)?.get(..6)?.try_into().ok()
}

/// A thermometer's three bytes: tenths in bits 3:0, the sign (1 above zero)
/// and whole degrees, then humidity in bits 6:0.
fn climate(b: &[u8]) -> Option<(f64, f64)> {
    let [frac, whole, hum] = *b else { return None };
    let t = f64::from(whole & 0x7F) + f64::from(frac & 0x0F) / 10.0;
    let t = if whole & 0x80 != 0 { t } else { -t };
    let h = f64::from(hum & 0x7F);
    ((-40.0..=85.0).contains(&t) && h <= 100.0).then_some((t, h))
}

fn battery(b: Option<&u8>) -> Option<(u8, Measure)> {
    b.map(|b| b & 0x7F)
        .filter(|b| *b <= 100)
        .map(|b| (1, Measure::Battery(f64::from(b))))
}

/// The model of an advertisement: its service data's type byte.
pub fn model(adv: &Advert) -> Option<Model> {
    let d = adv.service(UUID).or_else(|| adv.service(UUID_OLD))?;
    Model::from_type(*d.first()?)
}

/// Reads an advertisement. `kept` is the model of an added device, for an
/// advertisement that carries only manufacturer data (a passive scan).
/// None when it is no SwitchBot device read here.
pub fn parse(adv: &Advert, kept: Option<Model>) -> Option<(Result<Decoded, Problem>, State)> {
    let service = adv.service(UUID).or_else(|| adv.service(UUID_OLD));
    let mfr = adv.manufacturer(COMPANY);
    let model = match service.and_then(|d| d.first()) {
        Some(t) => Model::from_type(*t)?,
        None => {
            mfr?;
            kept?
        }
    };
    let mut out = Decoded {
        model: Some(model.name().to_owned()),
        ..Decoded::default()
    };
    let mut state = State::default();
    let svc = service.unwrap_or(&[]);
    if svc.len() >= 3 {
        out.measures.extend(battery(svc.get(2)));
    }
    match model.sort() {
        Sort::Climate => {
            // The service data's bytes 3 to 5, else the manufacturer data's
            // 8 to 10 (counted after the company id).
            let reading = svc
                .get(3..6)
                .and_then(climate)
                .or_else(|| mfr.and_then(|m| m.get(8..11)).and_then(climate));
            if let Some((t, h)) = reading {
                out.measures.push((1, Measure::Temperature(t)));
                out.measures.push((1, Measure::Humidity(h)));
            }
            if model == Model::MeterProCo2
                && let Some(c) = mfr.and_then(|m| m.get(13..15))
            {
                let ppm = u16::from_be_bytes([c[0], c[1]]);
                if (400..=9999).contains(&ppm) {
                    out.measures.push((1, Measure::Co2(f64::from(ppm))));
                }
            }
        }
        Sort::Contact => {
            if svc.first().is_some_and(|t| t & 0x80 != 0) {
                return Some((
                    Err(Problem::Unsupported("encrypted SwitchBot advertisements")),
                    state,
                ));
            }
            if let (Some(status), Some(sensor)) = (svc.get(1), svc.get(3)) {
                out.measures.push((1, Measure::Occupied(status & 0x40 != 0)));
                // 0 closed, 1 open, 2 left open too long.
                out.measures.push((1, Measure::Open((sensor >> 1) & 0x03 != 0)));
            }
        }
        Sort::Motion => {
            if let Some(status) = svc.get(1) {
                out.measures.push((1, Measure::Occupied(status & 0x40 != 0)));
            }
        }
        Sort::Bot => {
            if svc.first().is_some_and(|t| t & 0x80 != 0) {
                return Some((
                    Err(Problem::Unsupported("encrypted SwitchBot advertisements")),
                    state,
                ));
            }
            if let Some(s) = svc.get(1) {
                // Bit 7: switch mode; bit 6: 0 on, 1 off.
                state.on = (s & 0x80 != 0).then_some(s & 0x40 == 0);
            }
        }
        Sort::Curtain => {
            if let Some(s) = svc.get(1) {
                state.calibrated = Some(s & 0x40 != 0);
            }
            if let Some(p) = svc.get(3) {
                state.moving = Some(p & 0x80 != 0);
                state.position = Some((p & 0x7F).min(100));
            }
        }
        Sort::Lock => {
            if model == Model::Lock {
                // The lock's manufacturer data: address, sequence, lock info.
                if let Some(info) = mfr.and_then(|m| m.get(7)) {
                    let calibrated = info & 0x80 != 0;
                    state.calibrated = Some(calibrated);
                    let status = (info >> 4) & 0x07;
                    state.locked = calibrated.then_some(()).and(match status {
                        0 => Some(true),
                        1 => Some(false),
                        _ => None,
                    });
                    state.jammed = calibrated.then_some(matches!(status, 4 | 5));
                }
            } else if let Some(m) = mfr {
                if let Some(b) = m.get(9) {
                    out.measures.extend(battery(Some(b)));
                }
                if let Some(info) = m.get(7) {
                    let calibrated = info & 0x80 != 0;
                    state.calibrated = Some(calibrated);
                    let status = (info >> 3) & 0x0F;
                    state.locked = calibrated.then_some(()).and(match status {
                        0 => Some(true),
                        1 => Some(false),
                        _ => None,
                    });
                    state.jammed = calibrated.then_some(matches!(status, 4 | 5));
                }
            }
        }
    }
    Some((Ok(out), state))
}

/// The connection SwitchBot's document gives its devices: one GATT service
/// with a characteristic that takes commands and one that answers them.
/// Commands are at most 20 bytes, a magic 0x57 and a header byte.
pub mod gatt {
    pub const SERVICE: &str = "cba20d00-224d-11e6-9fb8-0002a5d5c51b";
    /// Where commands are written, and where answers come as notifications.
    pub const WRITE: &str = "cba20002-224d-11e6-9fb8-0002a5d5c51b";
    pub const NOTIFY: &str = "cba20003-224d-11e6-9fb8-0002a5d5c51b";

    /// A Bot's action: press (push and pull back), switch on, switch off.
    pub fn bot(action: Bot) -> [u8; 3] {
        [0x57, 0x01, action as u8]
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum Bot {
        Press = 0x00,
        On = 0x01,
        Off = 0x02,
    }

    /// A Curtain to a position, in SwitchBot's count (0 open, 100 closed).
    pub fn curtain_to(position: u8) -> [u8; 7] {
        [0x57, 0x0F, 0x45, 0x01, 0x05, 0xFF, position.min(100)]
    }

    /// The answer's first byte.
    pub fn answer_words(status: u8) -> Result<(), &'static str> {
        match status {
            0x01 | 0x06 => Ok(()),
            0x02 => Err("the device could not do it"),
            0x03 => Err("the device is busy"),
            0x05 | 0x0D => Err("the device does not take this command"),
            0x07 | 0x09 | 0x0A => Err("the device is protected by a password"),
            _ => Err("the device refused it"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adv(mfr: Option<&[u8]>, svc: Option<(u16, &[u8])>) -> Advert {
        Advert {
            manufacturer: mfr.map(|m| vec![(COMPANY, m.to_vec())]),
            service: svc.map(|(u, d)| vec![(u, d.to_vec())]),
            ..Advert::default()
        }
    }

    fn measures(r: &(Result<Decoded, Problem>, State)) -> Vec<Measure> {
        r.0.as_ref().unwrap().measures.iter().map(|(_, m)| *m).collect()
    }

    // Recorded advertisements from Home Assistant Core's tests of its
    // SwitchBot integration (Apache-2.0).
    #[test]
    fn a_meter_in_both_halves() {
        let mfr = [0xda, 0x2c, 0x1e, 0xb1, 0x86, 0x41, 0x75, 0x03, 0x00, 0x96, 0xac];
        let a = adv(Some(&mfr), Some((UUID, &[0x54, 0x00, 0x64, 0x00, 0x96, 0xac])));
        assert_eq!(model(&a), Some(Model::Meter));
        assert_eq!(address(&a), Some([0xda, 0x2c, 0x1e, 0xb1, 0x86, 0x41]));
        let r = parse(&a, None).unwrap();
        assert_eq!(
            measures(&r),
            vec![
                Measure::Battery(100.0),
                Measure::Temperature(22.0),
                Measure::Humidity(44.0)
            ]
        );
        // A passive scan hears only the manufacturer data: the kept model
        // reads it.
        let a = adv(Some(&mfr), None);
        assert!(parse(&a, None).is_none());
        let r = parse(&a, Some(Model::Meter)).unwrap();
        assert_eq!(
            measures(&r),
            vec![Measure::Temperature(22.0), Measure::Humidity(44.0)]
        );
    }

    #[test]
    fn a_meter_pro_with_co2() {
        let mfr = [
            0xb0, 0xe9, 0xfe, 0x54, 0x32, 0x15, 0xb7, 0xe4, 0x07, 0x9b, 0xa4, 0x00, 0x37, 0x02, 0xd5, 0x00,
        ];
        let a = adv(Some(&mfr), Some((UUID, b"5\x00d")));
        let r = parse(&a, None).unwrap();
        assert_eq!(r.0.as_ref().unwrap().model.as_deref(), Some("Meter Pro CO2"));
        assert_eq!(
            measures(&r),
            vec![
                Measure::Battery(100.0),
                Measure::Temperature(27.7),
                Measure::Humidity(36.0),
                Measure::Co2(725.0)
            ]
        );
        // The Meter Pro without CO₂ leaves it out.
        let a = adv(Some(&mfr), Some((UUID, b"4\x00d")));
        assert!(!measures(&parse(&a, None).unwrap()).contains(&Measure::Co2(725.0)));
    }

    #[test]
    fn below_zero() {
        // 0x05 tenths, sign bit clear, 3 degrees: −3.5 °C.
        assert_eq!(climate(&[0x05, 0x03, 0x50]), Some((-3.5, 80.0)));
        assert_eq!(climate(&[0x00, 0xff, 0x50]), None);
    }

    #[test]
    fn contact_and_motion() {
        // Contact sensor: someone moving, door open (HAL state 1), battery 90.
        let svc = [b'd', 0x40, 90, 0x02, 0x00, 0x10, 0x00, 0x05, 0x41];
        let r = parse(&adv(None, Some((UUID, &svc))), None).unwrap();
        assert_eq!(
            measures(&r),
            vec![
                Measure::Battery(90.0),
                Measure::Occupied(true),
                Measure::Open(true)
            ]
        );
        // Closed (0), nobody.
        let svc = [b'd', 0x00, 90, 0x01, 0x00, 0x12, 0x00, 0x07, 0x42];
        let r = parse(&adv(None, Some((UUID, &svc))), None).unwrap();
        assert_eq!(
            measures(&r),
            vec![
                Measure::Battery(90.0),
                Measure::Occupied(false),
                Measure::Open(false)
            ]
        );
        // Left open too long (2) is open.
        let svc = [b'd', 0x00, 90, 0x04, 0, 0, 0, 0, 0];
        assert!(
            measures(&parse(&adv(None, Some((UUID, &svc))), None).unwrap()).contains(&Measure::Open(true))
        );
        // Encrypted.
        let svc = [b'd' | 0x80, 0x00, 90, 0x04];
        assert!(parse(&adv(None, Some((UUID, &svc))), None).unwrap().0.is_err());
        // Motion sensor on the old UUID.
        let svc = [b's', 0x40, 77, 0x00, 0x05, 0x26];
        let r = parse(&adv(None, Some((UUID_OLD, &svc))), None).unwrap();
        assert_eq!(
            measures(&r),
            vec![Measure::Battery(77.0), Measure::Occupied(true)]
        );
    }

    #[test]
    fn bot_curtain_and_lock_states() {
        // A Bot in switch mode and on (Home Assistant's recording).
        let r = parse(&adv(None, Some((UUID_OLD, b"H\x90\xd9"))), None).unwrap();
        assert_eq!(r.1.on, Some(true));
        assert_eq!(measures(&r), vec![Measure::Battery(89.0)]);
        // In press mode: no on state.
        let r = parse(&adv(None, Some((UUID_OLD, &[b'H', 0x00, 0x50]))), None).unwrap();
        assert_eq!(r.1.on, None);
        // In switch mode and off.
        let r = parse(&adv(None, Some((UUID_OLD, &[b'H', 0xC0, 0x50]))), None).unwrap();
        assert_eq!(r.1.on, Some(false));
        // A Curtain (Home Assistant's recording): calibrated, at 0 %.
        let r = parse(&adv(None, Some((UUID_OLD, b"c\xd0Y\x00\x11\x04"))), None).unwrap();
        assert_eq!(r.1.calibrated, Some(true));
        assert_eq!(r.1.position, Some(0));
        assert_eq!(r.1.moving, Some(false));
        assert_eq!(measures(&r), vec![Measure::Battery(89.0)]);
        // A Lock: locked, calibrated.
        let mfr = [0xf1, 0x09, 0x9f, 0x45, 0x1a, 0x5d, 0xda, 0x80, 0x00, 0x20];
        let r = parse(&adv(Some(&mfr), Some((UUID, b"o\x80d"))), None).unwrap();
        assert_eq!(r.1.locked, Some(true));
        assert_eq!(r.1.jammed, Some(false));
        // Unlocked.
        let mfr = [0xf1, 0x09, 0x9f, 0x45, 0x1a, 0x5d, 0xda, 0x90, 0x00, 0x20];
        assert_eq!(
            parse(&adv(Some(&mfr), Some((UUID, b"o\x80d"))), None)
                .unwrap()
                .1
                .locked,
            Some(false)
        );
    }

    #[test]
    fn others_are_not_read() {
        // A SwitchBot hub, a plug: types not read here.
        assert!(parse(&adv(None, Some((UUID, b"v\x00"))), None).is_none());
        assert!(parse(&Advert::default(), None).is_none());
        assert_eq!(Model::from_name("Meter Plus"), Some(Model::MeterPlus));
        assert_eq!(sort_of("Contact Sensor"), Some(Sort::Contact));
    }

    #[test]
    fn commands() {
        assert_eq!(gatt::bot(gatt::Bot::Press), [0x57, 0x01, 0x00]);
        assert_eq!(gatt::bot(gatt::Bot::Off), [0x57, 0x01, 0x02]);
        assert_eq!(gatt::curtain_to(50), [0x57, 0x0f, 0x45, 0x01, 0x05, 0xff, 0x32]);
        assert!(gatt::answer_words(0x01).is_ok());
        assert!(gatt::answer_words(0x03).is_err());
    }
}
