//! Infrared codes: the timings a remote sends, the common protocols decoded
//! from them and built again, matching what the receiver saw against what was
//! learned, and Pronto hex.
//!
//! A frame is a list of durations in microseconds, a pulse first and then
//! spaces and pulses in turn, ending with a pulse (odd length): what the
//! kernel's LIRC devices read and send.

use serde::{Deserialize, Serialize};

/// A space at least this long ends one frame of a press (a remote's repeats
/// come after a longer pause).
pub const FRAME_GAP_US: u32 = 20_000;

/// The carrier the transmitter sends at.
pub const CARRIER: u32 = 38_000;

/// The protocols decoded. Their codes are compared by meaning, so a toggle
/// bit that changes with each press does not matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Nec,
    Samsung,
    Sony,
    Rc5,
    Rc6,
}

/// A decoded code. `address` and `command` keep every bit sent (NEC's
/// inverted bytes included), so that the frame can be built again exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Code {
    pub protocol: Protocol,
    pub address: u32,
    pub command: u32,
    /// Sony: 12, 15 or 20; RC6: its information bits (16 or 32).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bits: u8,
    /// RC6: its mode.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub mode: u8,
}

fn is_zero(x: &u8) -> bool {
    *x == 0
}

/// Whether `d` is within reach of `nominal`: receivers stretch pulses and
/// shorten spaces by up to a few hundred microseconds.
fn near(d: u32, nominal: u32) -> bool {
    let (d, n) = (f64::from(d), f64::from(nominal));
    d >= n * 0.65 - 100.0 && d <= n * 1.35 + 100.0
}

/// Splits a press into its frames at long spaces. Each frame ends with a
/// pulse.
pub fn frames(durations: &[u32]) -> Vec<&[u32]> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, d) in durations.iter().enumerate() {
        if i % 2 == 1 && *d >= FRAME_GAP_US {
            if i > start {
                out.push(&durations[start..i]);
            }
            start = i + 1;
        }
    }
    if start < durations.len() {
        out.push(&durations[start..]);
    }
    out
}

/// NEC's repeat frame: sent while a button is held.
pub fn is_repeat(frame: &[u32]) -> bool {
    frame.len() == 3 && near(frame[0], 9000) && near(frame[1], 2250) && near(frame[2], 560)
}

/// Decodes one frame of a known protocol.
pub fn decode(frame: &[u32]) -> Option<Code> {
    decode_nec(frame)
        .or_else(|| decode_sony(frame))
        .or_else(|| decode_rc6(frame))
        .or_else(|| decode_rc5(frame))
}

/// The first frame of a press that decodes, NEC repeats skipped.
pub fn decode_press(durations: &[u32]) -> Option<Code> {
    frames(durations)
        .into_iter()
        .filter(|f| !is_repeat(f))
        .find_map(decode)
}

fn decode_nec(f: &[u32]) -> Option<Code> {
    if f.len() < 67 {
        return None;
    }
    let protocol = if near(f[0], 9000) && near(f[1], 4500) {
        Protocol::Nec
    } else if near(f[0], 4500) && near(f[1], 4500) {
        Protocol::Samsung
    } else {
        return None;
    };
    let mut v: u32 = 0;
    for i in 0..32 {
        let (p, s) = (f[2 + 2 * i], f[3 + 2 * i]);
        if !near(p, 560) {
            return None;
        }
        let one = if near(s, 1690) && s > 1125 {
            true
        } else if near(s, 560) {
            false
        } else {
            return None;
        };
        if one {
            v |= 1 << i;
        }
    }
    if !near(f[66], 560) {
        return None;
    }
    Some(Code {
        protocol,
        address: v & 0xFFFF,
        command: v >> 16,
        bits: 0,
        mode: 0,
    })
}

