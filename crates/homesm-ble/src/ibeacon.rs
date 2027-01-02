//! iBeacon tags: manufacturer data of company 0x004C that starts 0x02 0x15,
//! then a UUID, a major and a minor number, and the signal strength the tag
//! is heard with at 1 m. A tag is known by those three numbers, not by its
//! address, which some tags change.

use crate::decode::{Beacon, Decoded};

pub const COMPANY: u16 = 0x004C;

/// Reads an iBeacon advertisement; None for any other data of the company.
pub fn parse(d: &[u8]) -> Option<Decoded> {
    if d.len() != 23 || d[0] != 0x02 || d[1] != 0x15 {
        return None;
    }
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&d[2..18]);
    Some(Decoded {
        model: Some("iBeacon".into()),
        beacon: Some(Beacon {
            uuid,
            major: u16::from_be_bytes([d[18], d[19]]),
            minor: u16::from_be_bytes([d[20], d[21]]),
        }),
        power_1m: Some(d[22] as i8),
        ..Decoded::default()
    })
}

/// A rough distance in metres from the signal strength heard and the one
/// at 1 m, as free space would give it: within a home walls and bodies make
/// it a guess, good for "near" and "far".
pub fn distance(rssi: i16, power_1m: i8) -> Option<f64> {
    if rssi >= 0 || power_1m >= 0 {
        return None;
    }
    let d = 10f64.powf((f64::from(power_1m) - f64::from(rssi)) / 20.0);
    Some(((d * 10.0).round() / 10.0).clamp(0.1, 100.0))
}

/// `e2c56db5-dffb-48d2-b060-d0f5a71096e0`.
pub fn uuid_text(u: &[u8; 16]) -> String {
    let h = crate::adv::hex(u);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The beacon's identity as one text: `<uuid>:<major>:<minor>`.
pub fn key(b: &Beacon) -> String {
    format!("{}:{}:{}", uuid_text(&b.uuid), b.major, b.minor)
}

/// Builds the manufacturer data, for tests and the simulated radio.
pub fn build(b: &Beacon, power_1m: i8) -> Vec<u8> {
    let mut d = vec![0x02, 0x15];
    d.extend_from_slice(&b.uuid);
    d.extend_from_slice(&b.major.to_be_bytes());
    d.extend_from_slice(&b.minor.to_be_bytes());
    d.push(power_1m as u8);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::unhex;

    #[test]
    fn beacon() {
        let d = parse(&unhex("0215 E2C56DB5DFFB48D2B060D0F5A71096E0 0001 0102 C5").unwrap()).unwrap();
        let b = d.beacon.unwrap();
        assert_eq!(b.major, 1);
        assert_eq!(b.minor, 258);
        assert_eq!(d.power_1m, Some(-59));
        assert_eq!(key(&b), "e2c56db5-dffb-48d2-b060-d0f5a71096e0:1:258");
        assert_eq!(
            build(&b, -59),
            unhex("0215E2C56DB5DFFB48D2B060D0F5A71096E000010102C5").unwrap()
        );
        // Apple's other advertisements are not beacons.
        assert!(parse(&unhex("1005031C5A1E3D").unwrap()).is_none());
    }

    #[test]
    fn distances() {
        assert_eq!(distance(-59, -59), Some(1.0));
        assert_eq!(distance(-79, -59), Some(10.0));
        assert_eq!(distance(-40, -59), Some(0.1));
        assert_eq!(distance(-130, -59), Some(100.0));
        assert_eq!(distance(5, -59), None);
    }
}
