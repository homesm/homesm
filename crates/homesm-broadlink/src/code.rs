//! Broadlink's codes, and the hub module's form of a button.
//!
//! A Broadlink code is a type byte (0x26 for infrared; 0xb2 for 433 MHz
//! radio and 0xd7 for 315 MHz, and 0xb1 and 0xb4, which radio models also
//! give for learned codes), a repeat count (0: once, 1: twice …), the
//! length of what follows (16 bits, little-endian), and the durations of
//! the signal's on and off in turn, each in units of 2^-15 s (30.52 µs):
//! one byte, or 0 and then two bytes (big-endian) for a duration of 256
//! units or more. A learned infrared code ends with an off of 0x0d05 units
//! (about 102 ms).
//!
//! The hub module keeps a button as durations in microseconds (a pulse
//! first, ending with a pulse) with the common protocols decoded from them
//! (`codes.rs`). The two convert both ways: a learned Broadlink code becomes
//! the hub's form (its last silence dropped), and the hub's form a Broadlink
//! code (the silence after each frame added, the repeats in the count), so
//! that a button is kept the same whichever sends it. Microseconds are finer
//! than Broadlink's units, so a code converted and converted back is the
//! same code.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

pub const INFRARED: u8 = 0x26;

/// What a code is sent by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    Infrared,
    Radio433,
    Radio315,
}

impl Band {
    pub fn of(kind: u8) -> Option<Band> {
        match kind {
            INFRARED => Some(Band::Infrared),
            0xb1 | 0xb2 => Some(Band::Radio433),
            0xb4 | 0xd7 => Some(Band::Radio315),
            _ => None,
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            Band::Infrared => "infrared",
            Band::Radio433 => "433 MHz radio",
            Band::Radio315 => "315 MHz radio",
        }
    }
}

/// Microseconds in Broadlink's units (2^-15 s), at least 1 and at most
/// 65,535 (2 s).
pub fn to_units(us: u32) -> u16 {
    (f64::from(us) * 32_768.0 / 1_000_000.0)
        .round()
        .clamp(1.0, 65_535.0) as u16
}

/// Broadlink's units in microseconds.
pub fn to_us(units: u16) -> u32 {
    (f64::from(units) * 1_000_000.0 / 32_768.0).round() as u32
}

/// A code taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub kind: u8,
    pub repeat: u8,
    /// On and off in turn, in microseconds.
    pub timings: Vec<u32>,
}

/// Takes a code apart: at most `max` durations. Bytes after its length (a
/// learned code's padding) are not read.
pub fn parse(data: &[u8], max: usize) -> Result<Packet, String> {
    let (Some(&kind), Some(&repeat), Some(&lo), Some(&hi)) =
        (data.first(), data.get(1), data.get(2), data.get(3))
    else {
        return Err("it is too short to be a Broadlink code".into());
    };
    if Band::of(kind).is_none() {
        return Err(format!("its type 0x{kind:02x} is neither infrared nor radio"));
    }
    let n = usize::from(u16::from_le_bytes([lo, hi]));
    let body = &data[4..(4 + n).min(data.len())];
    let mut timings = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let units = match body[i] {
            0 => {
                let (Some(&a), Some(&b)) = (body.get(i + 1), body.get(i + 2)) else {
                    return Err("it ends inside a long duration".into());
                };
                i += 3;
                u16::from_be_bytes([a, b])
            }
            u => {
                i += 1;
                u16::from(u)
            }
        };
        if timings.len() >= max {
            return Err(format!("it has more than {max} durations"));
        }
        timings.push(to_us(units));
    }
    if timings.is_empty() {
        return Err("it holds no signal".into());
    }
    Ok(Packet {
        kind,
        repeat,
        timings,
    })
}

/// Builds a code.
pub fn build(kind: u8, repeat: u8, timings: &[u32]) -> Vec<u8> {
    let mut out = vec![kind, repeat, 0, 0];
    for t in timings {
        let u = to_units(*t);
        if u > 255 {
            out.push(0);
            out.extend(u.to_be_bytes());
        } else {
            out.push(u as u8);
        }
    }
    let n = (out.len() - 4).min(usize::from(u16::MAX)) as u16;
    out[2..4].copy_from_slice(&n.to_le_bytes());
    out
}

