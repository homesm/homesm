//! Fake Broadlink remotes for the end-to-end tests, written from the
//! protocol as python-broadlink's `protocol.md` describes it (and not from
//! the module's code): the hello and its answer, the checksums, AES-128-CBC
//! with the default key for the sign-in and the session's key after it, the
//! session id, the two families' framing (an RM4's 16-bit length), and the
//! remotes' requests: state, cable sensor, send, learn, check, and for the
//! radio models the sweep, its check, the packet and the cancel. Each fake
//! listens on a UDP port of its own on 127.0.0.1, as a device does on port
//! 80.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

pub const KEY: [u8; 16] = [
    0x09, 0x76, 0x28, 0x34, 0x3f, 0xe9, 0x9e, 0x23, 0x76, 0x5c, 0x15, 0x13, 0xac, 0xcf, 0x8b, 0x02,
];
const IV: [u8; 16] = [
    0x56, 0x2e, 0x17, 0x99, 0x6d, 0x09, 0x3d, 0x28, 0xdd, 0xb3, 0xba, 0x69, 0x5a, 0x2e, 0x6f, 0x58,
];
const MAGIC: [u8; 8] = [0x5a, 0xa5, 0xaa, 0x55, 0x5a, 0xa5, 0xaa, 0x55];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Rm,
    Rm4,
}

pub struct State {
    pub devtype: u16,
    pub mac: [u8; 6],
    pub name: String,
    pub family: Family,
    pub radio: bool,
    pub locked: bool,
    pub firmware: u16,
    /// An RM4's answer to 0x24 (temperature and humidity); an RM pro's
    /// first bytes of its state.
    pub sensors: Vec<u8>,
    key: [u8; 16],
    id: u32,
    /// Checks answered "nothing yet" before a code (or a frequency) is there.
    pub polls: u32,
    pub ir_code: Vec<u8>,
    pub rf_code: Vec<u8>,
    pub frequency_khz: u32,
    learning: Option<u32>,
    sweeping: Option<u32>,
    radio_learning: Option<u32>,
    /// What the packet request (0x1b) carried.
    pub find_frequency: Option<Vec<u8>>,
    /// Codes it was asked to send.
    pub sent: Vec<Vec<u8>>,
    /// The remotes' requests it was asked, in order.
    pub requests: Vec<u32>,
    pub hellos: u32,
    pub heartbeats: u32,
    pub sign_ins: u32,
}

impl State {
    fn new(devtype: u16, mac: [u8; 6], name: &str, family: Family, radio: bool) -> State {
        State {
            devtype,
            mac,
            name: name.into(),
            family,
            radio,
            locked: false,
            firmware: 52,
            sensors: Vec::new(),
            key: [0; 16],
            id: 0,
            polls: 2,
            ir_code: Vec::new(),
            rf_code: Vec::new(),
            frequency_khz: 433_920,
            learning: None,
            sweeping: None,
            radio_learning: None,
            find_frequency: None,
            sent: Vec::new(),
            requests: Vec::new(),
            hellos: 0,
            heartbeats: 0,
            sign_ins: 0,
        }
    }

    /// An RM4 pro with its HTS2 cable sensor at 21.50 °C and 45.30 %.
    pub fn rm4_pro() -> State {
        let mut s = State::new(
            0x6026,
            [0x34, 0xea, 0x34, 0xc4, 0x3f, 0x31],
            "Garage",
            Family::Rm4,
            true,
        );
        s.sensors = vec![21, 50, 45, 30];
        s
    }

    /// An RM mini 3 on its first firmware: infrared only, nothing measured.
    pub fn rm_mini3(mac: [u8; 6], name: &str) -> State {
        State::new(0x2737, mac, name, Family::Rm, false)
    }

    /// It restarted: the session it gave is gone.
    pub fn restart(&mut self) {
        self.id = 0;
        self.key = [0; 16];
    }
}

pub fn checksum(b: &[u8]) -> u16 {
    let mut s: u32 = 0xbeaf;
    for x in b {
        s = (s + u32::from(*x)) & 0xffff;
    }
    s as u16
}

fn encrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let mut out = data.to_vec();
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
    let mut prev = IV;
    for i in (0..out.len()).step_by(16) {
        let mut block = [0u8; 16];
        for j in 0..16 {
            block[j] = out[i + j] ^ prev[j];
        }
        c.encrypt_block((&mut block).into());
        out[i..i + 16].copy_from_slice(&block);
        prev = block;
    }
    out
}

fn decrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = Aes128::new(&(*key).into());
    let mut out = Vec::with_capacity(data.len());
    let mut prev = IV;
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        let this = block;
        c.decrypt_block((&mut block).into());
        for j in 0..16 {
            block[j] ^= prev[j];
        }
        out.extend(block);
        prev = this;
    }
    out
}

