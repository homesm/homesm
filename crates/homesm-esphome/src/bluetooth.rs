//! The messages of ESPHome's Bluetooth proxy, with the numbers of its
//! `api.proto`: a client subscribes to the Bluetooth LE advertisements the
//! proxy hears, raw (several in one message) or each already taken apart,
//! and may ask the proxy to scan actively or passively. A proxy says what
//! it can in `DeviceInfoResponse` (`bluetooth_proxy_feature_flags`). Active
//! connections to devices are not used.

use crate::proto::{DecodeError, Reader, Writer};

/// What a proxy can, in `bluetooth_proxy_feature_flags`.
pub mod feature {
    pub const PASSIVE_SCAN: u32 = 1 << 0;
    pub const ACTIVE_CONNECTIONS: u32 = 1 << 1;
    pub const RAW_ADVERTISEMENTS: u32 = 1 << 5;
    /// It reports its scanner's state and mode, and takes a mode.
    pub const STATE_AND_MODE: u32 = 1 << 6;
}

/// The subscription's flag for raw advertisements.
const SUBSCRIBE_RAW: u64 = 1;

/// Raw advertisements read from one message, at most: ESPHome sends a
/// batch of 16 at most (`BLUETOOTH_PROXY_ADVERTISEMENT_BATCH_SIZE`; the
/// SMHUB's proxy the same).
pub const MAX_BATCH: usize = 64;
/// The longest raw advertisement data: an advertisement and a scan
/// response of 31 bytes each.
pub const MAX_RAW: usize = 62;
/// Entries of service or manufacturer data read from one decoded
/// advertisement, at most.
pub const MAX_ENTRIES: usize = 8;

/// `SubscribeBluetoothLEAdvertisementsRequest`: raw, or each advertisement
/// taken apart (the older form, for a proxy without raw advertisements).
pub fn subscribe_request(raw: bool) -> Vec<u8> {
    Writer::new()
        .uint(1, if raw { SUBSCRIBE_RAW } else { 0 })
        .finish()
}

/// The scanner's mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Passive,
    Active,
}

impl Mode {
    fn of(v: u32) -> Mode {
        if v == 1 { Mode::Active } else { Mode::Passive }
    }
}

/// `BluetoothScannerSetModeRequest`.
pub fn set_mode_request(mode: Mode) -> Vec<u8> {
    Writer::new()
        .uint(1, if mode == Mode::Active { 1 } else { 0 })
        .finish()
}

/// The scanner's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScannerState {
    Idle,
    Starting,
    Running,
    Failed,
    Stopping,
    Stopped,
    Other(u32),
}

/// `BluetoothScannerStateResponse`: the state, the mode now, and the mode
/// the proxy's own configuration gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scanner {
    pub state: ScannerState,
    pub mode: Mode,
    pub configured: Mode,
}

impl Scanner {
    pub fn decode(buf: &[u8]) -> Result<Scanner, DecodeError> {
        let (mut state, mut mode, mut configured) = (0, 0, 0);
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => state = v.u32(),
                2 => mode = v.u32(),
                3 => configured = v.u32(),
                _ => {}
            }
        }
        Ok(Scanner {
            state: match state {
                0 => ScannerState::Idle,
                1 => ScannerState::Starting,
                2 => ScannerState::Running,
                3 => ScannerState::Failed,
                4 => ScannerState::Stopping,
                5 => ScannerState::Stopped,
                n => ScannerState::Other(n),
            },
            mode: Mode::of(mode),
            configured: Mode::of(configured),
        })
    }
}

/// `sint32`, zigzag-encoded.
fn zigzag(v: u64) -> i32 {
    let v = v as u32;
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

/// One advertisement of a `BluetoothLERawAdvertisementsResponse`: the
/// device's address (48 bits), the signal strength in dBm, the address
/// type, and the advertisement's AD structures as they were on the air.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw<'a> {
    pub address: u64,
    pub rssi: i32,
    pub address_type: u32,
    pub data: &'a [u8],
}

