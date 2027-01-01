//! DSMR telegrams (the Dutch P1 companion standards 2.2, 3, 4.x and 5.x)
//! and Belgium's e-MUCS (DSMR 5 with lines of its own): where a telegram
//! begins and ends in the bytes a cable or bridge passes on ([`Framer`]),
//! its CRC ([`crc16`]), and what its lines say ([`check`]).
//!
//! A telegram starts with `/` and the meter's identification, then a line
//! per value (`1-0:1.8.1(001234.567*kWh)`, an OBIS code and its values in
//! brackets), and ends with `!`: from DSMR 4 on followed by the CRC-16 of
//! everything from `/` to `!` in four hex digits; in DSMR 2.2 and 3 by
//! nothing. A telegram whose CRC does not match is dropped; so is one of
//! DSMR 4 or later without its CRC, one with a damaged byte (a zero byte,
//! as the port reads a byte whose parity failed) and one cut off by the
//! next.

use crate::measure::{Amount, Channel, Measurement, Phase, Source, equipment_text, meter_time};

/// The longest telegram kept while it is read; a longer one is dropped.
pub const MAX_TELEGRAM: usize = 16 * 1024;

/// A telegram as the framer found it: its bytes from `/` to `!`, and what
/// followed the `!` on its line.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub body: Vec<u8>,
    pub crc: String,
}

/// Why a telegram was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    /// Its CRC did not match.
    Checksum,
    /// It was damaged: cut off by the next one, too long, a byte that is
    /// not text, or no CRC where its version has one.
    Damaged,
}

/// Finds telegrams in the bytes a port or a bridge passes on.
#[derive(Debug, Default)]
pub struct Framer {
    buf: Vec<u8>,
    /// Telegrams lost while framing (cut off, too long), not yet told.
    lost: u32,
}

/// Where `what` comes next, from `from`: `/` and `!` stand in no value of a
/// telegram, so each is a telegram's start or end wherever it comes, also
/// after a line that a cut telegram left unended.
fn next(buf: &[u8], from: usize, what: u8) -> Option<usize> {
    buf.get(from..)?.iter().position(|b| *b == what).map(|i| i + from)
}

impl Framer {
    /// Takes bytes in; gives the telegrams they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Frame> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let Some(start) = next(&self.buf, 0, b'/') else {
                // Nothing begins here.
                self.buf.clear();
                break;
            };
            if start > 0 {
                self.buf.drain(..start);
            }
            let Some(bang) = next(&self.buf, 1, b'!') else {
                // A new telegram began before this one ended: this one is lost.
                if let Some(again) = next(&self.buf, 1, b'/') {
                    self.lost += 1;
                    self.buf.drain(..again);
                    continue;
                }
                if self.buf.len() > MAX_TELEGRAM {
                    self.lost += 1;
                    self.buf.drain(..1);
                    continue;
                }
                break;
            };
            if let Some(again) = next(&self.buf, 1, b'/')
                && again < bang
            {
                self.lost += 1;
                self.buf.drain(..again);
                continue;
            }
            if bang + 1 > MAX_TELEGRAM {
                self.lost += 1;
                self.buf.drain(..=bang);
                continue;
            }
            let Some(nl) = (bang..self.buf.len()).find(|&i| self.buf[i] == b'\n') else {
                // The CRC's line is not complete yet; a line far too long is not one.
                if self.buf.len() - bang > 16 {
                    let crc = String::from_utf8_lossy(&self.buf[bang + 1..]).trim().to_owned();
                    out.push(Frame {
                        body: self.buf[..=bang].to_vec(),
                        crc,
                    });
                    self.buf.clear();
                }
                break;
            };
            let crc = String::from_utf8_lossy(&self.buf[bang + 1..nl]).trim().to_owned();
            out.push(Frame {
                body: self.buf[..=bang].to_vec(),
                crc,
            });
            self.buf.drain(..=nl);
        }
        out
    }

    /// Telegrams lost while framing since it was last asked.
    pub fn take_lost(&mut self) -> u32 {
        std::mem::take(&mut self.lost)
    }
}

/// CRC-16 as DSMR computes it: polynomial x¹⁶ + x¹⁵ + x² + 1, least
/// significant bit first, starting from 0 (CRC-16/ARC).
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Checks a telegram and reads it.
pub fn check(f: &Frame) -> Result<Measurement, Bad> {
    if f.body.iter().any(|b| *b == 0 || *b >= 0x80) {
        return Err(Bad::Damaged);
    }
    let text = std::str::from_utf8(&f.body).map_err(|_| Bad::Damaged)?;
    let m = parse(text);
    if f.crc.is_empty() {
        // DSMR 2.2 and 3 carry no CRC; DSMR 4 and later, and e-MUCS, do.
        if m.version.is_some() || m.source == Source::Emucs {
            return Err(Bad::Damaged);
        }
        return Ok(m);
    }
    let Ok(want) = u16::from_str_radix(&f.crc, 16) else {
        return Err(Bad::Damaged);
    };
    if f.crc.len() != 4 {
        return Err(Bad::Damaged);
    }
    if crc16(&f.body) != want {
        return Err(Bad::Checksum);
    }
    Ok(Measurement { checked: true, ..m })
}

