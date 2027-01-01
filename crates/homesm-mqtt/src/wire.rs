//! The basic data types of MQTT (section 1.5): integers, variable byte
//! integers, strings and binary data, read with checks and written to a vector.

use crate::{Error, MAX_REMAINING};

/// Reads a packet's bytes front to back; every read is checked against the end.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Reader { buf }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        let (&b, rest) = self
            .buf
            .split_first()
            .ok_or(Error::Malformed("packet ends early"))?;
        self.buf = rest;
        Ok(b)
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A variable byte integer, in its shortest form (MQTT-1.5.5-1).
    pub(crate) fn varint(&mut self) -> Result<u32, Error> {
        let mut value: u32 = 0;
        for i in 0..4 {
            let b = self.u8()?;
            value |= u32::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(Error::Malformed("variable byte integer not in its shortest form"));
                }
                return Ok(value);
            }
        }
        Err(Error::Malformed("variable byte integer longer than 4 bytes"))
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.buf.len() {
            return Err(Error::Malformed("packet ends early"));
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    /// Binary data: a two-byte length and that many bytes.
    pub(crate) fn binary(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u16()?;
        self.bytes(usize::from(n))
    }

    /// A UTF-8 string: well formed and without U+0000 (MQTT-1.5.4-1, -2).
    pub(crate) fn string(&mut self) -> Result<&'a str, Error> {
        let raw = self.binary()?;
        let s = std::str::from_utf8(raw).map_err(|_| Error::Malformed("string is not UTF-8"))?;
        if raw.contains(&0) {
            return Err(Error::Malformed("string holds U+0000"));
        }
        Ok(s)
    }

    /// Everything that is left.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.buf)
    }

    /// The next `n` bytes as a reader of their own.
    pub(crate) fn take(&mut self, n: usize) -> Result<Reader<'a>, Error> {
        Ok(Reader::new(self.bytes(n)?))
    }
}

/// The length of a variable byte integer.
pub(crate) fn varint_len(v: u32) -> usize {
    match v {
        0..=127 => 1,
        128..=16_383 => 2,
        16_384..=2_097_151 => 3,
        _ => 4,
    }
}

pub(crate) fn put_varint(out: &mut Vec<u8>, mut v: u32) -> Result<(), Error> {
    if v > MAX_REMAINING {
        return Err(Error::Encode("value too large for a variable byte integer"));
    }
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v > 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            return Ok(());
        }
    }
}

pub(crate) fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn put_binary(out: &mut Vec<u8>, b: &[u8]) -> Result<(), Error> {
    let n = u16::try_from(b.len()).map_err(|_| Error::Encode("longer than 65,535 bytes"))?;
    put_u16(out, n);
    out.extend_from_slice(b);
    Ok(())
}

pub(crate) fn put_string(out: &mut Vec<u8>, s: &str) -> Result<(), Error> {
    put_binary(out, s.as_bytes())
}

/// Starts a packet whose length is not known yet: the fixed header's first byte
/// and room for the longest remaining length. [`finish`] writes the length and
/// closes the gap.
pub(crate) fn start(out: &mut Vec<u8>, first: u8) -> usize {
    out.push(first);
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    at
}

pub(crate) fn finish(out: &mut Vec<u8>, at: usize) -> Result<(), Error> {
    let body = out.len() - at - 4;
    let len = u32::try_from(body)
        .ok()
        .filter(|&l| l <= MAX_REMAINING)
        .ok_or(Error::Encode("packet longer than MQTT allows"))?;
    let n = varint_len(len);
    let mut v = len;
    for i in 0..n {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if i + 1 < n {
            b |= 0x80;
        }
        out[at + i] = b;
    }
    // Close the gap the unused length bytes left.
    out.copy_within(at + 4.., at + n);
    out.truncate(out.len() - (4 - n));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip_at_every_boundary() {
        for v in [
            0,
            1,
            127,
            128,
            16_383,
            16_384,
            2_097_151,
            2_097_152,
            MAX_REMAINING,
        ] {
            let mut out = Vec::new();
            put_varint(&mut out, v).unwrap();
            assert_eq!(out.len(), varint_len(v));
            let mut r = Reader::new(&out);
            assert_eq!(r.varint().unwrap(), v);
            assert!(r.is_empty());
        }
        assert!(put_varint(&mut Vec::new(), MAX_REMAINING + 1).is_err());
    }

    #[test]
    fn varints_not_in_their_shortest_form_or_too_long_are_refused() {
        assert!(Reader::new(&[0x80, 0x00]).varint().is_err());
        assert!(Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x7f]).varint().is_err());
        assert!(Reader::new(&[0x80]).varint().is_err());
    }

    #[test]
    fn strings_must_be_utf8_without_nul() {
        assert_eq!(Reader::new(&[0, 2, b'h', b'i']).string().unwrap(), "hi");
        assert!(Reader::new(&[0, 2, 0xc3, 0x28]).string().is_err());
        assert!(Reader::new(&[0, 1, 0]).string().is_err());
        assert!(Reader::new(&[0, 3, b'h']).string().is_err());
    }

    #[test]
    fn a_packet_started_without_a_length_gets_the_shortest_one() {
        for body in [0usize, 5, 127, 128, 300, 20_000] {
            let mut out = vec![9, 9];
            let at = start(&mut out, 0x30);
            out.extend(std::iter::repeat_n(7u8, body));
            finish(&mut out, at).unwrap();
            assert_eq!(&out[..3], &[9, 9, 0x30]);
            let mut r = Reader::new(&out[3..]);
            assert_eq!(r.varint().unwrap() as usize, body);
            assert_eq!(r.remaining(), body);
        }
    }
}
