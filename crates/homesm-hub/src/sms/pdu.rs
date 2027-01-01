//! Text messages as PDUs (3GPP TS 23.040, the alphabet of TS 23.038): an
//! SMS-SUBMIT to send, in the GSM 7-bit alphabet when every character is in
//! it and in UCS-2 otherwise, in concatenated parts when it is long; an
//! SMS-DELIVER read back, in any of the alphabets.

/// The GSM 7-bit default alphabet, by code (0x1B is the escape to the
/// extension table and is no character of its own).
const BASIC: [char; 128] = [
    '@', '£', '$', '¥', 'è', 'é', 'ù', 'ì', 'ò', 'Ç', '\n', 'Ø', 'ø', '\r', 'Å', 'å', //
    'Δ', '_', 'Φ', 'Γ', 'Λ', 'Ω', 'Π', 'Ψ', 'Σ', 'Θ', 'Ξ', '\u{1b}', 'Æ', 'æ', 'ß', 'É', //
    ' ', '!', '"', '#', '¤', '%', '&', '\'', '(', ')', '*', '+', ',', '-', '.', '/', //
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':', ';', '<', '=', '>', '?', //
    '¡', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', //
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', 'Ä', 'Ö', 'Ñ', 'Ü', '§', //
    '¿', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', //
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'ä', 'ö', 'ñ', 'ü', 'à', //
];
const ESC: u8 = 0x1B;
/// The extension table: after the escape, these codes are these characters.
const EXTENSION: [(u8, char); 10] = [
    (0x0A, '\u{c}'),
    (0x14, '^'),
    (0x28, '{'),
    (0x29, '}'),
    (0x2F, '\\'),
    (0x3C, '['),
    (0x3D, '~'),
    (0x3E, ']'),
    (0x40, '|'),
    (0x65, '€'),
];

/// Septets in one message, and in one part of a concatenated one (the
/// header of 6 octets takes 7 septets).
const GSM_ONE: usize = 160;
const GSM_PART: usize = 153;
/// UCS-2 units likewise (the header takes 6 of 140 octets).
const UCS2_ONE: usize = 70;
const UCS2_PART: usize = 67;
/// Validity of a message the network cannot deliver at once: 24 hours
/// (relative format: (167 - 143) * 30 min + 12 h).
pub const VALIDITY_24H: u8 = 0xA7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Gsm7,
    Ucs2,
}

/// One part to send: `AT+CMGS=<length>`, then `hex`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Octets of the TPDU, without the service centre's address.
    pub length: usize,
    /// The whole PDU in hex, beginning with `00` (the SIM's service centre).
    pub hex: String,
}

/// The GSM codes of one character: one, two (escaped), or none.
fn gsm(c: char) -> Option<[u8; 2]> {
    if c != '\u{1b}'
        && let Some(i) = BASIC.iter().position(|b| *b == c)
    {
        return Some([i as u8, 0xFF]);
    }
    EXTENSION
        .iter()
        .find(|(_, e)| *e == c)
        .map(|(code, _)| [ESC, *code])
}

/// Whether every character is in the GSM alphabet.
pub fn coding(text: &str) -> Coding {
    if text.chars().all(|c| gsm(c).is_some()) {
        Coding::Gsm7
    } else {
        Coding::Ucs2
    }
}

/// The text as septets (escaped characters as two).
fn septets(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        if let Some([a, b]) = gsm(c) {
            out.push(a);
            if b != 0xFF {
                out.push(b);
            }
        }
    }
    out
}

/// What one character costs: septets in GSM, UTF-16 units in UCS-2.
pub fn cost(c: char, coding: Coding) -> usize {
    match coding {
        Coding::Gsm7 => match gsm(c) {
            Some([_, 0xFF]) => 1,
            Some(_) => 2,
            None => 0,
        },
        Coding::Ucs2 => c.len_utf16(),
    }
}

/// Splits units into parts of at most `size`, never between an escape and
/// its character, nor between the halves of a surrogate pair.
fn split<T: Copy>(units: &[T], one: usize, size: usize, joined: impl Fn(T) -> bool) -> Vec<&[T]> {
    if units.len() <= one {
        return vec![units];
    }
    let mut parts = Vec::new();
    let mut rest = units;
    while !rest.is_empty() {
        let mut n = rest.len().min(size);
        if n < rest.len() && n > 1 && joined(rest[n - 1]) {
            n -= 1;
        }
        parts.push(&rest[..n]);
        rest = &rest[n..];
    }
    parts
}

