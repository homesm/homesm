//! Broadlink's local protocol on the wire: UDP datagrams to port 80 of a
//! device.
//!
//! - **The hello** (a 48-byte packet, command 6 at 0x26) asks who is there;
//!   sent to the broadcast address it finds every device, sent to one
//!   address it asks that one. A device answers with its type code, its
//!   hardware address (MAC), the name it was given in Broadlink's app and
//!   whether it is locked there.
//! - **A command packet:** a 56-byte header (a fixed magic, the checksum of
//!   the whole packet, the device's type, the command, a packet counter, the
//!   device's MAC, the session id and the checksum of the plain payload),
//!   then the payload encrypted with AES-128 in CBC mode, padded with zeros
//!   to whole blocks. Every packet starts again from the same IV.
//! - **Authentication** (command 0x65) is encrypted with Broadlink's
//!   well-known default key; the answer gives the session's id and key, which
//!   every later command (0x6a) uses.
//! - **Checksums:** the bytes added up from 0xbeaf, in 16 bits.
//!
//! The universal remotes put their own request inside a command's payload
//! (`rm_payload`): a 32-bit request code and its data, and in the RM4 family
//! a 16-bit length before them.

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};

/// Broadlink's default key and IV, the same in every device.
pub const KEY: [u8; 16] = [
    0x09, 0x76, 0x28, 0x34, 0x3f, 0xe9, 0x9e, 0x23, 0x76, 0x5c, 0x15, 0x13, 0xac, 0xcf, 0x8b, 0x02,
];
pub const IV: [u8; 16] = [
    0x56, 0x2e, 0x17, 0x99, 0x6d, 0x09, 0x3d, 0x28, 0xdd, 0xb3, 0xba, 0x69, 0x5a, 0x2e, 0x6f, 0x58,
];
const MAGIC: [u8; 8] = [0x5a, 0xa5, 0xaa, 0x55, 0x5a, 0xa5, 0xaa, 0x55];
/// A command packet's header; the encrypted payload follows it.
pub const HEADER: usize = 0x38;
/// A hello and a heartbeat are this long.
pub const SHORT: usize = 0x30;

/// The command of a packet (at 0x26).
pub const HELLO: u8 = 0x06;
pub const HEARTBEAT: u8 = 0x01;
pub const AUTH: u16 = 0x65;
pub const CONTROL: u16 = 0x6a;

/// The universal remotes' requests, inside a control packet's payload.
pub mod rm {
    /// RM mini 3, RM pro, RM2: the device's state; an RM pro's first two
    /// bytes are its temperature.
    pub const STATUS: u32 = 0x01;
    pub const SEND: u32 = 0x02;
    pub const LEARN: u32 = 0x03;
    /// What was learned (error -10 or -5 while nothing is).
    pub const CHECK: u32 = 0x04;
    /// Radio: listen across the bands for a held button.
    pub const SWEEP: u32 = 0x19;
    /// Radio: whether the sweep found a frequency, and which.
    pub const CHECK_FREQUENCY: u32 = 0x1a;
    /// Radio: learn the packet on the frequency found.
    pub const FIND_PACKET: u32 = 0x1b;
    pub const CANCEL_SWEEP: u32 = 0x1e;
    /// RM4 family: the cable sensor's temperature and humidity.
    pub const SENSORS: u32 = 0x24;
}

/// How a remote frames its requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// RM mini 3 (older firmware), RM pro, RM pro+, RM2: the request code,
    /// then its data.
    Rm,
    /// RM4 mini, RM4 pro, RM4C, RM mini 3 (newer firmware): a 16-bit length
    /// first.
    Rm4,
}

/// The bytes added up from 0xbeaf, in 16 bits.
pub fn checksum(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xbeafu16, |s, b| s.wrapping_add(u16::from(*b)))
}

fn cipher(key: &[u8; 16]) -> Aes128 {
    Aes128::new(&(*key).into())
}

/// AES-128-CBC from Broadlink's IV, the data padded with zeros to whole
/// blocks (none for empty data).
pub fn encrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = cipher(key);
    let mut out = data.to_vec();
    out.resize(data.len().div_ceil(16) * 16, 0);
    let mut prev = IV;
    for block in out.as_chunks_mut::<16>().0 {
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        c.encrypt_block(block.into());
        prev = *block;
    }
    out
}

/// Decrypts AES-128-CBC from Broadlink's IV; the padding stays.
pub fn decrypt(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if !data.len().is_multiple_of(16) {
        return None;
    }
    let c = cipher(key);
    let mut out = data.to_vec();
    let mut prev = IV;
    for block in out.as_chunks_mut::<16>().0 {
        let this = *block;
        c.decrypt_block(block.into());
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        prev = this;
    }
    Some(out)
}

