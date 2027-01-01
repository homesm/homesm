//! A small Modbus TCP client of this module's own: holding registers
//! (function code 3) and input registers (4), one request at a time on one
//! connection per address, with the pause a device needs after the
//! connection opens and between two requests; and the values in them, 16
//! and 32 bits, signed and unsigned, in either word order, 32-bit floats,
//! text, and scale factors.
//!
//! `homesm-described` has a Modbus client too; it is private to that
//! module and reads values its descriptions name, so this one stands on its
//! own and that module stays as it is.

use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;

pub const HOLDING: u8 = 3;
pub const INPUT: u8 = 4;
/// The most registers one request reads, as Modbus allows.
pub const MAX_COUNT: u16 = 125;

/// The pause a device needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// After the connection opens, before the first request.
    pub settle: Duration,
    /// Between the end of one answer and the next request.
    pub gap: Duration,
    /// One request's answer at most.
    pub timeout: Duration,
}

impl Pace {
    pub const fn new(settle_ms: u64, gap_ms: u64, timeout_ms: u64) -> Pace {
        Pace {
            settle: Duration::from_millis(settle_ms),
            gap: Duration::from_millis(gap_ms),
            timeout: Duration::from_millis(timeout_ms),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The device answered with an exception code.
    Exception(u8),
    /// The connection failed, or the answer was not Modbus TCP.
    Link(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Exception(code) => {
                let what = match code {
                    1 => "it does not know this request",
                    2 => "it has no such register",
                    3 => "the request's values are not allowed",
                    4 => "the device failed",
                    5 | 6 => "the device is busy",
                    10 => "the gateway has no path to the device",
                    11 => "the device behind the gateway did not answer: is its Modbus unit id right?",
                    _ => "an unknown exception",
                };
                write!(f, "the device refused a read: {what} (exception {code})")
            }
            Error::Link(e) => f.write_str(e),
        }
    }
}

/// The request's MBAP header and PDU, as sent over TCP.
pub fn frame(transaction: u16, unit: u8, code: u8, address: u16, count: u16) -> Vec<u8> {
    let mut f = Vec::with_capacity(12);
    f.extend_from_slice(&transaction.to_be_bytes());
    f.extend_from_slice(&[0, 0, 0, 6, unit, code]);
    f.extend_from_slice(&address.to_be_bytes());
    f.extend_from_slice(&count.to_be_bytes());
    f
}

/// The registers of a read's answer PDU.
pub fn answer(code: u8, count: u16, pdu: &[u8]) -> Result<Vec<u16>, Error> {
    match pdu.first() {
        Some(c) if *c == code => {}
        Some(c) if *c == code | 0x80 => return Err(Error::Exception(pdu.get(1).copied().unwrap_or(0))),
        _ => return Err(Error::Link("its answer does not match the request".into())),
    }
    let n = count as usize * 2;
    if pdu.get(1).map(|b| *b as usize) != Some(n) || pdu.len() != n + 2 {
        return Err(Error::Link("its answer has the wrong length".into()));
    }
    Ok(pdu[2..]
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect())
}

/// One address's connection.
pub struct Client {
    host: String,
    port: u16,
    pace: Pace,
    stream: Option<TcpStream>,
    transaction: u16,
    /// When the last answer came, for the gap before the next request.
    last: Option<Instant>,
}

impl Client {
    pub fn new(host: impl Into<String>, port: u16, pace: Pace) -> Client {
        Client {
            host: host.into(),
            port,
            pace,
            stream: None,
            transaction: 0,
            last: None,
        }
    }

    /// `host:port`.
    pub fn authority(&self) -> String {
        homesm_modkit::local::Target::plain(self.host.clone(), self.port).authority()
    }

