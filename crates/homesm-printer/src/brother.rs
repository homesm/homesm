//! Brother's own values over SNMP, in its enterprise tree
//! (1.3.6.1.4.1.2435): its counters and its maintenance values. Each is
//! one OCTET STRING of records, ended by 0xFF; a record is a code (one
//! byte), a byte that is 1, the value's length (one byte) and the value.
//! A value of four bytes is a count, or a remaining life in hundredths of
//! a percent; older models give two bytes, what is left and the most there
//! is (`a1 01 02 04 14`: 4 of 20).
//!
//! The codes, from the `brother` library (Apache-2.0) and the recorded
//! answers of its tests: counters `00` all pages, `01` black and white,
//! `02` colour, `06` through the duplex unit; maintenance `41` the drum's
//! life, `80`, `79`, `7a`, `7b` the black, cyan, magenta and yellow drums',
//! `69` the belt unit's, `6a` the fuser's, `6b` the laser unit's, `6d`
//! and `6c` the paper feeding kits' (tray 1 and the multi-purpose tray).

/// Brother's enterprise number, under 1.3.6.1.4.1.
pub const ENTERPRISE: &[u32] = &[1, 3, 6, 1, 4, 1, 2435];
/// The counters and the maintenance values.
pub const COUNTERS: &[u32] = &[1, 3, 6, 1, 4, 1, 2435, 2, 3, 9, 4, 2, 1, 5, 5, 10, 0];
pub const MAINTENANCE: &[u32] = &[1, 3, 6, 1, 4, 1, 2435, 2, 3, 9, 4, 2, 1, 5, 5, 8, 0];

/// Records kept from one value, at most.
pub const MAX_RECORDS: usize = 64;

/// The total pages printed.
const PAGES: u8 = 0x00;

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub code: u8,
    pub value: Vec<u8>,
}

impl Record {
    /// The value as a number, from its big-endian bytes.
    pub fn number(&self) -> Option<u64> {
        if self.value.is_empty() || self.value.len() > 8 {
            return None;
        }
        Some(self.value.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b)))
    }

    /// A remaining life in percent, rounded: four bytes in hundredths of a
    /// percent, or two as what is left of the most there is. Other lengths
    /// say nothing this module can read as a share.
    pub fn percent(&self) -> Option<u8> {
        let share = match self.value.as_slice() {
            [_, _, _, _] => {
                let v = self.number()?;
                (v <= 10_000).then(|| (v + 50) / 100)?
            }
            [left, most] if *most > 0 && left <= most => {
                (u64::from(*left) * 100 + u64::from(*most) / 2) / u64::from(*most)
            }
            _ => return None,
        };
        u8::try_from(share).ok()
    }
}

/// The records in one value.
pub fn records(b: &[u8]) -> Vec<Record> {
    let mut out = Vec::new();
    let mut rest = b;
    while let [code, _, len, tail @ ..] = rest {
        if *code == 0xFF || out.len() >= MAX_RECORDS {
            break;
        }
        let n = usize::from(*len);
        let Some(value) = tail.get(..n) else { break };
        out.push(Record {
            code: *code,
            value: value.to_vec(),
        });
        rest = tail.get(n..).unwrap_or_default();
    }
    out
}

pub fn find(records: &[Record], code: u8) -> Option<&Record> {
    records.iter().find(|r| r.code == code)
}

/// The total pages printed, from the counters.
pub fn pages(counters: &[Record]) -> Option<u64> {
    find(counters, PAGES)?.number()
}

/// A unit whose remaining life the maintenance values give.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Unit {
    pub code: u8,
    /// Its part.
    pub part: &'static str,
    /// Its name, as Brother's own pages name it.
    pub name: &'static str,
    /// Its kind, in the words of the Printer MIB's supply types where it
    /// has one.
    pub kind: &'static str,
}