/// How many parts the text takes.
pub fn parts_needed(text: &str) -> usize {
    match coding(text) {
        Coding::Gsm7 => split(&septets(text), GSM_ONE, GSM_PART, |s| s == ESC).len(),
        Coding::Ucs2 => {
            let u: Vec<u16> = text.encode_utf16().collect();
            split(&u, UCS2_ONE, UCS2_PART, is_high_surrogate).len()
        }
    }
}

fn is_high_surrogate(u: u16) -> bool {
    (0xD800..0xDC00).contains(&u)
}

/// `head`, `body` and `tail` joined, with the body cut (and "..." or "…"
/// put where it was cut) so that the whole takes at most `max_parts`.
pub fn fit(head: &str, body: &str, tail: &str, max_parts: usize) -> String {
    let whole = format!("{head}{body}{tail}");
    if parts_needed(&whole) <= max_parts {
        return whole;
    }
    let c = coding(&whole);
    let (per_part, ellipsis) = match c {
        Coding::Gsm7 => (GSM_PART, "..."),
        Coding::Ucs2 => (UCS2_PART, "…"),
    };
    // A part may end one unit short where an escape or a pair would be split.
    let room = (max_parts * per_part).saturating_sub(max_parts);
    let fixed: usize = format!("{head}{ellipsis}{tail}")
        .chars()
        .map(|ch| cost(ch, c))
        .sum();
    let mut left = room.saturating_sub(fixed);
    let mut kept = String::new();
    for ch in body.chars() {
        let n = cost(ch, c);
        if n > left {
            break;
        }
        left -= n;
        kept.push(ch);
    }
    loop {
        let out = format!("{head}{}{ellipsis}{tail}", kept.trim_end());
        if parts_needed(&out) <= max_parts || kept.is_empty() {
            return out;
        }
        kept.pop();
    }
}

/// Packs septets, after `fill` zero bits, into octets.
fn pack(septets: &[u8], fill: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(septets.len() * 7 / 8 + 2);
    let mut acc: u32 = 0;
    let mut bits = fill;
    for s in septets {
        acc |= u32::from(s & 0x7F) << bits;
        bits += 7;
        while bits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
    if bits > 0 {
        out.push(acc as u8);
    }
    out
}

/// `count` septets from octets, after `fill` bits.
fn unpack(octets: &[u8], fill: usize, count: usize) -> Vec<u8> {
    (0..count)
        .map_while(|i| {
            let pos = fill + 7 * i;
            let lo = u16::from(*octets.get(pos / 8)?);
            let hi = u16::from(octets.get(pos / 8 + 1).copied().unwrap_or(0));
            Some((((hi << 8 | lo) >> (pos % 8)) & 0x7F) as u8)
        })
        .collect()
}

fn gsm_text(septets: &[u8]) -> String {
    let mut out = String::with_capacity(septets.len());
    let mut it = septets.iter();
    while let Some(&s) = it.next() {
        if s == ESC {
            if let Some(&n) = it.next() {
                match EXTENSION.iter().find(|(code, _)| *code == n) {
                    Some((_, c)) => out.push(*c),
                    None => out.push(BASIC[usize::from(n & 0x7F)]),
                }
            }
        } else {
            out.push(BASIC[usize::from(s & 0x7F)]);
        }
    }
    out
}

/// A phone number as an address field: its digits' count, the type, and
/// the digits two to an octet, low first. `+` makes it international.
fn address(number: &str) -> Result<Vec<u8>, String> {
    let (ton, digits) = match number.strip_prefix('+') {
        Some(d) => (0x91, d),
        None => (0x81, number),
    };
    if digits.is_empty() || digits.len() > 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{number} is not a phone number"));
    }
    let mut out = vec![digits.len() as u8, ton];
    for pair in digits.as_bytes().chunks(2) {
        let lo = pair[0] - b'0';
        let hi = pair.get(1).map_or(0xF, |d| d - b'0');
        out.push(hi << 4 | lo);
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    let t = text.trim();
    if !t.len().is_multiple_of(2) {
        return Err("a PDU of an odd number of hex digits".into());
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(t.get(i..i + 2).unwrap_or("zz"), 16))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|_| "a PDU that is not hex".into())
}