impl<'a> Raw<'a> {
    fn decode(buf: &'a [u8]) -> Result<Raw<'a>, DecodeError> {
        let mut m = Raw {
            address: 0,
            rssi: 0,
            address_type: 0,
            data: &[],
        };
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => m.address = v.u64(),
                2 => m.rssi = zigzag(v.u64()),
                3 => m.address_type = v.u32(),
                4 => m.data = v.bytes().get(..MAX_RAW).unwrap_or(v.bytes()),
                _ => {}
            }
        }
        Ok(m)
    }
}

/// The advertisements of a `BluetoothLERawAdvertisementsResponse`, at most
/// [`MAX_BATCH`]; the data is borrowed from the message.
pub fn raw_advertisements(buf: &[u8]) -> Result<Vec<Raw<'_>>, DecodeError> {
    let mut out = Vec::new();
    let mut r = Reader::new(buf);
    while let Some((f, v)) = r.next_field()? {
        if f == 1 && out.len() < MAX_BATCH {
            out.push(Raw::decode(v.bytes())?);
        }
    }
    Ok(out)
}

/// A `BluetoothLEAdvertisementResponse`, the older form: one advertisement
/// taken apart by the proxy. Service data comes by UUID as text (`0xFCD2`,
/// or a whole 128-bit UUID), manufacturer data by the company id as
/// hexadecimal text (`0x004C`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decoded<'a> {
    pub address: u64,
    pub name: &'a [u8],
    pub rssi: i32,
    pub service_data: Vec<(&'a [u8], &'a [u8])>,
    pub manufacturer_data: Vec<(&'a [u8], &'a [u8])>,
}

/// `BluetoothServiceData`: its UUID and its data (field 3, since API 1.7).
fn service_data(buf: &[u8]) -> Result<(&[u8], &[u8]), DecodeError> {
    let (mut uuid, mut data): (&[u8], &[u8]) = (&[], &[]);
    let mut r = Reader::new(buf);
    while let Some((f, v)) = r.next_field()? {
        match f {
            1 => uuid = v.bytes(),
            3 => data = v.bytes(),
            _ => {}
        }
    }
    Ok((uuid, data))
}

impl<'a> Decoded<'a> {
    pub fn decode(buf: &'a [u8]) -> Result<Decoded<'a>, DecodeError> {
        let mut m = Decoded::default();
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => m.address = v.u64(),
                2 => m.name = v.bytes(),
                3 => m.rssi = zigzag(v.u64()),
                5 if m.service_data.len() < MAX_ENTRIES => m.service_data.push(service_data(v.bytes())?),
                6 if m.manufacturer_data.len() < MAX_ENTRIES => {
                    m.manufacturer_data.push(service_data(v.bytes())?)
                }
                _ => {}
            }
        }
        Ok(m)
    }
}

/// A 16-bit id written as ESPHome writes it: `0xFCD2`, `FCD2`, or a whole
/// UUID on Bluetooth's base (`0000fcd2-0000-1000-8000-00805f9b34fb`).
pub fn short_id(text: &[u8]) -> Option<u16> {
    let s = std::str::from_utf8(text).ok()?.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("0000")
        && let Some((short, base)) = rest.split_at_checked(4)
        && base == "-0000-1000-8000-00805f9b34fb"
    {
        return u16::from_str_radix(short, 16).ok();
    }
    let hex = s.strip_prefix("0x").unwrap_or(&s);
    if hex.is_empty() || hex.len() > 4 {
        return None;
    }
    u16::from_str_radix(hex, 16).ok()
}

/// For the fake proxy in the tests: a `BluetoothLERawAdvertisementsResponse`.
#[cfg(any(test, feature = "fake"))]
pub fn raw_advertisements_message(advs: &[(u64, i32, &[u8])]) -> Vec<u8> {
    let mut w = Writer::new();
    for (address, rssi, data) in advs {
        let zz = ((*rssi << 1) ^ (*rssi >> 31)) as u32;
        let one = Writer::new()
            .uint(1, *address)
            .uint(2, u64::from(zz))
            .uint(3, 1)
            .bytes(4, data)
            .finish();
        w = w.bytes(1, &one);
    }
    w.finish()
}

