//! What a radio tells about a device it heard: its address, name, signal and
//! the data of its advertisement. A note from BlueZ carries only what
//! changed, so every field but the address may be missing; an advertisement
//! a Bluetooth proxy passes on carries what that one advertisement held
//! ([`crate::ad`]).

/// At most this many entries of manufacturer or service data are read from
/// one note, and at most this many bytes of each: a legacy advertisement
/// holds 31 bytes, an extended one up to 255.
pub const MAX_ENTRIES: usize = 8;
pub const MAX_BYTES: usize = 255;
/// Names longer than this are cut (the advertisement's own limit is 29 bytes
/// for a legacy advertisement).
pub const MAX_NAME: usize = 64;

/// A device's address as written, most significant byte first.
pub type Addr = [u8; 6];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Advert {
    pub address: Addr,
    pub name: Option<String>,
    pub rssi: Option<i16>,
    /// Manufacturer data by company id, without the id itself.
    pub manufacturer: Option<Vec<(u16, Vec<u8>)>>,
    /// Service data by 16-bit service UUID, without the UUID itself.
    pub service: Option<Vec<(u16, Vec<u8>)>>,
}

impl Advert {
    pub fn manufacturer(&self, company: u16) -> Option<&[u8]> {
        self.manufacturer
            .as_ref()?
            .iter()
            .find(|(c, _)| *c == company)
            .map(|(_, d)| d.as_slice())
    }
    pub fn service(&self, uuid: u16) -> Option<&[u8]> {
        self.service
            .as_ref()?
            .iter()
            .find(|(u, _)| *u == uuid)
            .map(|(_, d)| d.as_slice())
    }
    /// Whether it carries data at all (not only a signal strength).
    pub fn has_data(&self) -> bool {
        self.manufacturer.as_ref().is_some_and(|m| !m.is_empty())
            || self.service.as_ref().is_some_and(|s| !s.is_empty())
    }
}

/// `a4:c1:38:12:34:56`.
pub fn addr_text(a: &Addr) -> String {
    a.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

/// Reads `A4:C1:38:12:34:56` (either case).
pub fn parse_addr(s: &str) -> Option<Addr> {
    let mut out = [0u8; 6];
    let mut parts = s.split(':');
    for b in out.iter_mut() {
        *b = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

/// The address in BlueZ's object path of a device:
/// `/org/bluez/hci0/dev_A4_C1_38_12_34_56`.
pub fn addr_from_path(path: &str) -> Option<Addr> {
    let last = path.rsplit('/').next()?;
    let hex = last.strip_prefix("dev_")?;
    parse_addr(&hex.replace('_', ":"))
}

/// The 16-bit UUID inside a Bluetooth base UUID
/// (`0000fcd2-0000-1000-8000-00805f9b34fb`), or None for another UUID.
pub fn uuid16(s: &str) -> Option<u16> {
    let s = s.to_ascii_lowercase();
    let rest = s.strip_prefix("0000")?;
    let (short, base) = rest.split_at_checked(4)?;
    if base != "-0000-1000-8000-00805f9b34fb" {
        return None;
    }
    u16::from_str_radix(short, 16).ok()
}

/// Hexadecimal text of bytes.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Reads hexadecimal text, ignoring spaces and colons.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !matches!(c, ' ' | ':' | '-')).collect();
    if !clean.len().is_multiple_of(2) {
        return None;
    }
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(clean.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = parse_addr("A4:C1:38:12:34:5f").unwrap();
        assert_eq!(a, [0xa4, 0xc1, 0x38, 0x12, 0x34, 0x5f]);
        assert_eq!(addr_text(&a), "a4:c1:38:12:34:5f");
        assert_eq!(addr_from_path("/org/bluez/hci0/dev_A4_C1_38_12_34_5F"), Some(a));
        assert_eq!(addr_from_path("/org/bluez/hci0"), None);
        assert!(parse_addr("a4:c1:38:12:34").is_none());
        assert!(parse_addr("a4:c1:38:12:34:56:78").is_none());
    }

    #[test]
    fn uuids() {
        assert_eq!(uuid16("0000fcd2-0000-1000-8000-00805f9b34fb"), Some(0xfcd2));
        assert_eq!(uuid16("0000FE95-0000-1000-8000-00805F9B34FB"), Some(0xfe95));
        assert_eq!(uuid16("6e400001-b5a3-f393-e0a9-e50e24dcca9e"), None);
        assert_eq!(unhex("23 1d:39c1"), Some(vec![0x23, 0x1d, 0x39, 0xc1]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(hex(&[1, 0xab]), "01ab");
    }
}
