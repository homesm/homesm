//! The universal remotes of Broadlink's RM family, by the type code a device
//! gives in its answer to the hello: what it is called, how it frames its
//! requests, whether it has radio, and what it measures. The codes are
//! python-broadlink's table (MIT licence).

use crate::packet::Family;

/// What a remote measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Climate {
    Nothing,
    /// Its own thermometer (RM pro, RM2), read with the state.
    Temperature,
    /// Temperature and humidity from the HTS2 cable sensor, when it is
    /// plugged in (RM4 mini, RM4 pro).
    Cable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub code: u16,
    pub name: &'static str,
    pub family: Family,
    /// Learns and sends 433 and 315 MHz radio.
    pub radio: bool,
    pub climate: Climate,
}

const fn m(code: u16, name: &'static str, family: Family, radio: bool, climate: Climate) -> Model {
    Model {
        code,
        name,
        family,
        radio,
        climate,
    }
}

use Climate::{Cable, Nothing, Temperature};
use Family::{Rm, Rm4};

const MODELS: &[Model] = &[
    // RM mini 3 and the first RM mini.
    m(0x2737, "RM mini 3", Rm, false, Nothing),
    m(0x278f, "RM mini", Rm, false, Nothing),
    m(0x27b7, "RM mini 3", Rm, false, Nothing),
    m(0x27c2, "RM mini 3", Rm, false, Nothing),
    m(0x27c7, "RM mini 3", Rm, false, Nothing),
    m(0x27cc, "RM mini 3", Rm, false, Nothing),
    m(0x27cd, "RM mini 3", Rm, false, Nothing),
    m(0x27d0, "RM mini 3", Rm, false, Nothing),
    m(0x27d1, "RM mini 3", Rm, false, Nothing),
    m(0x27d3, "RM mini 3", Rm, false, Nothing),
    m(0x27dc, "RM mini 3", Rm, false, Nothing),
    m(0x27de, "RM mini 3", Rm, false, Nothing),
    // RM2, RM pro, RM pro+, RM plus, RM home.
    m(0x2712, "RM2", Rm, true, Temperature),
    m(0x272a, "RM pro", Rm, true, Temperature),
    m(0x273d, "RM pro", Rm, true, Temperature),
    m(0x277c, "RM home", Rm, true, Temperature),
    m(0x2783, "RM home", Rm, true, Temperature),
    m(0x2787, "RM pro", Rm, true, Temperature),
    m(0x278b, "RM plus", Rm, true, Temperature),
    m(0x2797, "RM pro+", Rm, true, Temperature),
    m(0x279d, "RM pro+", Rm, true, Temperature),
    m(0x27a1, "RM plus", Rm, true, Temperature),
    m(0x27a6, "RM plus", Rm, true, Temperature),
    m(0x27a9, "RM pro+", Rm, true, Temperature),
    m(0x27c3, "RM pro+", Rm, true, Temperature),
    // RM mini 3 with the newer firmware.
    m(0x5f36, "RM mini 3", Rm4, false, Nothing),
    m(0x6507, "RM mini 3", Rm4, false, Nothing),
    m(0x6508, "RM mini 3", Rm4, false, Nothing),
    // RM4 mini, RM4C mini, RM4 TV mate, RM4S.
    m(0x51da, "RM4 mini", Rm4, false, Cable),
    m(0x5209, "RM4 TV mate", Rm4, false, Cable),
    m(0x520c, "RM4 mini", Rm4, false, Cable),
    m(0x520d, "RM4C mini", Rm4, false, Cable),
    m(0x5211, "RM4C mate", Rm4, false, Cable),
    m(0x5212, "RM4 TV mate", Rm4, false, Cable),
    m(0x5216, "RM4 mini", Rm4, false, Cable),
    m(0x521c, "RM4 mini", Rm4, false, Cable),
    m(0x6070, "RM4C mini", Rm4, false, Cable),
    m(0x610e, "RM4 mini", Rm4, false, Cable),
    m(0x610f, "RM4C mini", Rm4, false, Cable),
    m(0x62bc, "RM4 mini", Rm4, false, Cable),
    m(0x62be, "RM4C mini", Rm4, false, Cable),
    m(0x6364, "RM4S", Rm4, false, Cable),
    m(0x648d, "RM4 mini", Rm4, false, Cable),
    m(0x6539, "RM4C mini", Rm4, false, Cable),
    m(0x653a, "RM4 mini", Rm4, false, Cable),
    // RM4 pro, RM4C pro.
    m(0x520b, "RM4 pro", Rm4, true, Cable),
    m(0x5213, "RM4 pro", Rm4, true, Cable),
    m(0x5218, "RM4C pro", Rm4, true, Cable),
    m(0x6026, "RM4 pro", Rm4, true, Cable),
    m(0x6184, "RM4C pro", Rm4, true, Cable),
    m(0x61a2, "RM4 pro", Rm4, true, Cable),
    m(0x649b, "RM4 pro", Rm4, true, Cable),
    m(0x653c, "RM4 pro", Rm4, true, Cable),
];

/// The remote with this type code, if it is one this module knows.
pub fn find(code: u16) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.code == code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_family_is_known_by_type_code() {
        let pro = find(0x6026).unwrap();
        assert_eq!(
            (pro.name, pro.family, pro.radio, pro.climate),
            ("RM4 pro", Rm4, true, Cable)
        );
        let mini = find(0x2737).unwrap();
        assert_eq!(
            (mini.name, mini.family, mini.radio, mini.climate),
            ("RM mini 3", Rm, false, Nothing)
        );
        assert_eq!(
            find(0x5f36).unwrap().family,
            Rm4,
            "an RM mini 3 on newer firmware"
        );
        assert_eq!(find(0x2712).unwrap().climate, Temperature);
        assert!(find(0x520d).unwrap().name.starts_with("RM4C"));
        // A Broadlink plug answers the hello too, and is not a remote.
        assert!(find(0x7d00).is_none());
        let mut codes: Vec<u16> = MODELS.iter().map(|m| m.code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), MODELS.len(), "each code once");
    }
}