/// A code given as text: base64, as other programs keep Broadlink's codes.
pub fn from_text(text: &str, max: usize) -> Result<Packet, String> {
    let t: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = STANDARD
        .decode(&t)
        .or_else(|_| STANDARD_NO_PAD.decode(t.trim_end_matches('=')))
        .map_err(|_| "it is neither a Pronto code nor a Broadlink code in base64".to_owned())?;
    parse(&bytes, max)
}

/// An infrared code as the hub keeps a press: without its last silence, so
/// that it ends with a pulse.
pub fn press(p: &Packet) -> Vec<u32> {
    let mut t = p.timings.clone();
    if t.len().is_multiple_of(2) {
        t.pop();
    }
    t
}

/// The silence after a frame, as the hub's transmitter keeps it: the frame
/// starts again `period_us` after it started, and at least 20 ms after it
/// ended.
fn gap(frame: &[u32], period_us: u32) -> u32 {
    let length: u64 = frame.iter().map(|d| u64::from(*d)).sum();
    let period = u64::from(period_us).max(length + 20_000);
    (period - length).min(u64::from(u32::MAX)) as u32
}

/// The infrared code for a frame (the hub's form) sent `times` times, one
/// every `period_us`: the frame, its silence, and the repeats in the count
/// (at most 256 frames).
pub fn infrared(frame: &[u32], times: u32, period_us: u32) -> Vec<u8> {
    let mut t = frame.to_vec();
    let g = gap(frame, period_us);
    if t.len() % 2 == 1 {
        t.push(g);
    } else if let Some(last) = t.last_mut() {
        *last = (*last).max(g);
    }
    build(INFRARED, times.clamp(1, 256).saturating_sub(1) as u8, &t)
}