/// The SMS-SUBMIT parts of a text to `number`. `reference` ties the parts
/// of a long text together; `validity` is the relative validity period.
pub fn submit(number: &str, text: &str, reference: u8, validity: u8) -> Result<Vec<Part>, String> {
    let da = address(number)?;
    let c = coding(text);
    let chunks: Vec<(Vec<u8>, usize)> = match c {
        Coding::Gsm7 => {
            let s = septets(text);
            split(&s, GSM_ONE, GSM_PART, |x| x == ESC)
                .into_iter()
                .map(|p| (p.to_vec(), p.len()))
                .collect()
        }
        Coding::Ucs2 => {
            let u: Vec<u16> = text.encode_utf16().collect();
            split(&u, UCS2_ONE, UCS2_PART, is_high_surrogate)
                .into_iter()
                .map(|p| (p.iter().flat_map(|x| x.to_be_bytes()).collect(), p.len()))
                .collect()
        }
    };
    let total = chunks.len();
    if total > 255 {
        return Err("a text too long for one message".into());
    }
    let mut out = Vec::with_capacity(total);
    for (i, (data, units)) in chunks.into_iter().enumerate() {
        let udh = (total > 1).then(|| [0x05, 0x00, 0x03, reference, total as u8, (i + 1) as u8]);
        let mut tpdu = vec![if udh.is_some() { 0x51 } else { 0x11 }, 0x00];
        tpdu.extend_from_slice(&da);
        tpdu.push(0x00);
        tpdu.push(match c {
            Coding::Gsm7 => 0x00,
            Coding::Ucs2 => 0x08,
        });
        tpdu.push(validity);
        match (c, udh) {
            (Coding::Gsm7, None) => {
                tpdu.push(units as u8);
                tpdu.extend(pack(&data, 0));
            }
            (Coding::Gsm7, Some(h)) => {
                // 6 octets of header are 48 bits: one bit of fill to the 7th septet.
                tpdu.push((units + 7) as u8);
                tpdu.extend_from_slice(&h);
                tpdu.extend(pack(&data, 1));
            }
            (Coding::Ucs2, None) => {
                tpdu.push(data.len() as u8);
                tpdu.extend(data);
            }
            (Coding::Ucs2, Some(h)) => {
                tpdu.push((data.len() + h.len()) as u8);
                tpdu.extend_from_slice(&h);
                tpdu.extend(data);
            }
        }
        out.push(Part {
            length: tpdu.len(),
            hex: format!("00{}", hex(&tpdu)),
        });
    }
    Ok(out)
}

/// A received message (SMS-DELIVER).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deliver {
    /// The sender: `+` and digits for an international number, the digits
    /// otherwise, or the name an alphanumeric sender gives.
    pub from: String,
    /// Whether `from` is a number (not an alphanumeric sender).
    pub numeric: bool,
    pub text: String,
    /// When the message is a part of a longer one: its reference, the
    /// number of parts and this part's number (from 1).
    pub part: Option<(u16, u8, u8)>,
}

/// What a stored message is: received; stored for sending (its `from` is
/// then the recipient); or something else (a status report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    Deliver(Deliver),
    Submit(Deliver),
    Other,
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.at).ok_or("a PDU cut short")?;
        self.at += 1;
        Ok(v)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let v = self.b.get(self.at..self.at + n).ok_or("a PDU cut short")?;
        self.at += n;
        Ok(v)
    }
}

fn read_address(r: &mut Reader) -> Result<(String, bool), String> {
    let digits = usize::from(r.byte()?);
    let ton = r.byte()?;
    let octets = r.take(digits.div_ceil(2))?;
    if (ton >> 4) & 0x07 == 0x05 {
        // Alphanumeric: the "digits" are semi-octets of packed septets.
        let count = digits * 4 / 7;
        return Ok((gsm_text(&unpack(octets, 0, count)), false));
    }
    let mut s = String::with_capacity(digits + 1);
    if (ton >> 4) & 0x07 == 0x01 {
        s.push('+');
    }
    for o in octets {
        for d in [o & 0x0F, o >> 4] {
            if d < 10 {
                s.push(char::from(b'0' + d));
            }
        }
    }
    Ok((s, true))
}