/// The units, in the order they are described.
pub const UNITS: &[Unit] = &[
    Unit {
        code: 0x41,
        part: "drum",
        name: "Drum Unit",
        kind: "opc",
    },
    Unit {
        code: 0x80,
        part: "drum_black",
        name: "Black Drum Unit",
        kind: "opc",
    },
    Unit {
        code: 0x79,
        part: "drum_cyan",
        name: "Cyan Drum Unit",
        kind: "opc",
    },
    Unit {
        code: 0x7a,
        part: "drum_magenta",
        name: "Magenta Drum Unit",
        kind: "opc",
    },
    Unit {
        code: 0x7b,
        part: "drum_yellow",
        name: "Yellow Drum Unit",
        kind: "opc",
    },
    Unit {
        code: 0x69,
        part: "belt",
        name: "Belt Unit",
        kind: "transfer-unit",
    },
    Unit {
        code: 0x6a,
        part: "fuser",
        name: "Fuser Unit",
        kind: "fuser",
    },
    Unit {
        code: 0x6b,
        part: "laser",
        name: "Laser Unit",
        kind: "laser-unit",
    },
    Unit {
        code: 0x6d,
        part: "pf_kit_1",
        name: "Paper Feeding Kit 1",
        kind: "paper-feed-kit",
    },
    Unit {
        code: 0x6c,
        part: "pf_kit_mp",
        name: "Paper Feeding Kit MP",
        kind: "paper-feed-kit",
    },
];