fn decode_sony(f: &[u32]) -> Option<Code> {
    // Sony's header and RC-6's leader are close; the space after tells them
    // apart (600 against 889 µs).
    if f.len() < 25 || f.len().is_multiple_of(2) || !near(f[0], 2400) || !near(f[1], 600) || f[1] >= 745 {
        return None;
    }
    let n = (f.len() - 1) / 2;
    if ![12, 15, 20].contains(&n) {
        return None;
    }
    let mut v: u32 = 0;
    for i in 0..n {
        let p = f[2 + 2 * i];
        if i + 1 < n && !near(f[3 + 2 * i], 600) {
            return None;
        }
        if near(p, 1200) && p > 900 {
            v |= 1 << i;
        } else if !near(p, 600) {
            return None;
        }
    }
    Some(Code {
        protocol: Protocol::Sony,
        address: v >> 7,
        command: v & 0x7F,
        bits: n as u8,
        mode: 0,
    })
}

/// Turns durations into units of `unit` (1 to `max` each), as levels: true
/// for a pulse.
fn levels(f: &[u32], unit: u32, max: u32, first_pulse: bool) -> Option<Vec<bool>> {
    let mut out = Vec::new();
    for (i, d) in f.iter().enumerate() {
        let n = (f64::from(*d) / f64::from(unit)).round() as u32;
        if n == 0 || n > max {
            return None;
        }
        let pulse = (i % 2 == 0) == first_pulse;
        for _ in 0..n {
            out.push(pulse);
        }
    }
    Some(out)
}

fn decode_rc5(f: &[u32]) -> Option<Code> {
    if f.len() < 9 || f.len() > 27 {
        return None;
    }
    // The first half of the start bit is a space the receiver cannot see.
    let mut half = vec![false];
    half.extend(levels(f, 889, 2, true)?);
    if half.len() % 2 == 1 {
        half.push(false);
    }
    if half.len() != 28 {
        return None;
    }
    let mut bits = Vec::with_capacity(14);
    for pair in half.chunks(2) {
        match (pair[0], pair[1]) {
            (false, true) => bits.push(1u32),
            (true, false) => bits.push(0),
            _ => return None,
        }
    }
    if bits[0] != 1 {
        return None;
    }
    let field = bits[1];
    let mut address = 0;
    for b in &bits[3..8] {
        address = address << 1 | b;
    }
    let mut command = 0;
    for b in &bits[8..14] {
        command = command << 1 | b;
    }
    if field == 0 {
        command |= 64;
    }
    Some(Code {
        protocol: Protocol::Rc5,
        address,
        command,
        bits: 0,
        mode: 0,
    })
}

fn decode_rc6(f: &[u32]) -> Option<Code> {
    if f.len() < 9 || !near(f[0], 2666) || !near(f[1], 889) || f[1] < 745 {
        return None;
    }
    let mut u = levels(&f[2..], 444, 4, true)?;
    if u.len() % 2 == 1 {
        u.push(false);
    }
    // Start bit (1 is a pulse, then a space), three mode bits, the trailer
    // bit at twice the width, then the information bits.
    let bit = |u: &[bool], at: usize| -> Option<u32> {
        match (u.get(at)?, u.get(at + 1)?) {
            (true, false) => Some(1),
            (false, true) => Some(0),
            _ => None,
        }
    };
    if bit(&u, 0)? != 1 {
        return None;
    }
    let mut mode = 0u32;
    for i in 0..3 {
        mode = mode << 1 | bit(&u, 2 + 2 * i)?;
    }
    if !matches!(
        u.get(8..12)?,
        [true, true, false, false] | [false, false, true, true]
    ) {
        return None;
    }
    let rest = u.get(12..)?;
    if rest.len() % 2 == 1 {
        return None;
    }
    let n = rest.len() / 2;
    if n != 16 && n != 20 && n != 24 && n != 32 {
        return None;
    }
    let mut info: u32 = 0;
    for i in 0..n {
        info = info << 1 | bit(rest, 2 * i)?;
    }
    if mode == 6 && n == 32 {
        // Remotes of this kind turn bit 15 over with each press.
        info &= !0x8000;
    }
    Some(Code {
        protocol: Protocol::Rc6,
        address: info >> 8,
        command: info & 0xFF,
        bits: n as u8,
        mode: mode as u8,
    })
}