/// Reads a stored or received PDU as `AT+CMGR` and `AT+CMGL` give it, the
/// service centre's address first.
pub fn read(text: &str) -> Result<Stored, String> {
    let b = unhex(text)?;
    let mut r = Reader { b: &b, at: 0 };
    let sca = usize::from(r.byte()?);
    r.take(sca)?;
    let first = r.byte()?;
    let submit = match first & 0x03 {
        0x00 => false,
        0x01 => {
            let _reference = r.byte()?;
            true
        }
        _ => return Ok(Stored::Other),
    };
    let (from, numeric) = read_address(&mut r)?;
    let _pid = r.byte()?;
    let dcs = r.byte()?;
    if submit {
        // The validity period: none, one octet (relative) or seven.
        match (first >> 3) & 0x03 {
            0b10 => drop(r.take(1)?),
            0b01 | 0b11 => drop(r.take(7)?),
            _ => {}
        }
    } else {
        let _timestamp = r.take(7)?;
    }
    let udl = usize::from(r.byte()?);
    let ud = &b[r.at..];
    // The alphabet (TS 23.038, 4): 7-bit, 8-bit or UCS-2.
    let alphabet = match dcs >> 4 {
        0x0..=0x7 => (dcs >> 2) & 0x03,
        0xC | 0xD => 0,
        0xE => 2,
        0xF => (dcs >> 2) & 0x01,
        _ => 0,
    };
    let compressed = (dcs >> 4) <= 0x7 && (dcs & 0x20) != 0;
    let mut part = None;
    let mut header_octets = 0;
    if first & 0x40 != 0 {
        let udhl = usize::from(*ud.first().ok_or("a PDU cut short")?);
        let h = ud.get(1..1 + udhl).ok_or("a PDU cut short")?;
        header_octets = udhl + 1;
        let mut i = 0;
        while i + 1 < h.len() {
            let (id, len) = (h[i], usize::from(h[i + 1]));
            let v = h.get(i + 2..i + 2 + len).ok_or("a PDU cut short")?;
            match (id, v) {
                (0x00, [r, t, s]) => part = Some((u16::from(*r), *t, *s)),
                (0x08, [hi, lo, t, s]) => part = Some((u16::from(*hi) << 8 | u16::from(*lo), *t, *s)),
                _ => {}
            }
            i += 2 + len;
        }
    }
    let text = if compressed {
        "(a compressed message)".to_owned()
    } else {
        match alphabet {
            0 => {
                let header_bits = header_octets * 8;
                let fill = (7 - header_bits % 7) % 7;
                let skip = (header_bits + fill) / 7;
                let body = ud.get(header_octets..).unwrap_or_default();
                gsm_text(&unpack(body, fill, udl.saturating_sub(skip)))
            }
            2 => {
                let body = ud.get(header_octets..udl.min(ud.len())).unwrap_or_default();
                let units: Vec<u16> = body
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&p| u16::from_be_bytes(p))
                    .collect();
                String::from_utf16_lossy(&units)
            }
            _ => {
                let n = ud.get(header_octets..udl.min(ud.len())).unwrap_or_default().len();
                format!("({n} bytes of data)")
            }
        }
    };
    let d = Deliver {
        from,
        numeric,
        text,
        part,
    };
    Ok(if submit {
        Stored::Submit(d)
    } else {
        Stored::Deliver(d)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn deliver(hex: &str) -> Deliver {
        match read(hex).unwrap() {
            Stored::Deliver(d) => d,
            other => panic!("not a received message: {other:?}"),
        }
    }

    /// The well-known example of an SMS-SUBMIT: "hellohello" to
    /// +46708251358, validity 4 days (0xAA).
    #[test]
    fn the_published_submit_vector() {
        let p = submit("+46708251358", "hellohello", 0, 0xAA).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].hex, "0011000B916407281553F80000AA0AE8329BFD4697D9EC37");
        assert_eq!(p[0].length, 23);
    }

    /// The same example's SMS-DELIVER: "hellohello" from 27838890001
    /// through the service centre +27381000015.
    #[test]
    fn the_published_deliver_vector() {
        let d = deliver("07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37");
        assert_eq!(d.from, "27838890001");
        assert!(d.numeric);
        assert_eq!(d.text, "hellohello");
        assert_eq!(d.part, None);
    }

    #[test]
    fn packing() {
        assert_eq!(hex(&pack(&septets("hellohello"), 0)), "E8329BFD4697D9EC37");
        assert_eq!(gsm_text(&unpack(&pack(&septets("hello"), 1), 1, 5)), "hello");
    }

    #[test]
    fn the_alphabet_and_its_extension() {
        assert_eq!(coding("Grüße, Señor! €5 [ok]"), Coding::Gsm7);
        assert_eq!(septets("€").len(), 2);
        assert_eq!(gsm_text(&septets("@£$ {x} ~ \\ ^ |")), "@£$ {x} ~ \\ ^ |");
        // Letters such as Ž, and other scripts, are not in it.
        assert_eq!(coding("Žofie"), Coding::Ucs2);
        assert_eq!(coding("Καπνός στην κουζίνα"), Coding::Ucs2);
        assert_eq!(coding("\u{1b}"), Coding::Ucs2);
    }

    #[test]
    fn ucs2_for_other_letters() {
        // Ž U+017D, o, f, i, e: data coding 08, 10 octets.
        let p = submit("+447700900123", "Žofie", 0, VALIDITY_24H).unwrap();
        assert_eq!(p[0].hex, "0011000C914477000910320008A70A017D006F006600690065");
        assert_eq!(p[0].length, 24);
    }

    #[test]
    fn long_gsm_text_in_concatenated_parts() {
        let text: String = "0123456789".repeat(40);
        let p = submit("+447700900123", &text, 0x42, VALIDITY_24H).unwrap();
        assert_eq!(p.len(), 3);
        // First octet with the header indicator, then 160 septets with the header.
        assert!(
            p[0].hex.starts_with("0051000C914477000910320000A7A0050003420301"),
            "{}",
            p[0].hex
        );
        assert!(p[2].hex.contains("050003420303"));
        // Each part read back gives the text again.
        let mut back = String::new();
        for part in &p {
            let Stored::Submit(d) = read(&part.hex).unwrap() else {
                panic!("not a message to send")
            };
            assert_eq!(d.from, "+447700900123");
            assert_eq!(d.part.map(|x| (x.0, x.1)), Some((0x42, 3)));
            back.push_str(&d.text);
        }
        assert_eq!(back, text);
    }

    #[test]
    fn long_ucs2_text_never_splits_a_pair() {
        let mut text = "Д".repeat(66);
        text.push('😀');
        text.push_str(&"ж".repeat(10));
        let p = submit("+447700900567", &text, 7, VALIDITY_24H).unwrap();
        assert_eq!(p.len(), 2);
        let first = &p[0].hex;
        // 66 letters only in the first part: the emoji's pair goes to the second.
        let udl = u8::from_str_radix(&first[2 + 2 * 13..2 + 2 * 14], 16).unwrap();
        assert_eq!(udl, 6 + 66 * 2);
    }

    #[test]
    fn fitting_into_parts() {
        let body = "x".repeat(1000);
        let out = fit("Title\n", &body, "\n[1] Yes", 4);
        assert_eq!(parts_needed(&out), 4);
        assert!(
            out.starts_with("Title\nxxx") && out.ends_with("x...\n[1] Yes"),
            "{out}"
        );
        let uk = "дим ".repeat(200);
        let out = fit("!! Пожежа\n", &uk, "\n[1] Так", 4);
        assert!(parts_needed(&out) <= 4);
        assert!(out.ends_with("…\n[1] Так"));
        assert_eq!(fit("a", "b", "c", 1), "abc");
    }

    #[test]
    fn received_ucs2_with_a_header_and_an_alphanumeric_sender() {
        // An alphanumeric sender "Telekom" (7 characters, 49 bits, 13 semi-octets).
        let name = pack(&septets("Telekom"), 0);
        let mut b = vec![0x00, 0x44, 13, 0xD0];
        b.extend(&name);
        b.extend([0x00, 0x08]);
        b.extend([0u8; 7]);
        let body: Vec<u8> = "Živjo".encode_utf16().flat_map(u16::to_be_bytes).collect();
        b.push((6 + body.len()) as u8);
        b.extend([0x05, 0x00, 0x03, 0x11, 0x02, 0x01]);
        b.extend(&body);
        let d = deliver(&hex(&b));
        assert_eq!(d.from, "Telekom");
        assert!(!d.numeric);
        assert_eq!(d.text, "Živjo");
        assert_eq!(d.part, Some((0x11, 2, 1)));
    }

    #[test]
    fn other_stored_messages_and_bad_pdus() {
        // A message stored for sending (SMS-SUBMIT) is not a received one.
        match read("0011000B916407281553F80000AA0AE8329BFD4697D9EC37").unwrap() {
            Stored::Submit(d) => {
                assert_eq!((d.from.as_str(), d.text.as_str()), ("+46708251358", "hellohello"))
            }
            other => panic!("{other:?}"),
        }
        // A status report (SMS-STATUS-REPORT) is neither.
        assert_eq!(read("0006").unwrap(), Stored::Other);
        assert!(read("07917283").is_err());
        assert!(read("0g").is_err());
        assert!(address("+44770x").is_err());
        assert_eq!(hex(&address("+123").unwrap()), "039121F3");
    }
}