/// The hello: the time (UTC, as the offset says 0 hours) and command 6.
/// The address and port it names are left 0, so that a device answers to
/// where the packet came from.
pub fn hello(now_ms: i64) -> [u8; SHORT] {
    let mut p = [0u8; SHORT];
    let c = homesm_base::time::Civil::from_ms(now_ms, 0);
    let days = homesm_base::time::days_from_civil(c.year, c.month, c.day);
    // Monday is 1, Sunday 7.
    let weekday = match homesm_base::time::weekday(days) {
        0 => 7,
        d => d,
    };
    p[0x0c..0x0e].copy_from_slice(&(c.year.clamp(0, 9999) as u16).to_le_bytes());
    p[0x0e] = c.minute as u8;
    p[0x0f] = c.hour as u8;
    p[0x10] = c.year.rem_euclid(100) as u8;
    p[0x11] = weekday as u8;
    p[0x12] = c.day as u8;
    p[0x13] = c.month as u8;
    p[0x26] = HELLO;
    let s = checksum(&p);
    p[0x20..0x22].copy_from_slice(&s.to_le_bytes());
    p
}

/// The heartbeat a device's firmware wants every two minutes when it
/// cannot reach Broadlink's cloud; it is not answered.
pub fn heartbeat() -> [u8; SHORT] {
    let mut p = [0u8; SHORT];
    p[0x26] = HEARTBEAT;
    p
}

/// What a device says in answer to the hello.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub devtype: u16,
    pub mac: [u8; 6],
    /// The name it was given in Broadlink's app, at most 60 characters.
    pub name: String,
    /// Locked in Broadlink's app ("Lock device").
    pub locked: bool,
}

/// Reads an answer to the hello.
pub fn parse_hello(a: &[u8]) -> Option<Hello> {
    let devtype = u16::from_le_bytes([*a.get(0x34)?, *a.get(0x35)?]);
    let mut mac = [0u8; 6];
    mac.copy_from_slice(a.get(0x3a..0x40)?);
    mac.reverse();
    if mac == [0; 6] {
        return None;
    }
    let raw = a.get(0x40..a.len().min(0x7f)).unwrap_or_default();
    let raw = raw.split(|b| *b == 0).next().unwrap_or_default();
    let name: String = String::from_utf8_lossy(raw).trim().chars().take(60).collect();
    Some(Hello {
        devtype,
        mac,
        name,
        locked: a.get(0x7f).is_some_and(|b| *b != 0),
    })
}

/// A command packet.
#[allow(clippy::too_many_arguments)]
pub fn request(
    devtype: u16,
    command: u16,
    count: u16,
    mac: &[u8; 6],
    id: u32,
    key: &[u8; 16],
    payload: &[u8],
) -> Vec<u8> {
    let mut p = vec![0u8; HEADER];
    p[..8].copy_from_slice(&MAGIC);
    p[0x24..0x26].copy_from_slice(&devtype.to_le_bytes());
    p[0x26..0x28].copy_from_slice(&command.to_le_bytes());
    p[0x28..0x2a].copy_from_slice(&count.to_le_bytes());
    let mut m = *mac;
    m.reverse();
    p[0x2a..0x30].copy_from_slice(&m);
    p[0x30..0x34].copy_from_slice(&id.to_le_bytes());
    p[0x34..0x36].copy_from_slice(&checksum(payload).to_le_bytes());
    p.extend(encrypt(key, payload));
    let s = checksum(&p);
    p[0x20..0x22].copy_from_slice(&s.to_le_bytes());
    p
}

/// Why an answer is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Shorter than a header.
    Short,
    /// Its checksum is wrong.
    Checksum,
    /// The encrypted part is not whole blocks.
    Blocks,
    /// The device refused, with its error code.
    Device(i16),
}

/// Reads an answer to a command packet: its checksum, its error code, and
/// its payload decrypted with `key` (with the padding).
pub fn parse_answer(a: &[u8], key: &[u8; 16]) -> Result<Vec<u8>, Fault> {
    if a.len() < SHORT {
        return Err(Fault::Short);
    }
    let nominal = u16::from_le_bytes([a[0x20], a[0x21]]);
    let real = checksum(a)
        .wrapping_sub(u16::from(a[0x20]))
        .wrapping_sub(u16::from(a[0x21]));
    if nominal != real {
        return Err(Fault::Checksum);
    }
    let error = i16::from_le_bytes([a[0x22], a[0x23]]);
    if error != 0 {
        return Err(Fault::Device(error));
    }
    decrypt(key, a.get(HEADER..).unwrap_or_default()).ok_or(Fault::Blocks)
}

