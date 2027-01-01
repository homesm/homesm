//! Raw advertisement data, as an ESPHome Bluetooth proxy passes it on: the
//! AD structures of one advertisement or one scan response, each a length
//! byte, a type byte and its data (the Bluetooth Core Specification's
//! advertising data format; the types are from its Assigned Numbers). A
//! proxy's raw form holds at most 62 bytes; a scan response comes as an
//! advertisement of its own, with the same address.

use crate::adv::{Addr, Advert, MAX_BYTES, MAX_ENTRIES, MAX_NAME};

/// The AD types read: the shortened and the complete local name, service
/// data with a 16-bit UUID, manufacturer data.
const SHORT_NAME: u8 = 0x08;
const COMPLETE_NAME: u8 = 0x09;
const SERVICE_DATA_16: u8 = 0x16;
const MANUFACTURER: u8 = 0xFF;

/// An address as a proxy sends it, the 48 bits in a number, written most
/// significant byte first.
pub fn addr_from_u64(a: u64) -> Addr {
    let b = a.to_be_bytes();
    [b[2], b[3], b[4], b[5], b[6], b[7]]
}

/// Reads the AD structures of one advertisement or scan response. A
/// structure of length 0 ends the data (what follows is padding); one that
/// is longer than what is left ends the reading, and what was read before
/// it is kept. At most [`MAX_ENTRIES`] entries of manufacturer and of
/// service data are kept, each of at most [`MAX_BYTES`] bytes.
pub fn parse(address: Addr, rssi: Option<i16>, data: &[u8]) -> Advert {
    let mut out = Advert {
        address,
        rssi,
        ..Advert::default()
    };
    let mut manufacturer: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut service: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut rest = data;
    while let Some((&len, tail)) = rest.split_first() {
        let len = usize::from(len);
        if len == 0 {
            break;
        }
        let Some(field) = tail.get(..len) else {
            break;
        };
        rest = &tail[len..];
        let Some((&kind, body)) = field.split_first() else {
            break;
        };
        let id_and_data = || {
            let (id, d) = body.split_at_checked(2)?;
            let d: Vec<u8> = d.iter().take(MAX_BYTES).copied().collect();
            Some((u16::from_le_bytes([id[0], id[1]]), d))
        };
        match kind {
            COMPLETE_NAME | SHORT_NAME if kind == COMPLETE_NAME || out.name.is_none() => {
                let text = String::from_utf8_lossy(body);
                let text = text.trim_end_matches('\0');
                if !text.is_empty() {
                    out.name = Some(text.chars().take(MAX_NAME).collect());
                }
            }
            SERVICE_DATA_16 if service.len() < MAX_ENTRIES => service.extend(id_and_data()),
            MANUFACTURER if manufacturer.len() < MAX_ENTRIES => manufacturer.extend(id_and_data()),
            _ => {}
        }
    }
    out.manufacturer = (!manufacturer.is_empty()).then_some(manufacturer);
    out.service = (!service.is_empty()).then_some(service);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::unhex;
    use crate::decode::{Hint, Measure, decode};

    const ADDR: Addr = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA5];

    #[test]
    fn addresses_from_numbers() {
        assert_eq!(addr_from_u64(0x5448_E68F_80A5), ADDR);
        assert_eq!(addr_from_u64(0xFFFF_0000_0000_0001), [0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn bthomes_example_advertisement() {
        // bthome.io's example: flags, the name "DIY-sensor", and service data
        // 0xFCD2 with 25.00 °C and 50.55 %.
        let raw = unhex("020106 0B094449592D73656E736F72 0A16D2FC4002C40903BF13").unwrap();
        let a = parse(ADDR, Some(-61), &raw);
        assert_eq!(a.name.as_deref(), Some("DIY-sensor"));
        assert_eq!(a.rssi, Some(-61));
        assert_eq!(a.service(0xFCD2), Some(&unhex("4002C40903BF13").unwrap()[..]));
        assert!(a.manufacturer.is_none());
        let d = decode(&a, Hint::default()).unwrap().result.unwrap();
        assert_eq!(
            d.measures,
            vec![(1, Measure::Temperature(25.0)), (1, Measure::Humidity(50.55))]
        );
    }

    #[test]
    fn manufacturer_data_and_names() {
        // An iBeacon: flags, then Apple's manufacturer data.
        let raw = unhex("0201061AFF4C000215E2C56DB5DFFB48D2B060D0F5A71096E000010102C5").unwrap();
        let a = parse(ADDR, None, &raw);
        assert_eq!(a.manufacturer(0x004C).map(<[u8]>::len), Some(23));
        assert!(a.name.is_none() && a.service.is_none());
        // A scan response with a shortened name, then the complete one,
        // padded with zeros, then padding.
        let raw = unhex("05084756483509094756483530373500 0000").unwrap();
        assert_eq!(parse(ADDR, None, &raw).name.as_deref(), Some("GVH5075"));
    }

    #[test]
    fn what_cannot_be_read() {
        // A structure longer than what is left: what came before is kept.
        let raw = unhex("0A16D2FC4002C40903BF13 09FF0102").unwrap();
        let a = parse(ADDR, None, &raw);
        assert!(a.service(0xFCD2).is_some() && a.manufacturer.is_none());
        // Too short for an id, empty, a lone length byte.
        assert!(!parse(ADDR, None, &unhex("02FF01").unwrap()).has_data());
        assert!(!parse(ADDR, None, &[]).has_data());
        assert!(!parse(ADDR, None, &[0x05]).has_data());
        // At most MAX_ENTRIES of one kind.
        let many: Vec<u8> = (0..12u8).flat_map(|i| [0x04, 0xFF, i, 0x00, 0xAA]).collect();
        let a = parse(ADDR, None, &many);
        assert_eq!(a.manufacturer.unwrap().len(), MAX_ENTRIES);
    }
}
