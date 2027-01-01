//! The robots' own messages, protocol version `1.0`, as they cross Roborock's
//! MQTT broker and the robot's TCP port 58867 at home:
//!
//! ```text
//! "1.0" | seq u32 | random u32 | timestamp u32 | protocol u16 | length u16 | payload | crc32 u32
//! ```
//!
//! big-endian, the CRC-32 over everything before it. The payload is JSON,
//! encrypted with AES-128 ECB (PKCS#7) under a key made for each message:
//! the MD5 of the timestamp's hexadecimal digits in another order, the
//! robot's local key and a fixed salt. A message without a payload (a hello,
//! a ping) has no length and its CRC-32 over the header. At home each message
//! is preceded by its length (u32).

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use md5::{Digest, Md5};

/// The salt of every message key.
const SALT: &[u8] = b"TXdfu$jyZ#TZHsg4";
/// The header: version, seq, random, timestamp, protocol.
const HEADER: usize = 3 + 4 + 4 + 4 + 2;
/// The largest message taken.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// What a message is for. The answers are told apart by their payload, so
/// their numbers are named for whoever reads the frames, not used here.
#[allow(dead_code)]
pub mod protocol {
    pub const HELLO_REQUEST: u16 = 0;
    pub const HELLO_RESPONSE: u16 = 1;
    pub const PING_REQUEST: u16 = 2;
    pub const PING_RESPONSE: u16 = 3;
    /// A request at home, and the robot's answer.
    pub const GENERAL_REQUEST: u16 = 4;
    pub const GENERAL_RESPONSE: u16 = 5;
    /// A request through the cloud, and the robot's answer or push.
    pub const RPC_REQUEST: u16 = 101;
    pub const RPC_RESPONSE: u16 = 102;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub seq: u32,
    pub random: u32,
    pub timestamp: u32,
    pub protocol: u16,
    /// The payload in clear, when there is one.
    pub payload: Option<Vec<u8>>,
}

/// The timestamp's eight hexadecimal digits, in the order the key takes.
pub fn encode_timestamp(ts: u32) -> [u8; 8] {
    let hex = format!("{ts:08x}");
    let h = hex.as_bytes();
    let mut out = [0u8; 8];
    for (o, i) in out.iter_mut().zip([5, 6, 3, 7, 1, 2, 0, 4]) {
        *o = h[i];
    }
    out
}

/// A message's key.
pub fn key(ts: u32, local_key: &str) -> [u8; 16] {
    let mut m = Md5::new();
    m.update(encode_timestamp(ts));
    m.update(local_key.as_bytes());
    m.update(SALT);
    m.finalize().into()
}

pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