/// A session: the id and the key the device gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub id: u32,
    pub key: [u8; 16],
}

/// The authentication's payload: an identifier of this client and its name.
pub fn auth_payload() -> [u8; 0x50] {
    let mut p = [0u8; 0x50];
    p[0x04..0x14].copy_from_slice(&[b'1'; 16]);
    p[0x1e] = 0x01;
    p[0x2d] = 0x01;
    p[0x30..0x36].copy_from_slice(b"homesm");
    p
}

/// Reads the authentication's answer (decrypted with the default key).
pub fn parse_auth(payload: &[u8]) -> Option<Session> {
    let id = u32::from_le_bytes(payload.get(..4)?.try_into().ok()?);
    let key: [u8; 16] = payload.get(4..20)?.try_into().ok()?;
    Some(Session { id, key })
}

/// The request for the firmware's version, outside the remotes' framing.
pub const FIRMWARE: [u8; 1] = [0x68];

/// The firmware's version from its answer.
pub fn parse_firmware(payload: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes([*payload.get(4)?, *payload.get(5)?]))
}

/// A remote's request inside a control packet.
pub fn rm_payload(f: Family, command: u32, data: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(data.len() + 6);
    if f == Family::Rm4 {
        let n = (data.len() + 4).min(usize::from(u16::MAX)) as u16;
        p.extend(n.to_le_bytes());
    }
    p.extend(command.to_le_bytes());
    p.extend(data);
    p
}

/// The data of a remote's answer: after the request code, and in the RM4
/// family within the length it gives.
pub fn rm_data(f: Family, payload: &[u8]) -> Option<&[u8]> {
    match f {
        Family::Rm => payload.get(4..),
        Family::Rm4 => {
            let n = usize::from(u16::from_le_bytes([*payload.first()?, *payload.get(1)?]));
            if n < 4 {
                return None;
            }
            payload.get(6..(n + 2).min(payload.len()))
        }
    }
}