/// For the fake proxy in the tests: a `BluetoothScannerStateResponse`.
#[cfg(any(test, feature = "fake"))]
pub fn scanner_message(state: u32, mode: Mode, configured: Mode) -> Vec<u8> {
    let n = |m: Mode| if m == Mode::Active { 1 } else { 0 };
    Writer::new()
        .uint(1, u64::from(state))
        .uint(2, n(mode))
        .uint(3, n(configured))
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests() {
        assert_eq!(subscribe_request(true), [0x08, 0x01]);
        assert_eq!(subscribe_request(false), Vec::<u8>::new());
        assert_eq!(set_mode_request(Mode::Active), [0x08, 0x01]);
        assert_eq!(set_mode_request(Mode::Passive), Vec::<u8>::new());
    }

    #[test]
    fn raw_batches() {
        let a: &[u8] = &[0x02, 0x01, 0x06];
        let msg = raw_advertisements_message(&[(0x5448_E68F_80A5, -61, a), (1, -100, &[])]);
        let got = raw_advertisements(&msg).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].address, 0x5448_E68F_80A5);
        assert_eq!(got[0].rssi, -61);
        assert_eq!(got[0].address_type, 1);
        assert_eq!(got[0].data, a);
        assert_eq!(got[1].rssi, -100);
        assert!(got[1].data.is_empty());
        // By hand: address 1, rssi −1 (zigzag 1), data AA.
        let one = [0x08, 0x01, 0x10, 0x01, 0x22, 0x01, 0xAA];
        let mut msg = vec![0x0A, one.len() as u8];
        msg.extend_from_slice(&one);
        let got = raw_advertisements(&msg).unwrap();
        assert_eq!((got[0].address, got[0].rssi, got[0].data), (1, -1, &[0xAA][..]));
        // At most MAX_BATCH; a broken one is an error.
        let many: Vec<(u64, i32, &[u8])> = (0..100).map(|i| (i, -50, a)).collect();
        assert_eq!(
            raw_advertisements(&raw_advertisements_message(&many))
                .unwrap()
                .len(),
            MAX_BATCH
        );
        assert!(raw_advertisements(&[0x0A, 0x05, 0x08]).is_err());
    }

    #[test]
    fn the_scanner() {
        let s = Scanner::decode(&scanner_message(2, Mode::Passive, Mode::Active)).unwrap();
        assert_eq!(s.state, ScannerState::Running);
        assert_eq!((s.mode, s.configured), (Mode::Passive, Mode::Active));
        assert_eq!(
            Scanner::decode(&[0x08, 0x09]).unwrap().state,
            ScannerState::Other(9)
        );
    }

    #[test]
    fn the_older_form() {
        let sd = Writer::new().string(1, "0xFCD2").bytes(3, &[0x40, 0x01]).finish();
        let md = Writer::new().string(1, "0x004C").bytes(3, &[0x02, 0x15]).finish();
        let msg = Writer::new()
            .uint(1, 0xA4C1_3812_3456)
            .bytes(2, b"ATC_123456")
            .uint(3, 121) // −61
            .string(4, "0xFCD2")
            .bytes(5, &sd)
            .bytes(6, &md)
            .uint(7, 0)
            .finish();
        let d = Decoded::decode(&msg).unwrap();
        assert_eq!(d.address, 0xA4C1_3812_3456);
        assert_eq!(d.name, b"ATC_123456");
        assert_eq!(d.rssi, -61);
        assert_eq!(d.service_data, vec![(&b"0xFCD2"[..], &[0x40, 0x01][..])]);
        assert_eq!(d.manufacturer_data, vec![(&b"0x004C"[..], &[0x02, 0x15][..])]);
        assert_eq!(short_id(b"0xFCD2"), Some(0xFCD2));
        assert_eq!(short_id(b"004c"), Some(0x004C));
        assert_eq!(short_id(b"0000fe95-0000-1000-8000-00805f9b34fb"), Some(0xFE95));
        assert_eq!(short_id(b"6e400001-b5a3-f393-e0a9-e50e24dcca9e"), None);
        assert_eq!(short_id(b"0x"), None);
    }
}