/// How long a code takes to send, all its repeats included.
pub fn duration_us(code: &[u8]) -> u64 {
    match parse(code, usize::MAX) {
        Ok(p) => p.timings.iter().map(|d| u64::from(*d)).sum::<u64>() * (u64::from(p.repeat) + 1),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::{self, Code, Protocol};

    /// A Samsung TV's button as an RM learned it, recorded in Home
    /// Assistant's tests of its Broadlink integration (`IR_PACKET`).
    const LEARNED: &str = "JgBGAJKVETkRORA6ERQRFBEUERQRFBE5ETkQOhAVEBUQFREUEBUQOhEUERQRORE5EBURFBA6EBUQOhE5EBUQFRA6EDoRFBEADQUAAA==";

    #[test]
    fn units_are_two_to_the_minus_fifteen_seconds() {
        assert_eq!(to_units(9000), 295);
        assert_eq!(to_us(295), 9003);
        assert_eq!(to_units(0), 1, "never 0: a 0 byte starts a long duration");
        assert_eq!(to_units(5_000_000), 65_535);
        assert_eq!(to_us(0x0d05), 101_715);
        // Every unit survives the trip through microseconds.
        for u in 1..=u16::MAX {
            assert_eq!(to_units(to_us(u)), u);
        }
    }

    #[test]
    fn long_durations_take_three_bytes() {
        let c = build(INFRARED, 0, &[9000, 4500, 560, 101_715]);
        assert_eq!(c, [0x26, 0, 8, 0, 0, 0x01, 0x27, 0x93, 0x12, 0, 0x0d, 0x05]);
        let p = parse(&c, 100).unwrap();
        assert_eq!(p.kind, 0x26);
        assert_eq!(p.timings.len(), 4);
        assert_eq!(build(p.kind, p.repeat, &p.timings), c);
        assert!(parse(&[0x26, 0, 2, 0, 0, 1], 100).is_err());
        assert!(parse(&[0x26, 0], 100).is_err());
        assert!(parse(&[0x99, 0, 1, 0, 5], 100).is_err());
        assert!(parse(&[0x26, 0, 0, 0], 100).is_err());
        assert!(parse(&c, 3).is_err());
    }

    #[test]
    fn a_learned_code_is_a_hub_button() {
        let p = from_text(LEARNED, 1024).unwrap();
        assert_eq!((p.kind, p.repeat, p.timings.len()), (0x26, 0, 68));
        assert_eq!(*p.timings.last().unwrap(), 101_715);
        let frame = press(&p);
        assert_eq!(frame.len(), 67);
        let c = codes::decode_press(&frame).unwrap();
        assert_eq!(
            c,
            Code {
                protocol: Protocol::Samsung,
                address: 0x0707,
                command: 0x6699,
                bits: 0,
                mode: 0
            }
        );
        assert_eq!(codes::describe(&c), "Samsung code (address 7, command 153)");
        // Without padding, and with spaces, as people paste them.
        let t = LEARNED.trim_end_matches('=');
        let spaced = format!("{} {}", &t[..20], &t[20..]);
        assert_eq!(from_text(&spaced, 1024).unwrap(), p);
        assert!(from_text("not a code!", 1024).is_err());
    }

    #[test]
    fn a_hub_button_is_a_broadlink_code() {
        let c = Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        };
        let frame = codes::encode(&c);
        let (times, period) = codes::frames_per_press(Some(&c));
        let packet = infrared(&frame, times * 2, period);
        assert_eq!(packet[0], 0x26);
        assert_eq!(packet[1], 1, "sent twice");
        let back = parse(&packet, 1024).unwrap();
        assert_eq!(back.timings.len(), frame.len() + 1);
        // The silence makes one frame start 110 ms after the last.
        let total: u32 = back.timings.iter().sum();
        assert!((108_500..=110_500).contains(&total), "{total}");
        assert_eq!(codes::decode_press(&press(&back)), Some(c));
        assert_eq!(duration_us(&packet), u64::from(total) * 2);
        // Sony goes three times a press, 45 ms apart.
        let s = Code {
            protocol: Protocol::Sony,
            address: 1,
            command: 21,
            bits: 12,
            mode: 0,
        };
        let (times, period) = codes::frames_per_press(Some(&s));
        let packet = infrared(&codes::encode(&s), times, period);
        assert_eq!(packet[1], 2);
        let back = parse(&packet, 1024).unwrap();
        let total: u32 = back.timings.iter().sum();
        assert!((44_000..=45_500).contains(&total), "{total}");
        assert_eq!(codes::decode_press(&press(&back)), Some(s));
    }

    #[test]
    fn a_pronto_code_goes_out_as_a_broadlink_code() {
        let c = Code {
            protocol: Protocol::Rc5,
            address: 5,
            command: 70,
            bits: 0,
            mode: 0,
        };
        let (frame, carrier) = codes::pronto(&codes::to_pronto(&codes::encode(&c))).unwrap();
        assert!((37_000..39_000).contains(&carrier));
        let back = parse(&infrared(&frame, 1, 114_000), 1024).unwrap();
        assert_eq!(codes::decode_press(&press(&back)), Some(c));
    }

    #[test]
    fn radio_codes_are_told_by_their_type() {
        assert_eq!(Band::of(0x26), Some(Band::Infrared));
        assert_eq!(Band::of(0xb2), Some(Band::Radio433));
        assert_eq!(Band::of(0xb1), Some(Band::Radio433));
        assert_eq!(Band::of(0xd7), Some(Band::Radio315));
        assert_eq!(Band::of(0xb4), Some(Band::Radio315));
        assert_eq!(Band::of(0x00), None);
        let r = build(0xb2, 3, &[366, 1129, 366, 1129, 10_000]);
        let p = parse(&r, 2048).unwrap();
        assert_eq!((p.kind, p.repeat), (0xb2, 3));
        assert_eq!(build(p.kind, p.repeat, &p.timings), r);
        assert_eq!(Band::of(p.kind).unwrap().words(), "433 MHz radio");
    }
}