    /// Reads `count` registers from `address` of `unit`'s table `code`.
    pub async fn read(&mut self, unit: u8, code: u8, address: u16, count: u16) -> Result<Vec<u16>, Error> {
        let at = self.authority();
        if self.stream.is_none() {
            let s = tokio::time::timeout(
                homesm_modkit::local::CONNECT,
                TcpStream::connect((self.host.as_str(), self.port)),
            )
            .await
            .map_err(|_| Error::Link(format!("{at} did not answer")))?
            .map_err(|e| {
                tracing::debug!("{at}: {e}");
                Error::Link(format!("nothing answers at {at}"))
            })?;
            let _ = s.set_nodelay(true);
            self.stream = Some(s);
            tokio::time::sleep(self.pace.settle).await;
            self.last = None;
        }
        if let Some(last) = self.last {
            tokio::time::sleep_until(last + self.pace.gap).await;
        }
        self.transaction = self.transaction.wrapping_add(1);
        let tid = self.transaction;
        let req = frame(tid, unit, code, address, count);
        let Some(s) = self.stream.as_mut() else {
            return Err(Error::Link(format!("no connection to {at}")));
        };
        let result = tokio::time::timeout(self.pace.timeout, async {
            let io = |e: std::io::Error| {
                tracing::debug!("{at}: {e}");
                Error::Link(format!("{at} closed the connection"))
            };
            s.write_all(&req).await.map_err(io)?;
            loop {
                let mut head = [0u8; 7];
                s.read_exact(&mut head).await.map_err(io)?;
                let len = u16::from_be_bytes([head[4], head[5]]) as usize;
                if !(2..=254).contains(&len) || head[2..4] != [0, 0] {
                    return Err(Error::Link(format!("{at} does not speak Modbus TCP")));
                }
                let mut pdu = vec![0u8; len - 1];
                s.read_exact(&mut pdu).await.map_err(io)?;
                // The answer to an earlier request that timed out is passed over.
                if u16::from_be_bytes([head[0], head[1]]) == tid {
                    return Ok(pdu);
                }
            }
        })
        .await;
        self.last = Some(Instant::now());
        match result {
            Ok(Ok(pdu)) => answer(code, count, &pdu),
            Ok(Err(e)) => {
                self.stream = None;
                Err(e)
            }
            Err(_) => {
                self.stream = None;
                Err(Error::Link(format!(
                    "{at} did not answer within {} s",
                    self.pace.timeout.as_secs().max(1)
                )))
            }
        }
    }

    /// Reads `count` registers in requests of at most [`MAX_COUNT`], each
    /// asked again in place as [`Client::read_patient`] does (`pause` the
    /// first wait).
    pub async fn read_all(
        &mut self,
        unit: u8,
        code: u8,
        address: u16,
        count: u16,
        pause: Duration,
    ) -> Result<Vec<u16>, Error> {
        if u32::from(address) + u32::from(count) > 0x1_0000 {
            return Err(Error::Link(format!(
                "{count} registers from {address} would run past the last register"
            )));
        }
        let mut out = Vec::with_capacity(count as usize);
        let mut at = address;
        let mut left = count;
        while left > 0 {
            let n = left.min(MAX_COUNT);
            out.extend(self.read_patient(unit, code, at, n, pause).await?);
            left -= n;
            if left > 0 {
                at = at
                    .checked_add(n)
                    .ok_or_else(|| Error::Link("past the last register".into()))?;
            }
        }
        Ok(out)
    }
}

/// Whether an exception passes: the device failed (4), or is busy (5, 6).
pub fn transient(e: &Error) -> bool {
    matches!(e, Error::Exception(4..=6))
}

/// How many times, and after what pauses, a read the device answered with
/// a passing exception is asked again in place: 1 s, then 2 s, then 4 s
/// (`pause` is the first).
pub const RETRIES: u32 = 3;

impl Client {
    /// Reads, asking again in place after a pause when the device answers
    /// that it failed or is busy, at most [`RETRIES`] times.
    pub async fn read_patient(
        &mut self,
        unit: u8,
        code: u8,
        address: u16,
        count: u16,
        pause: Duration,
    ) -> Result<Vec<u16>, Error> {
        let mut wait = pause;
        let mut tries = 0;
        loop {
            match self.read(unit, code, address, count).await {
                Err(e) if transient(&e) && tries < RETRIES => {
                    tries += 1;
                    tracing::debug!(
                        "{}: unit {unit}: {e}; asked again in {} ms",
                        self.authority(),
                        wait.as_millis()
                    );
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                }
                other => return other,
            }
        }
    }
}

/// Which word of a 32-bit value comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// The high word first (SunSpec, Huawei).
    High,
    /// The low word first (Sungrow).
    Low,
}

/// Registers read from `start` on, read by their own addresses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    pub start: u16,
    pub regs: Vec<u16>,
}

impl Block {
    pub fn new(start: u16, regs: Vec<u16>) -> Block {
        Block { start, regs }
    }

    pub fn u16(&self, address: u16) -> Option<u16> {
        let i = address.checked_sub(self.start)? as usize;
        self.regs.get(i).copied()
    }

    pub fn i16(&self, address: u16) -> Option<i16> {
        self.u16(address).map(|w| w as i16)
    }