pub fn md5_hex(data: &str) -> String {
    md5(data.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn ecb_encrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    for block in out.as_chunks_mut::<16>().0 {
        c.encrypt_block(block.into());
    }
    out
}

fn ecb_decrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("a payload that is not whole AES blocks".into());
    }
    let c = Aes128::new(&(*key).into());
    let mut out = data.to_vec();
    for block in out.as_chunks_mut::<16>().0 {
        c.decrypt_block(block.into());
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || out.len() < pad || !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("a payload that does not open with this key".into());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// The message as it is sent, without the length used at home.
pub fn encode(m: &Message, local_key: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + 64);
    out.extend_from_slice(b"1.0");
    out.extend_from_slice(&m.seq.to_be_bytes());
    out.extend_from_slice(&m.random.to_be_bytes());
    out.extend_from_slice(&m.timestamp.to_be_bytes());
    out.extend_from_slice(&m.protocol.to_be_bytes());
    if let Some(p) = &m.payload {
        let enc = ecb_encrypt(&key(m.timestamp, local_key), p);
        out.extend_from_slice(&(enc.len() as u16).to_be_bytes());
        out.extend_from_slice(&enc);
    }
    let crc = homesm_modkit::https::crc32(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

/// The same, preceded by its length, as at home.
pub fn encode_local(m: &Message, local_key: &str) -> Vec<u8> {
    let body = encode(m, local_key);
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&body);
    out
}

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Reads one message.
pub fn decode(b: &[u8], local_key: &str) -> Result<Message, String> {
    if b.len() < HEADER {
        return Err("a message shorter than its header".into());
    }
    if &b[..3] != b"1.0" {
        return Err(format!(
            "a message of protocol version {:?}",
            String::from_utf8_lossy(&b[..3])
        ));
    }
    let mut m = Message {
        seq: be32(b, 3),
        random: be32(b, 7),
        timestamp: be32(b, 11),
        protocol: u16::from_be_bytes([b[15], b[16]]),
        payload: None,
    };
    let rest = &b[HEADER..];
    // No payload: the header alone, or with its CRC.
    if rest.len() < 2 || rest.len() == 4 && be32(rest, 0) == homesm_modkit::https::crc32(&b[..HEADER]) {
        return Ok(m);
    }
    let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
    if len == 0 {
        return Ok(m);
    }
    if rest.len() < 2 + len + 4 {
        return Err("a message shorter than its payload".into());
    }
    let end = HEADER + 2 + len;
    if be32(b, end) != homesm_modkit::https::crc32(&b[..end]) {
        return Err("a message whose CRC does not match".into());
    }
    m.payload = Some(ecb_decrypt(&key(m.timestamp, local_key), &b[HEADER + 2..end])?);
    Ok(m)
}

/// Messages from a robot at home, each after its length.
#[derive(Debug, Default)]
pub struct Reader {
    buf: Vec<u8>,
}

impl Reader {
    /// Takes `chunk` and gives every message finished, read with the key.
    pub fn push(&mut self, chunk: &[u8], local_key: &str) -> Result<Vec<Message>, String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while self.buf.len() >= 4 {
            let n = be32(&self.buf, 0) as usize;
            if !(HEADER..=MAX_MESSAGE).contains(&n) {
                self.buf.clear();
                return Err(format!("a message of {n} bytes"));
            }
            if self.buf.len() < 4 + n {
                break;
            }
            let m = decode(&self.buf[4..4 + n], local_key);
            self.buf.drain(..4 + n);
            out.push(m?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const KEY: &str = "qWKYcdQWrbm9hPqe";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn the_timestamp_is_reordered() {
        // 0x6790d1a2: digits 6 7 9 0 d 1 a 2 taken as 5 6 3 7 1 2 0 4.
        assert_eq!(&encode_timestamp(0x6790_d1a2), b"1a02796d");
        assert_eq!(&encode_timestamp(1), b"00010000");
    }

    /// The vector `tests/vectors.mjs` makes with Node's own MD5, AES and
    /// CRC-32 from the framing as described.
    #[test]
    fn a_request_is_framed_byte_for_byte() {
        let m = Message {
            seq: 1,
            random: 23456,
            timestamp: 1_800_000_000,
            protocol: protocol::GENERAL_REQUEST,
            payload: Some(
                br#"{"dps":{"101":"{\"id\":12345,\"method\":\"get_status\",\"params\":[]}"},"t":1800000000}"#
                    .to_vec(),
            ),
        };
        let want = hex(include_str!("../tests/vectors/request.hex").trim());
        assert_eq!(encode_local(&m, KEY), want);
        let mut r = Reader::default();
        let got = r.push(&want[..10], KEY).unwrap();
        assert!(got.is_empty());
        let got = r.push(&want[10..], KEY).unwrap();
        assert_eq!(got, vec![m]);
    }

    #[test]
    fn hellos_and_refusals() {
        let hello = Message {
            seq: 1,
            random: 4321,
            timestamp: 1_800_000_000,
            protocol: protocol::HELLO_REQUEST,
            payload: None,
        };
        let b = encode(&hello, KEY);
        assert_eq!(b.len(), HEADER + 4);
        assert_eq!(decode(&b, KEY).unwrap(), hello);
        assert_eq!(decode(&b[..HEADER], KEY).unwrap(), hello, "without the CRC too");
        let mut m = hello.clone();
        m.payload = Some(b"{}".to_vec());
        let mut b = encode(&m, KEY);
        assert!(
            decode(&b, "another-key-0000").is_err(),
            "another key does not open it"
        );
        let n = b.len();
        b[n - 5] ^= 1;
        assert!(decode(&b, KEY).unwrap_err().contains("CRC"));
        assert!(decode(b"2.0abcdefghijklmnop", KEY).is_err());
        let mut r = Reader::default();
        assert!(r.push(&[0, 0, 0, 3, 1, 2, 3], KEY).is_err());
    }

    #[test]
    fn md5_is_rfc_1321s() {
        assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
    }
}