/// A code as a device gives it: microseconds times 269/8192 (the
/// protocol's own rule), one byte or 0 and two bytes, and the padding a
/// learned code comes with.
pub fn code(kind: u8, repeat: u8, timings_us: &[u32]) -> Vec<u8> {
    let mut body = Vec::new();
    for t in timings_us {
        let u = (u64::from(*t) * 269 / 8192).max(1) as u16;
        if u > 255 {
            body.push(0);
            body.extend(u.to_be_bytes());
        } else {
            body.push(u as u8);
        }
    }
    let mut out = vec![kind, repeat];
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(body);
    out.extend([0, 0, 0, 0]);
    out
}

/// The timings of an NEC frame, LSB first: the address's two bytes, then
/// the command's.
pub fn nec(address: u16, command: u16) -> Vec<u32> {
    let v = (u32::from(command) << 16) | u32::from(address);
    let mut t = vec![9000, 4500];
    for i in 0..32 {
        t.push(560);
        t.push(if v >> i & 1 == 1 { 1690 } else { 560 });
    }
    t.push(560);
    t
}

/// A code's durations in the protocol's units, as a device reads them.
pub fn units(code: &[u8]) -> Vec<u16> {
    let n = u16::from_le_bytes([code[2], code[3]]) as usize;
    let body = &code[4..4 + n];
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        if body[i] == 0 {
            out.push(u16::from_be_bytes([body[i + 1], body[i + 2]]));
            i += 3;
        } else {
            out.push(u16::from(body[i]));
            i += 1;
        }
    }
    out
}

/// The 32 bits of an NEC code sent, read as a receiver would: a long space
/// is a 1.
pub fn nec_bits(code: &[u8]) -> Option<u32> {
    let u = units(code);
    if u.len() < 67 || !(270..320).contains(&u[0]) || !(130..165).contains(&u[1]) {
        return None;
    }
    let mut v = 0u32;
    for i in 0..32 {
        if u[3 + 2 * i] > 35 {
            v |= 1 << i;
        }
    }
    Some(v)
}

fn answer_hello(s: &State) -> Vec<u8> {
    let mut a = vec![0u8; 0x80];
    a[0x34..0x36].copy_from_slice(&s.devtype.to_le_bytes());
    let mut m = s.mac;
    m.reverse();
    a[0x3a..0x40].copy_from_slice(&m);
    let n = s.name.as_bytes();
    a[0x40..0x40 + n.len()].copy_from_slice(n);
    a[0x7f] = u8::from(s.locked);
    a
}

fn reply(s: &State, command: u16, count: [u8; 2], error: i16, payload: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let mut p = vec![0u8; 0x38];
    p[..8].copy_from_slice(&MAGIC);
    p[0x22..0x24].copy_from_slice(&error.to_le_bytes());
    p[0x24..0x26].copy_from_slice(&s.devtype.to_le_bytes());
    p[0x26..0x28].copy_from_slice(&(command + 900).to_le_bytes());
    p[0x28..0x2a].copy_from_slice(&count);
    let mut m = s.mac;
    m.reverse();
    p[0x2a..0x30].copy_from_slice(&m);
    p[0x30..0x34].copy_from_slice(&s.id.to_le_bytes());
    if error == 0 {
        p[0x34..0x36].copy_from_slice(&checksum(payload).to_le_bytes());
        p.extend(encrypt(key, payload));
    }
    let c = checksum(&p);
    p[0x20..0x22].copy_from_slice(&c.to_le_bytes());
    p
}

fn remote(s: &mut State, request: u32, data: &[u8]) -> Result<Vec<u8>, i16> {
    s.requests.push(request);
    match request {
        0x01 => {
            let mut d = vec![0u8; 0x88];
            let n = s.sensors.len().min(2);
            d[..n].copy_from_slice(&s.sensors[..n]);
            let name = s.name.as_bytes();
            d[0x48..0x48 + name.len()].copy_from_slice(name);
            d[0x87] = u8::from(s.locked);
            Ok(d)
        }
        0x24 if s.family == Family::Rm4 => Ok(s.sensors.clone()),
        0x02 => {
            let n = 4 + u16::from_le_bytes([data[2], data[3]]) as usize;
            s.sent.push(data[..n.min(data.len())].to_vec());
            Ok(Vec::new())
        }
        0x03 => {
            s.learning = Some(s.polls);
            Ok(Vec::new())
        }
        0x04 => {
            if let Some(n) = s.learning {
                if n == 0 {
                    s.learning = None;
                    return Ok(s.ir_code.clone());
                }
                s.learning = Some(n - 1);
            } else if let Some(n) = s.radio_learning {
                if n == 0 {
                    s.radio_learning = None;
                    return Ok(s.rf_code.clone());
                }
                s.radio_learning = Some(n - 1);
            }
            Err(-10)
        }
        0x19 if s.radio => {
            s.sweeping = Some(s.polls);
            Ok(Vec::new())
        }
        0x1a if s.radio => match s.sweeping {
            Some(0) => {
                s.sweeping = None;
                let mut d = vec![1];
                d.extend(s.frequency_khz.to_le_bytes());
                Ok(d)
            }
            Some(n) => {
                s.sweeping = Some(n - 1);
                Ok(vec![0; 5])
            }
            None => Ok(vec![0; 5]),
        },
        0x1b if s.radio => {
            s.find_frequency = Some(data.get(..4).unwrap_or_default().to_vec());
            s.radio_learning = Some(s.polls);
            Ok(Vec::new())
        }
        0x1e if s.radio => {
            s.sweeping = None;
            Ok(Vec::new())
        }
        _ => Err(-4),
    }
}