/// A device's error code in words.
pub fn error_text(code: i16) -> String {
    match code {
        -1 => "it refused the sign-in (locked in the Broadlink app)".into(),
        -2 => "it ended the session".into(),
        -3 => "it says it is offline".into(),
        -4 => "it does not know the request".into(),
        -5 => "its storage is full".into(),
        -6 => "it found the request malformed".into(),
        -7 => "the session's key expired".into(),
        -8 => "it could not send".into(),
        -9 => "it could not write".into(),
        -10 => "it could not read".into(),
        c => format!("it answered with error {c}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_start_at_beaf() {
        assert_eq!(checksum(&[]), 0xbeaf);
        let mut p = [0u8; SHORT];
        p[0x26] = 6;
        assert_eq!(checksum(&p), 0xbeb5);
        // It wraps in 16 bits.
        assert_eq!(checksum(&[0xff; 0x200]), (0xbeafu32 + 0xff * 0x200) as u16);
    }

    /// The vector was made with Node.js's own AES-128-CBC (OpenSSL),
    /// Broadlink's key and IV, and the bytes 0 to 31.
    #[test]
    fn aes_cbc_matches_another_implementation() {
        let plain: Vec<u8> = (0..32).collect();
        let want = "6652475b5619177997b8941ecc2fbf7a7b1c95d35d6519397297d41d0a82eb11";
        let got: String = encrypt(&KEY, &plain).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
        assert_eq!(decrypt(&KEY, &encrypt(&KEY, &plain)).unwrap(), plain);
        // Padded with zeros to whole blocks; nothing for nothing.
        let e = encrypt(&KEY, &[1, 2, 3]);
        assert_eq!(e.len(), 16);
        assert_eq!(decrypt(&KEY, &e).unwrap()[..4], [1, 2, 3, 0]);
        assert!(encrypt(&KEY, &[]).is_empty());
        assert!(decrypt(&KEY, &[0; 15]).is_none());
    }

    #[test]
    fn the_hello_and_its_answer() {
        // 2026-11-10 21:35 UTC, a Tuesday.
        let p = hello(1_794_346_500_000);
        assert_eq!(p[0x26], 6);
        assert_eq!(u16::from_le_bytes([p[0x0c], p[0x0d]]), 2026);
        assert_eq!(
            (p[0x0e], p[0x0f], p[0x10], p[0x11], p[0x12], p[0x13]),
            (35, 21, 26, 2, 10, 11)
        );
        let sum = u16::from_le_bytes([p[0x20], p[0x21]]);
        let mut zeroed = p;
        zeroed[0x20] = 0;
        zeroed[0x21] = 0;
        assert_eq!(checksum(&zeroed), sum);

        let mut a = vec![0u8; 0x80];
        a[0x34..0x36].copy_from_slice(&0x6026u16.to_le_bytes());
        a[0x3a..0x40].copy_from_slice(&[0x31, 0x3f, 0xc4, 0x34, 0xea, 0x34]);
        a[0x40..0x48].copy_from_slice(b"Garage\0x");
        a[0x7f] = 1;
        let h = parse_hello(&a).unwrap();
        assert_eq!(h.devtype, 0x6026);
        assert_eq!(h.mac, [0x34, 0xea, 0x34, 0xc4, 0x3f, 0x31]);
        assert_eq!(h.name, "Garage");
        assert!(h.locked);
        assert!(parse_hello(&a[..0x3f]).is_none());
        a[0x7f] = 0;
        assert!(!parse_hello(&a).unwrap().locked);
        assert!(parse_hello(&[0u8; 0x80]).is_none(), "no MAC");
    }

    #[test]
    fn a_command_and_its_answer() {
        let mac = [0x34, 0xea, 0x34, 0xc4, 0x3f, 0x31];
        let payload = auth_payload();
        let p = request(0x6026, AUTH, 0x8001, &mac, 0, &KEY, &payload);
        assert_eq!(p.len(), HEADER + 0x50);
        assert_eq!(p[..8], MAGIC);
        assert_eq!(u16::from_le_bytes([p[0x24], p[0x25]]), 0x6026);
        assert_eq!(u16::from_le_bytes([p[0x26], p[0x27]]), 0x65);
        assert_eq!(u16::from_le_bytes([p[0x28], p[0x29]]), 0x8001);
        assert_eq!(p[0x2a..0x30], [0x31, 0x3f, 0xc4, 0x34, 0xea, 0x34]);
        assert_eq!(u16::from_le_bytes([p[0x34], p[0x35]]), checksum(&payload));
        assert_eq!(decrypt(&KEY, &p[HEADER..]).unwrap(), payload);
        assert_eq!(&payload[0x30..0x36], b"homesm");
        // Its own checksum checks, as a device would read it.
        assert_eq!(parse_answer(&p, &KEY).unwrap(), payload);

        // The device's answer: the session.
        let mut body = vec![0u8; 32];
        body[..4].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        body[4..20].copy_from_slice(&[7; 16]);
        let a = request(0x6026, 0x3e9, 0x8001, &mac, 0, &KEY, &body);
        let s = parse_auth(&parse_answer(&a, &KEY).unwrap()).unwrap();
        assert_eq!(s.id, 0x0102_0304);
        assert_eq!(s.key, [7; 16]);

        // Damaged, or refused.
        let mut bad = a.clone();
        bad[0x40] ^= 1;
        assert_eq!(parse_answer(&bad, &KEY), Err(Fault::Checksum));
        assert_eq!(parse_answer(&a[..20], &KEY), Err(Fault::Short));
        let mut refused = vec![0u8; HEADER];
        refused[0x22..0x24].copy_from_slice(&(-7i16).to_le_bytes());
        let s = checksum(&refused);
        refused[0x20..0x22].copy_from_slice(&s.to_le_bytes());
        assert_eq!(parse_answer(&refused, &KEY), Err(Fault::Device(-7)));
        assert!(error_text(-7).contains("expired"));
    }

    #[test]
    fn the_two_families_frame_their_requests() {
        assert_eq!(rm_payload(Family::Rm, rm::LEARN, &[]), [3, 0, 0, 0]);
        assert_eq!(rm_payload(Family::Rm4, rm::LEARN, &[]), [4, 0, 3, 0, 0, 0]);
        assert_eq!(
            rm_payload(Family::Rm4, rm::SEND, &[0x26, 0, 1, 0, 9]),
            [9, 0, 2, 0, 0, 0, 0x26, 0, 1, 0, 9]
        );
        // Answers: after the code; in the RM4 family within its length,
        // whatever padding follows.
        let mut a = vec![4, 0, 0, 0, 0xd2, 0x04];
        a.resize(16, 0);
        assert_eq!(rm_data(Family::Rm, &a).unwrap()[..2], [0xd2, 0x04]);
        let mut b = vec![8, 0, 0x24, 0, 0, 0, 21, 50, 45, 30];
        b.resize(16, 0);
        assert_eq!(rm_data(Family::Rm4, &b).unwrap(), [21, 50, 45, 30]);
        assert!(rm_data(Family::Rm4, &[2, 0, 0, 0]).is_none());
        assert_eq!(rm_data(Family::Rm4, &[0x40, 0, 4, 0, 0, 0, 1]).unwrap(), [1]);
        assert_eq!(parse_firmware(&[0x68, 0, 0, 0, 52, 0]), Some(52));
    }
}