/// A line's OBIS code and the values in its brackets.
fn split(line: &str) -> Option<(&str, Vec<&str>)> {
    let open = line.find('(')?;
    let code = line[..open].trim();
    let mut values = Vec::new();
    let mut rest = &line[open..];
    while let Some(r) = rest.strip_prefix('(') {
        let close = r.find(')')?;
        values.push(&r[..close]);
        rest = &r[close + 1..];
    }
    Some((code, values))
}

/// A value and its unit: `001234.567*kWh`.
fn number(v: &str) -> Option<(f64, &str)> {
    let (n, unit) = v.split_once('*').unwrap_or((v, ""));
    let n: f64 = n.trim().parse().ok()?;
    n.is_finite().then_some((n, unit.trim()))
}

/// A quantity in the catalogue's unit: energy in Wh, power in W, voltage
/// in V, current in A; none for a unit that is not the quantity's.
fn energy(v: &str) -> Option<f64> {
    let (n, unit) = number(v)?;
    match unit {
        "kWh" => Some((n * 1000.0).round()),
        "Wh" => Some(n.round()),
        _ => None,
    }
}

fn power(v: &str) -> Option<f64> {
    let (n, unit) = number(v)?;
    match unit {
        "kW" => Some((n * 10_000.0).round() / 10.0),
        "W" => Some((n * 10.0).round() / 10.0),
        _ => None,
    }
}

/// An M-Bus meter's reading: a volume or energy, by its own unit or, where
/// it has none, by `unit`.
fn amount(v: &str, unit: &str) -> Option<Amount> {
    let (n, own) = number(v)?;
    Amount::of(n, if own.is_empty() { unit } else { own })
}

fn unit_value(v: &str, want: &str, decimals: i32) -> Option<f64> {
    let (n, unit) = number(v)?;
    let f = 10f64.powi(decimals);
    (unit == want).then(|| (n * f).round() / f)
}

/// The maker by the three letters a meter's identification begins with
/// (the FLAG id of IEC 62056-21).
fn maker(flag: &str) -> Option<&'static str> {
    Some(match flag.to_ascii_uppercase().as_str() {
        "ISK" => "Iskra",
        "KFM" => "Kaifa",
        "XMX" | "LGF" | "LGZ" => "Landis+Gyr",
        "KMP" => "Kamstrup",
        "ENE" | "SAG" => "Sagemcom",
        _ => return None,
    })
}

/// The identification line: `/ISk5\2MT382-1000` is an Iskra, MT382-1000.
fn identification(m: &mut Measurement, line: &str) {
    let id = line.trim_start_matches('/').trim();
    if id.len() < 5 || !id.is_char_boundary(3) || !id.is_char_boundary(4) {
        return;
    }
    m.maker = maker(&id[..3]).map(str::to_owned);
    let mut model = &id[4..];
    if let Some(rest) = model.strip_prefix('\\') {
        model = rest;
        if model.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            model = &model[1..];
        }
    }
    let model = model.trim();
    if !model.is_empty() {
        m.model = Some(model.chars().take(60).collect());
    }
}

fn channel(m: &mut Measurement, n: u8) -> &mut Channel {
    let at = match m.channels.iter().position(|c| c.number == n) {
        Some(at) => at,
        None => {
            m.channels.push(Channel {
                number: n,
                ..Default::default()
            });
            m.channels.len() - 1
        }
    };
    &mut m.channels[at]
}