    pub fn u32(&self, address: u16, order: Order) -> Option<u32> {
        let a = self.u16(address)?;
        let b = self.u16(address.checked_add(1)?)?;
        let (hi, lo) = match order {
            Order::High => (a, b),
            Order::Low => (b, a),
        };
        Some((u32::from(hi) << 16) | u32::from(lo))
    }

    pub fn i32(&self, address: u16, order: Order) -> Option<i32> {
        self.u32(address, order).map(|v| v as i32)
    }

    /// A 32-bit float, none when it is not a number.
    pub fn f32(&self, address: u16, order: Order) -> Option<f64> {
        let f = f32::from_bits(self.u32(address, order)?);
        // Through its shortest text, so that 230.1 stays 230.1.
        f.is_finite().then(|| f.to_string().parse::<f64>().ok()).flatten()
    }

    /// Text, two letters a register, high byte first, up to its first zero
    /// byte, spaces trimmed.
    pub fn text(&self, address: u16, count: u16) -> String {
        let mut bytes = Vec::new();
        for a in address..address.saturating_add(count) {
            let Some(w) = self.u16(a) else { break };
            bytes.extend_from_slice(&w.to_be_bytes());
        }
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end])
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .chars()
            .take(60)
            .collect()
    }
}

/// A value times ten to the power of its scale factor.
pub fn scaled(value: f64, sf: i16) -> f64 {
    let v = value * 10f64.powi(i32::from(sf));
    // Rounded to the scale's own digits, so that 2.3 × 10 is 23.
    if sf < 0 {
        let p = 10f64.powi(-i32::from(sf));
        (v * p).round() / p
    } else {
        v
    }
}

#[cfg(test)]
pub mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A register image written as words from an address on, for tests.
    pub fn image(start: u16, words: &[u16]) -> Block {
        Block::new(start, words.to_vec())
    }

    /// Text as registers, two letters each, padded with zeros to `count`.
    pub fn words(text: &str, count: usize) -> Vec<u16> {
        let mut b = text.as_bytes().to_vec();
        b.resize(count * 2, 0);
        b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()
    }

    #[test]
    fn requests_and_answers_are_framed_as_modbus_tcp() {
        assert_eq!(
            frame(0x0102, 1, HOLDING, 40000, 2),
            [1, 2, 0, 0, 0, 6, 1, 3, 0x9C, 0x40, 0, 2]
        );
        assert_eq!(answer(4, 2, &[4, 4, 0, 1, 0xFF, 0xFE]).unwrap(), [1, 0xFFFE]);
        assert_eq!(answer(3, 1, &[0x83, 2]), Err(Error::Exception(2)));
        assert!(matches!(answer(3, 2, &[3, 2, 0, 1]), Err(Error::Link(_))));
        assert!(Error::Exception(11).to_string().contains("unit id"));
    }

    /// A read that would run past the last register is refused before it
    /// is sent, and no address wraps to register 0.
    #[tokio::test(flavor = "current_thread")]
    async fn a_read_never_runs_past_the_last_register() {
        // Nothing listens on port 9 here: a request sent would fail otherwise.
        let mut c = Client::new("127.0.0.1", 9, Pace::new(0, 0, 100));
        let e = c
            .read_all(1, HOLDING, 65530, 10, Duration::from_millis(1))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("past the last register"), "{e}");
        assert!(transient(&Error::Exception(6)) && transient(&Error::Exception(4)));
        assert!(!transient(&Error::Exception(2)) && !transient(&Error::Exception(11)));
    }

    #[test]
    fn values_are_read_in_either_word_order() {
        let b = image(100, &[0x0001, 0x0002, 0xFFFF, 0xFFFE, 0x4366, 0x199A]);
        assert_eq!(b.u32(100, Order::High), Some(0x0001_0002));
        assert_eq!(b.u32(100, Order::Low), Some(0x0002_0001));
        assert_eq!(b.i32(102, Order::High), Some(-2));
        assert_eq!(b.i32(102, Order::Low), Some(-65537));
        assert_eq!(b.i16(103), Some(-2));
        assert_eq!(b.u16(99), None);
        assert_eq!(b.u32(105, Order::High), None);
        assert_eq!(b.f32(104, Order::High), Some(230.1));
        let t = image(0, &words("Fronius", 8));
        assert_eq!(t.text(0, 8), "Fronius");
        assert_eq!(scaled(2401.0, -1), 240.1);
        assert_eq!(scaled(23.0, 1), 230.0);
        assert_eq!(scaled(5.0, 0), 5.0);
    }
}