/// The units the maintenance values give a remaining life for, with it.
pub fn units(maintenance: &[Record]) -> Vec<(Unit, u8)> {
    UNITS
        .iter()
        .filter_map(|u| Some((*u, find(maintenance, u.code)?.percent()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value as the printer sends it: the records the `brother`
    /// library's recorded answers list, joined, and the closing 0xFF.
    fn value(records: &[&str]) -> Vec<u8> {
        let mut s: String = records.concat();
        s.push_str("ff");
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn get(u: &[(Unit, u8)], part: &str) -> Option<u8> {
        u.iter().find(|(x, _)| x.part == part).map(|(_, p)| *p)
    }

    /// HL-L2340DW (`hl-l2340dw.json`). Home Assistant's test data for the
    /// same printer has the same numbers: 986 pages, the drum at 92 %.
    #[test]
    fn a_mono_laser() {
        let counters = records(&value(&["000104000003da"]));
        assert_eq!(pages(&counters), Some(986));
        let m = records(&value(&[
            "63010400000001",
            "110104000003da",
            "410104000023f0",
            "31010400000001",
            "6f010400001d4c",
            "81010400000050",
            "8601040000000a",
        ]));
        assert_eq!(m.len(), 7);
        // The drum's page count, the black toner's share (hundredths).
        assert_eq!(find(&m, 0x11).and_then(Record::number), Some(986));
        assert_eq!(find(&m, 0x6f).and_then(Record::percent), Some(75));
        let u = units(&m);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].0.name, "Drum Unit");
        assert_eq!(get(&u, "drum"), Some(92));
    }

    /// DCP-L3550CDW (`dcp-l3550cdw.json`): four drums, the belt, the fuser
    /// and the first paper feeding kit; black and white, colour and duplex
    /// pages. Home Assistant's test data: 709, 902, 538 pages; drums 92 %,
    /// belt and fuser 97 %, the kit 98 %.
    #[test]
    fn a_colour_laser() {
        let c = records(&value(&[
            "0001040000064b",
            "02010400000386",
            "010104000002c5",
            "0601040000021a",
            "080104000000ed",
            "0701040000012d",
        ]));
        assert_eq!(pages(&c), Some(1611));
        assert_eq!(find(&c, 0x01).and_then(Record::number), Some(709));
        assert_eq!(find(&c, 0x02).and_then(Record::number), Some(902));
        assert_eq!(find(&c, 0x06).and_then(Record::number), Some(538));
        let m = records(&value(&[
            "76010400000001",
            "790104000023f0",
            "7301040000064b",
            "77010400000001",
            "7a0104000023f0",
            "7401040000064b",
            "78010400000001",
            "7b0104000023f0",
            "7501040000064b",
            "7f010400000001",
            "800104000023f0",
            "7e01040000064b",
            "68010400000001",
            "55010400000001",
            "32010400000001",
            "700104000003e8",
            "8201040000000a",
            "33010400000002",
            "71010400000320",
            "8301040000000a",
            "34010400000002",
            "720104000000c8",
            "8401040000000a",
            "31010400000001",
            "6f010400000a28",
            "8101040000001e",
            "690104000025e4",
            "35010400000001",
            "6d010400002648",
            "54010400000001",
            "6a0104000025e4",
        ]));
        assert_eq!(m.len(), 31);
        let u = units(&m);
        let parts: Vec<&str> = u.iter().map(|(x, _)| x.part).collect();
        assert_eq!(
            parts,
            vec![
                "drum_black",
                "drum_cyan",
                "drum_magenta",
                "drum_yellow",
                "belt",
                "fuser",
                "pf_kit_1"
            ]
        );
        assert_eq!(get(&u, "drum_black"), Some(92));
        assert_eq!(get(&u, "drum_yellow"), Some(92));
        assert_eq!(get(&u, "belt"), Some(97));
        assert_eq!(get(&u, "fuser"), Some(97));
        assert_eq!(get(&u, "pf_kit_1"), Some(98));
        // The toners' shares: cyan 10 %, magenta 8 %, yellow 2 %.
        assert_eq!(find(&m, 0x70).and_then(Record::percent), Some(10));
        assert_eq!(find(&m, 0x71).and_then(Record::percent), Some(8));
        assert_eq!(find(&m, 0x72).and_then(Record::percent), Some(2));
    }

    /// MFC-5490CN (`mfc-5490cn.json`), an older inkjet: two-byte values,
    /// what is left of 20; no counters, no units.
    #[test]
    fn an_older_model_gives_two_bytes() {
        let m = records(&value(&["a101020414", "a201020c14", "a301020614", "a401020b14"]));
        assert_eq!(m.len(), 4);
        assert_eq!(find(&m, 0xa1).and_then(Record::percent), Some(20));
        assert_eq!(find(&m, 0xa2).and_then(Record::percent), Some(60));
        assert_eq!(find(&m, 0xa4).and_then(Record::percent), Some(55));
        assert!(units(&m).is_empty());
        assert_eq!(pages(&records(&value(&[]))), None);
    }

    /// HL-5350DN (`hl-5350dn.json`): records with values of one byte,
    /// which say nothing as a share; its drum gets no unit.
    #[test]
    fn values_of_one_byte_are_no_share() {
        let m = records(&value(&[
            "110104000061a8",
            "31010101410101",
            "03630101035401",
            "01016601010135",
            "01010136010101",
            "62010101",
        ]));
        let codes: Vec<u8> = m.iter().map(|r| r.code).collect();
        assert_eq!(codes, vec![0x11, 0x31, 0x41, 0x63, 0x54, 0x66, 0x35, 0x36, 0x62]);
        assert_eq!(find(&m, 0x11).and_then(Record::number), Some(25_000));
        assert_eq!(find(&m, 0x41).map(|r| r.value.clone()), Some(vec![3]));
        assert!(units(&m).is_empty());
    }

    #[test]
    fn bad_values_are_cut_short() {
        // A record longer than what is left ends the list.
        assert_eq!(records(&[0x41, 0x01, 0x04, 0x00, 0x23]), vec![]);
        assert_eq!(records(&[0xff, 0x41, 0x01, 0x01, 0x05]), vec![]);
        let many: Vec<u8> = (0..200).flat_map(|_| [0x11, 0x01, 0x01, 0x05]).collect();
        assert_eq!(records(&many).len(), MAX_RECORDS);
        // A share above 100 % or of nothing is none.
        let r = |v: &[u8]| Record {
            code: 0x41,
            value: v.to_vec(),
        };
        assert_eq!(r(&[0, 0, 0x27, 0x11]).percent(), None);
        assert_eq!(r(&[0, 0, 0x27, 0x10]).percent(), Some(100));
        assert_eq!(r(&[3, 0]).percent(), None);
        assert_eq!(r(&[0x15, 0x14]).percent(), None);
    }
}