/// Durations from levels in units of `unit`, starting at the first pulse and
/// ending with the last.
fn from_levels(levels: &[bool], unit: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut cur: Option<(bool, u32)> = None;
    for &l in levels.iter().skip_while(|l| !**l) {
        match cur {
            Some((c, n)) if c == l => cur = Some((c, n + 1)),
            Some((_, n)) => {
                out.push(n * unit);
                cur = Some((l, 1));
            }
            None => cur = Some((l, 1)),
        }
    }
    if let Some((true, n)) = cur {
        out.push(n * unit);
    }
    out
}

/// Builds the frame of a decoded code with the protocol's own timings.
pub fn encode(c: &Code) -> Vec<u32> {
    match c.protocol {
        Protocol::Nec | Protocol::Samsung => {
            let mut f = if c.protocol == Protocol::Nec {
                vec![9000, 4500]
            } else {
                vec![4500, 4500]
            };
            let v = (c.command << 16) | (c.address & 0xFFFF);
            for i in 0..32 {
                f.push(560);
                f.push(if v >> i & 1 == 1 { 1690 } else { 560 });
            }
            f.push(560);
            f
        }
        Protocol::Sony => {
            let n = u32::from(c.bits.clamp(12, 20));
            let v = (c.address << 7) | (c.command & 0x7F);
            let mut f = vec![2400, 600];
            for i in 0..n {
                f.push(if v >> i & 1 == 1 { 1200 } else { 600 });
                f.push(600);
            }
            f.pop();
            f
        }
        Protocol::Rc5 => {
            let mut bits = vec![1, u32::from(c.command & 64 == 0), 0];
            for i in (0..5).rev() {
                bits.push(c.address >> i & 1);
            }
            for i in (0..6).rev() {
                bits.push(c.command >> i & 1);
            }
            let mut half = Vec::new();
            for b in bits {
                if b == 1 {
                    half.extend([false, true]);
                } else {
                    half.extend([true, false]);
                }
            }
            from_levels(&half, 889)
        }
        Protocol::Rc6 => {
            let n = u32::from(if c.bits == 0 { 16 } else { c.bits });
            let info = (c.address << 8) | (c.command & 0xFF);
            let mut u = vec![true, false];
            for i in (0..3).rev() {
                u.extend(if u32::from(c.mode) >> i & 1 == 1 {
                    [true, false]
                } else {
                    [false, true]
                });
            }
            u.extend([false, false, true, true]);
            for i in (0..n).rev() {
                u.extend(if info >> i & 1 == 1 {
                    [true, false]
                } else {
                    [false, true]
                });
            }
            let mut f = vec![2666, 889];
            f.extend(from_levels(&u, 444));
            f
        }
    }
}

/// How often a code is sent for one press, and the time from the start of
/// one frame to the start of the next. Sony devices want a frame at least
/// three times.
pub fn frames_per_press(c: Option<&Code>) -> (u32, u32) {
    match c.map(|c| c.protocol) {
        Some(Protocol::Sony) => (3, 45_000),
        Some(Protocol::Rc5 | Protocol::Rc6) => (1, 114_000),
        _ => (1, 110_000),
    }
}

/// Whether what the receiver saw is the learned raw frame: the same number
/// of durations (the receiver may see more after it), each close.
pub fn raw_match(learned: &[u32], seen: &[u32]) -> bool {
    if learned.len() < 7 || seen.len() < learned.len() {
        return false;
    }
    learned.iter().zip(seen).all(|(a, b)| {
        if *a >= FRAME_GAP_US && *b >= FRAME_GAP_US {
            return true;
        }
        let (a, b) = (f64::from(*a), f64::from(*b));
        (a - b).abs() <= a.max(b) * 0.25 + 150.0
    })
}