/// What a telegram says, line by line; lines this module does not read,
/// or cannot, are passed over.
pub fn parse(text: &str) -> Measurement {
    let mut m = Measurement::default();
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let l = raw.trim_end_matches('\r');
        // DSMR 2.2 and 3 put a gas meter's value on a line of its own.
        if l.starts_with('(')
            && let Some(last) = lines.last_mut()
        {
            last.push_str(l);
            continue;
        }
        lines.push(l.to_owned());
    }
    let mut power_in: Option<f64> = None;
    let mut power_out: Option<f64> = None;
    let mut phase_in: [Option<f64>; 3] = [None; 3];
    let mut phase_out: [Option<f64>; 3] = [None; 3];
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            if line.starts_with('/') {
                identification(&mut m, line);
            }
            continue;
        }
        let Some((code, v)) = split(line) else {
            continue;
        };
        let first = v.first().copied().unwrap_or_default();
        // An M-Bus channel's lines: `0-n:...`.
        if let Some(rest) = code.strip_prefix("0-")
            && let Some((n, obis)) = rest.split_once(':')
            && let Ok(n) = n.parse::<u8>()
            && (1..=4).contains(&n)
        {
            match obis {
                "24.1.0" => channel(&mut m, n).device_type = first.trim().parse().ok(),
                "96.1.0" | "96.1.1" => channel(&mut m, n).id = equipment_text(first),
                "24.2.1" | "24.2.3" => {
                    let at = meter_time(first);
                    let value = v.get(1).and_then(|x| amount(x, ""));
                    if let Some(value) = value {
                        let c = channel(&mut m, n);
                        c.amount = Some(value);
                        c.at = at;
                    }
                }
                // DSMR 2.2 and 3: (time)(00)(60)(1)(0-1:24.2.1)(m3)(value).
                "24.3.0" => {
                    let unit = v.get(5).copied().unwrap_or_default();
                    if let Some(value) = v.get(6).and_then(|x| amount(x, unit)) {
                        let at = meter_time(first);
                        let c = channel(&mut m, n);
                        c.amount = Some(value);
                        c.at = at;
                    }
                }
                _ => {}
            }
            continue;
        }
        match code {
            "1-3:0.2.8" => {
                let d = first.trim();
                if d.len() == 2 && d.bytes().all(|b| b.is_ascii_digit()) {
                    m.version = Some(format!("{}.{}", &d[..1], &d[1..]));
                }
            }
            "0-0:96.1.4" => {
                m.source = Source::Emucs;
                let d = first.trim();
                if !d.is_empty() {
                    m.version = Some(d.chars().take(16).collect());
                }
            }
            "0-0:96.1.1" | "0-0:96.1.0" if m.equipment.is_none() => m.equipment = equipment_text(first),
            "1-0:1.8.0" => m.imported.total = energy(first),
            "1-0:2.8.0" => m.exported.total = energy(first),
            "0-0:96.14.0" => m.tariff = first.trim().parse::<f64>().ok().filter(|t| t.is_finite()),
            "1-0:1.7.0" => power_in = power(first),
            "1-0:2.7.0" => power_out = power(first),
            "1-0:1.4.0" => m.demand = power(first),
            "1-0:1.6.0" => m.peak = v.get(1).and_then(|x| power(x)),
            _ => {
                let Some(obis) = code.strip_prefix("1-0:") else {
                    continue;
                };
                // Energy by tariff: 1.8.1 to 1.8.4 drawn, 2.8.1 to 2.8.4 returned.
                for (prefix, regs) in [("1.8.", &mut m.imported), ("2.8.", &mut m.exported)] {
                    if let Some(t) = obis.strip_prefix(prefix)
                        && let Ok(t) = t.parse::<usize>()
                        && (1..=4).contains(&t)
                    {
                        regs.tariffs[t - 1] = energy(first);
                    }
                }
                // The phases, 20 apart: 21.7.0 power drawn on L1, 22.7.0
                // returned, 31.7.0 its current, 32.7.0 its voltage; 41 to
                // 52 L2, 61 to 72 L3.
                if let Some(c) = obis.strip_suffix(".7.0").and_then(|c| c.parse::<usize>().ok())
                    && (21..=72).contains(&c)
                {
                    let p = (c - 21) / 20;
                    match (c - 21) % 20 {
                        0 => phase_in[p] = power(first),
                        1 => phase_out[p] = power(first),
                        10 => m.phases[p].current = unit_value(first, "A", 2).map(f64::abs),
                        11 => m.phases[p].voltage = unit_value(first, "V", 1),
                        _ => {}
                    }
                }
            }
        }
    }
    let signed = |i: Option<f64>, o: Option<f64>| match (i, o) {
        (None, None) => None,
        (i, o) => Some(((i.unwrap_or(0.0) - o.unwrap_or(0.0)) * 10.0).round() / 10.0),
    };
    m.power = signed(power_in, power_out);
    for p in 0..3 {
        m.phases[p].power = signed(phase_in[p], phase_out[p]);
    }
    m.phases.iter_mut().for_each(|p: &mut Phase| {
        if p.power.is_none() {
            // A phase is read with its power; voltage and current alone are
            // not a phase's power_measurement.
            *p = Phase::default();
        }
    });
    m
}

#[cfg(test)]
#[path = "dsmr_tests.rs"]
pub(crate) mod tests;