/// Answers one datagram, or nothing.
fn answer(st: &Mutex<State>, p: &[u8]) -> Option<Vec<u8>> {
    let mut s = st.lock().unwrap();
    if p.len() == 0x30 && p[0x26] == 6 {
        s.hellos += 1;
        return Some(answer_hello(&s));
    }
    if p.len() == 0x30 && p[0x26] == 1 {
        s.heartbeats += 1;
        return None;
    }
    if p.len() < 0x38 || p[..8] != MAGIC {
        return None;
    }
    let nominal = u16::from_le_bytes([p[0x20], p[0x21]]);
    let mut zeroed = p.to_vec();
    zeroed[0x20] = 0;
    zeroed[0x21] = 0;
    assert_eq!(checksum(&zeroed), nominal, "the module's packet checksum");
    assert_eq!(
        u16::from_le_bytes([p[0x24], p[0x25]]),
        s.devtype,
        "the device type"
    );
    let mut m = s.mac;
    m.reverse();
    assert_eq!(p[0x2a..0x30], m, "the MAC address, reversed");
    let count = [p[0x28], p[0x29]];
    assert!(count[1] & 0x80 != 0, "the counter has its high bit set");
    let command = u16::from_le_bytes([p[0x26], p[0x27]]);
    let id = u32::from_le_bytes(p[0x30..0x34].try_into().unwrap());
    match command {
        0x65 => {
            let payload = decrypt(&KEY, &p[0x38..]);
            assert_eq!(checksum(&payload), u16::from_le_bytes([p[0x34], p[0x35]]));
            if s.locked {
                return Some(reply(&s, command, count, -1, &[], &KEY));
            }
            s.sign_ins += 1;
            s.id = 0x1000 + s.sign_ins;
            s.key = [0x40 + s.sign_ins as u8; 16];
            let mut body = s.id.to_le_bytes().to_vec();
            body.extend(s.key);
            Some(reply(&s, command, count, 0, &body, &KEY))
        }
        0x6a => {
            if id == 0 || id != s.id {
                return Some(reply(&s, command, count, -7, &[], &KEY));
            }
            let key = s.key;
            let payload = decrypt(&key, &p[0x38..]);
            assert_eq!(checksum(&payload), u16::from_le_bytes([p[0x34], p[0x35]]));
            if payload[0] == 0x68 && payload[1..6] == [0; 5] {
                let mut d = vec![0x68, 0, 0, 0];
                d.extend(s.firmware.to_le_bytes());
                return Some(reply(&s, command, count, 0, &d, &key));
            }
            let (request, data) = match s.family {
                Family::Rm => (
                    u32::from_le_bytes(payload[..4].try_into().unwrap()),
                    payload[4..].to_vec(),
                ),
                Family::Rm4 => {
                    let n = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                    (
                        u32::from_le_bytes(payload[2..6].try_into().unwrap()),
                        payload[6..n + 2].to_vec(),
                    )
                }
            };
            match remote(&mut s, request, &data) {
                Ok(d) => {
                    let mut out = Vec::new();
                    if s.family == Family::Rm4 {
                        out.extend(((d.len() + 4) as u16).to_le_bytes());
                    }
                    out.extend(request.to_le_bytes());
                    out.extend(d);
                    Some(reply(&s, command, count, 0, &out, &key))
                }
                Err(e) => Some(reply(&s, command, count, e, &[], &key)),
            }
        }
        _ => None,
    }
}

/// Serves a fake remote on `socket` until the task is aborted.
pub fn serve(socket: UdpSocket, state: Arc<Mutex<State>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                continue;
            };
            if let Some(a) = answer(&state, &buf[..n]) {
                let _ = socket.send_to(&a, from).await;
            }
        }
    })
}

/// A UDP socket on a free port of 127.0.0.1, and where it is.
pub async fn port() -> (UdpSocket, SocketAddr) {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let a = s.local_addr().unwrap();
    (s, a)
}