/// In words, for set-up steps.
pub fn describe(c: &Code) -> String {
    match c.protocol {
        Protocol::Nec | Protocol::Samsung => {
            let name = if c.protocol == Protocol::Nec {
                "NEC"
            } else {
                "Samsung"
            };
            let (a0, a1) = (c.address & 0xFF, c.address >> 8);
            let (c0, c1) = (c.command & 0xFF, c.command >> 8);
            let addr = if (c.protocol == Protocol::Nec && a1 == a0 ^ 0xFF)
                || (c.protocol == Protocol::Samsung && a1 == a0)
            {
                a0
            } else {
                c.address
            };
            let cmd = if c1 == c0 ^ 0xFF { c0 } else { c.command };
            format!("{name} code (address {addr}, command {cmd})")
        }
        Protocol::Sony => format!(
            "Sony {}-bit code (address {}, command {})",
            c.bits, c.address, c.command
        ),
        Protocol::Rc5 => format!("RC-5 code (address {}, command {})", c.address, c.command),
        Protocol::Rc6 => format!(
            "RC-6 code (mode {}, address {}, command {})",
            c.mode, c.address, c.command
        ),
    }
}

/// Reads a Pronto hex code (the learned form, beginning `0000`): its frame
/// and its carrier in Hz.
pub fn pronto(text: &str) -> Result<(Vec<u32>, u32), String> {
    let words: Vec<u32> = text
        .split_whitespace()
        .map(|w| u32::from_str_radix(w, 16).map_err(|_| format!("\"{w}\" is not a four-digit hex number")))
        .collect::<Result<_, _>>()?;
    if words.len() < 6 {
        return Err("A Pronto code has at least six numbers.".into());
    }
    if words[0] != 0 {
        return Err("Only Pronto codes that begin with 0000 (raw timings) can be used.".into());
    }
    if words[1] == 0 {
        return Err("The second number, the carrier, cannot be 0000.".into());
    }
    let unit = f64::from(words[1]) * 0.241246;
    let carrier = (1_000_000.0 / unit).round() as u32;
    let (once, again) = (words[2] as usize, words[3] as usize);
    let body = &words[4..];
    if body.len() != 2 * (once + again) || once + again == 0 {
        return Err(format!(
            "It says {} pairs of timings but has {} numbers after the first four.",
            once + again,
            body.len()
        ));
    }
    let seq = if once > 0 {
        &body[..2 * once]
    } else {
        &body[2 * once..]
    };
    let mut frame: Vec<u32> = seq
        .iter()
        .map(|w| (f64::from(*w) * unit).round() as u32)
        .collect();
    frame.pop();
    if frame.len() < 7 || frame.contains(&0) {
        return Err("The code is too short to be a button.".into());
    }
    if frame.len() > crate::MAX_RAW {
        return Err("The code is too long.".into());
    }
    Ok((frame, carrier))
}

/// Builds a Pronto hex code from a frame, at 38 kHz.
#[cfg(test)]
pub fn to_pronto(frame: &[u32]) -> String {
    let unit: f64 = 1_000_000.0 / 38_000.0;
    let freq = (unit / 0.241246).round() as u32;
    let mut words = vec![0, freq, frame.len().div_ceil(2) as u32, 0];
    for d in frame {
        words.push((f64::from(*d) / unit).round() as u32);
    }
    words.push(1000);
    words
        .iter()
        .map(|w| format!("{w:04X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A receiver's distortion: pulses longer, spaces shorter.
    fn smear(f: &[u32]) -> Vec<u32> {
        f.iter()
            .enumerate()
            .map(|(i, d)| if i % 2 == 0 { d + 90 } else { d.saturating_sub(70) })
            .collect()
    }

    fn round_trip(c: Code) {
        let f = encode(&c);
        assert_eq!(f.len() % 2, 1, "{c:?} ends with a pulse");
        assert_eq!(decode(&f), Some(c), "{c:?} clean");
        assert_eq!(decode(&smear(&f)), Some(c), "{c:?} through a receiver");
    }

    #[test]
    fn nec_and_samsung() {
        round_trip(Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Nec,
            address: 0x1234,
            command: 0x00FF,
            bits: 0,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Samsung,
            address: 0x0707,
            command: 0xFD02,
            bits: 0,
            mode: 0,
        });
        let c = decode(&encode(&Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        }))
        .unwrap();
        assert_eq!(describe(&c), "NEC code (address 4, command 8)");
    }

    #[test]
    fn sony() {
        for bits in [12, 15, 20] {
            round_trip(Code {
                protocol: Protocol::Sony,
                address: 1,
                command: 21,
                bits,
                mode: 0,
            });
        }
        round_trip(Code {
            protocol: Protocol::Sony,
            address: 0x1A,
            command: 0x7F,
            bits: 15,
            mode: 0,
        });
    }

    #[test]
    fn rc5_and_rc6() {
        round_trip(Code {
            protocol: Protocol::Rc5,
            address: 0,
            command: 12,
            bits: 0,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Rc5,
            address: 31,
            command: 63,
            bits: 0,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Rc5,
            address: 5,
            command: 70,
            bits: 0,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Rc6,
            address: 0,
            command: 12,
            bits: 16,
            mode: 0,
        });
        round_trip(Code {
            protocol: Protocol::Rc6,
            address: 0x800F04,
            command: 0x0C,
            bits: 32,
            mode: 6,
        });
    }

    #[test]
    fn rc5_toggle_does_not_matter() {
        let c = Code {
            protocol: Protocol::Rc5,
            address: 3,
            command: 17,
            bits: 0,
            mode: 0,
        };
        // The same code with the toggle bit set, built by hand.
        let mut half = Vec::new();
        for b in [1, 1, 1, 0, 0, 0, 1, 1, 0, 1, 0, 0, 0, 1] {
            half.extend(if b == 1 { [false, true] } else { [true, false] });
        }
        assert_eq!(decode(&from_levels(&half, 889)), Some(c));
    }

    #[test]
    fn a_press_with_repeats() {
        let c = Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        };
        let mut press = encode(&c);
        press.extend([40_000, 9000, 2250, 560, 96_000, 9000, 2250, 560]);
        assert_eq!(frames(&press).len(), 3);
        assert!(is_repeat(frames(&press)[1]));
        assert_eq!(decode_press(&press), Some(c));
        // A press that began with a repeat (the first frame was missed).
        assert_eq!(decode_press(&[9000, 2250, 560]), None);
    }

    #[test]
    fn unknown_codes_match_raw() {
        let learned: Vec<u32> = (0..99)
            .map(|i| if i % 2 == 0 { 430 } else { 430 + (i % 3) * 860 })
            .collect();
        assert_eq!(decode(&learned), None);
        assert!(raw_match(&learned, &smear(&learned)));
        let mut other = learned.clone();
        other[41] = 4000;
        assert!(!raw_match(&learned, &other));
        assert!(!raw_match(&learned, &learned[..50]));
    }

    #[test]
    fn pronto_round_trip() {
        let c = Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        };
        let p = to_pronto(&encode(&c));
        let (frame, carrier) = pronto(&p).unwrap();
        assert!((37_000..39_000).contains(&carrier));
        assert_eq!(decode(&frame), Some(c));
        assert!(pronto("0000 006D 0000").is_err());
        assert!(pronto("0100 006D 0001 0000 0010 0010").is_err());
        assert!(pronto("0000 006D 0005 0000 0010 0010").is_err());
        assert!(pronto("0000 zz").is_err());
    }
}
