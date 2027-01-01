//! What the module reads over SNMP, and what it becomes: the page count
//! (the Printer MIB's `prtMarkerLifeCount`, RFC 3805, or a Brother's own
//! counter), and the replaceable units IPP does not list (the Printer
//! MIB's `prtMarkerSuppliesTable`, and a Brother's maintenance values for
//! its drum, belt, fuser, laser unit and paper feeding kits).
//!
//! A read asks for `sysObjectID` first, over SNMPv2c and then over SNMPv1,
//! once per session: what answers is kept for the next reads, and a
//! printer whose `sysObjectID` is under Brother's enterprise number is
//! asked for Brother's values too. Then the Printer MIB's columns are
//! walked side by side.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use homesm_base::Data;

use crate::api::{self, MAIN, Profile, Read, Supply, Unit};
use crate::brother::{self, Record};
use crate::snmp::{Value, Version};
use crate::snmp_client::{self, Agent};

/// SNMPv2-MIB's `sysObjectID.0`.
pub const SYS_OBJECT_ID: &[u32] = &[1, 3, 6, 1, 2, 1, 1, 2, 0];
/// The Printer MIB's marker table: `prtMarkerCounterUnit`, `prtMarkerLifeCount`.
const COUNTER_UNIT: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 10, 2, 1, 3];
const LIFE_COUNT: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 10, 2, 1, 4];
/// The supplies table: `prtMarkerSuppliesClass`, `-Type`, `-Description`,
/// `-MaxCapacity`, `-Level`.
const SUPPLY_CLASS: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 4];
const SUPPLY_TYPE: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 5];
const SUPPLY_DESCRIPTION: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 6];
const SUPPLY_MAX: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 8];
const SUPPLY_LEVEL: &[u32] = &[1, 3, 6, 1, 2, 1, 43, 11, 1, 1, 9];

/// `prtMarkerCounterUnit`: impressions and sheets count pages.
const IMPRESSIONS: i64 = 7;
const SHEETS: i64 = 8;
/// `prtMarkerSuppliesClass`: a container that fills up.
const RECEPTACLE: i64 = 4;
/// `prtMarkerSuppliesLevel`: some is left, the agent cannot tell how much.
const SOME_LEFT: i64 = -3;

/// Values kept from one walk, at most.
pub const MAX_VALUES: usize = 128;
/// One read in all.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// A unit read over SNMP is low at or below this share: the Printer MIB
/// gives no low mark.
pub const LOW: u8 = 10;
/// After this many reads in a row without an answer, a printer is not
/// asked over SNMP until `Options::retry` has passed.
pub const MISSES: u32 = 3;
/// How long a printer that does not answer SNMP is left alone.
pub const RETRY: Duration = Duration::from_secs(60 * 60);

/// How the module asks over SNMP.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// The agents' port: 161, another in tests.
    pub port: u16,
    pub retry: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            port: snmp_client::PORT,
            retry: RETRY,
        }
    }
}

/// Where a printer answers SNMP.
#[derive(Debug, Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub community: String,
}

impl Target {
    /// The printer at `authority` (its IPP address), with `community` or
    /// `public`.
    pub fn new(authority: &str, community: Option<&str>, o: Options) -> Target {
        Target {
            host: snmp_client::host_of(authority).to_owned(),
            port: o.port,
            community: community.unwrap_or(snmp_client::COMMUNITY).to_owned(),
        }
    }
}

/// What a read learnt about the agent, kept for the next ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Session {
    pub version: Version,
    pub brother: bool,
}

/// One row of the supplies table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// `prtMarkerSuppliesIndex`.
    pub index: u32,
    pub class: Option<i64>,
    pub kind: Option<i64>,
    pub name: String,
    pub max: Option<i64>,
    pub level: Option<i64>,
}

/// One read's answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    /// The first marker's `prtMarkerLifeCount` and `prtMarkerCounterUnit`.
    pub life_count: Option<u64>,
    pub counter_unit: Option<i64>,
    pub supplies: Vec<Row>,
    /// A Brother's counters and maintenance values.
    pub counters: Vec<Record>,
    pub maintenance: Vec<Record>,
}

/// Reads a printer over SNMP: with what an earlier read learnt, or
/// learning it.
pub async fn read(t: &Target, session: Option<Session>) -> io::Result<(Session, Answer)> {
    tokio::time::timeout(TIMEOUT, read_all(t, session))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the SNMP read took too long"))?
}

async fn hello(agent: &mut Agent) -> io::Result<Session> {
    let mut last = None;
    for version in [Version::V2c, Version::V1] {
        agent.version = version;
        match agent.get(&[SYS_OBJECT_ID]).await {
            Ok(v) => {
                let brother = v
                    .first()
                    .and_then(Value::oid)
                    .is_some_and(|o| o.starts_with(brother::ENTERPRISE));
                return Ok(Session { version, brother });
            }
            Err(e) if snmp_client::unanswered(&e) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no answer over SNMP")))
}

async fn read_all(t: &Target, session: Option<Session>) -> io::Result<(Session, Answer)> {
    let mut agent = Agent::open(&t.host, t.port, &t.community, Version::V2c).await?;
    let session = match session {
        Some(s) => {
            agent.version = s.version;
            s
        }
        None => hello(&mut agent).await?,
    };
    let mut a = Answer::default();
    if session.brother {
        let v = agent.get(&[brother::COUNTERS, brother::MAINTENANCE]).await?;
        let records = |i: usize| {
            v.get(i)
                .and_then(Value::bytes)
                .map(brother::records)
                .unwrap_or_default()
        };
        a.counters = records(0);
        a.maintenance = records(1);
    }
    let columns = [
        COUNTER_UNIT,
        LIFE_COUNT,
        SUPPLY_CLASS,
        SUPPLY_TYPE,
        SUPPLY_DESCRIPTION,
        SUPPLY_MAX,
        SUPPLY_LEVEL,
    ];
    let walked = agent.walk(&columns, MAX_VALUES).await?;
    let first = |i: usize| walked.get(i).and_then(|c| c.first()).and_then(|(_, v)| v.int());
    a.counter_unit = first(0);
    a.life_count = first(1).and_then(|n| u64::try_from(n).ok());
    a.supplies = rows(&columns[2..], walked.get(2..).unwrap_or_default());
    Ok((session, a))
}

/// A description in the printer's own words: UTF-8, else Latin-1.
fn text(v: &Value) -> String {
    let b = v.bytes().unwrap_or_default();
    let s = match std::str::from_utf8(b) {
        Ok(s) => s.to_owned(),
        Err(_) => b.iter().map(|&c| char::from(c)).collect(),
    };
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    api::cut(&s, api::MAX_LABEL)
}

/// The supplies table's rows from its columns (class, type, description,
/// max capacity, level), joined by their index: the first printer device
/// of the table only, at most `api::MAX_SUPPLIES` rows.
fn rows(columns: &[&[u32]], walked: &[Vec<(Vec<u32>, Value)>]) -> Vec<Row> {
    let mut by: BTreeMap<[u32; 2], Row> = BTreeMap::new();
    for (c, (column, values)) in columns.iter().zip(walked).enumerate() {
        for (oid, v) in values {
            // The index: hrDeviceIndex and prtMarkerSuppliesIndex.
            let Some(&[device, index]) = oid.get(column.len()..) else {
                continue;
            };
            let row = by.entry([device, index]).or_insert_with(|| Row {
                index,
                ..Row::default()
            });
            match c {
                0 => row.class = v.int(),
                1 => row.kind = v.int(),
                2 => row.name = text(v),
                3 => row.max = v.int(),
                _ => row.level = v.int(),
            }
        }
    }
    let device = by.keys().next().map(|k| k[0]);
    by.into_iter()
        .filter(|(k, _)| Some(k[0]) == device)
        .map(|(_, r)| r)
        .take(api::MAX_SUPPLIES)
        .collect()
}

/// `prtMarkerSuppliesType` (RFC 3805, IANA-PRINTER-MIB) in the words of
/// IPP's `marker-types`.
pub fn kind(t: i64) -> &'static str {
    match t {
        2 => "unknown",
        3 => "toner",
        4 => "waste-toner",
        5 => "ink",
        6 => "ink-cartridge",
        7 => "ink-ribbon",
        8 => "waste-ink",
        9 => "opc",
        10 => "developer",
        11 => "fuser-oil",
        12 => "solid-wax",
        13 => "ribbon-wax",
        14 => "waste-wax",
        15 => "fuser",
        16 => "corona-wire",
        17 => "fuser-oil-wick",
        18 => "cleaner-unit",
        19 => "fuser-cleaning-pad",
        20 => "transfer-unit",
        21 => "toner-cartridge",
        22 => "fuser-oiler",
        23 => "water",
        24 => "waste-water",
        25 => "glue-water-additive",
        26 => "waste-paper",
        27 => "binding-supply",
        28 => "banding-supply",
        29 => "stitching-wire",
        30 => "shrink-wrap",
        31 => "paper-wrap",
        32 => "staples",
        33 => "inserts",
        34 => "covers",
        _ => "other",
    }
}

/// Toner and ink of any form are one family each.
fn family(kind: &str) -> &str {
    match kind {
        "toner" | "toner-cartridge" => "toner",
        "ink" | "ink-cartridge" | "ink-ribbon" => "ink",
        k => k,
    }
}

/// Whether IPP lists units of this kind. IPP supplies without a kind are
/// taken for the printer's toners or inks.
fn listed(ipp: &[Supply], kind: &str) -> bool {
    let f = family(kind);
    ipp.iter().any(|s| {
        family(&s.kind) == f
            || (matches!(f, "toner" | "ink") && matches!(s.kind.as_str(), "" | "other" | "unknown"))
    })
}

fn state_of(share: u8) -> &'static str {
    match share {
        0 => "empty",
        s if s <= LOW => "low",
        _ => "ok",
    }
}

/// A row's state and share: the share from its level and its max
/// capacity; "some left" is `ok`; an unknown level, nothing.
fn row_level(r: &Row) -> (Option<&'static str>, Option<u8>) {
    match (r.level, r.max) {
        (Some(l), Some(m)) if l >= 0 && m > 0 => {
            // Wide enough for any number an agent may give.
            let (l, m) = (i128::from(l.min(m)), i128::from(m));
            let share = u8::try_from((l * 100 + m / 2) / m).unwrap_or(100);
            (Some(state_of(share)), Some(share))
        }
        (Some(0), _) => (Some("empty"), None),
        (Some(l), _) if l > 0 || l == SOME_LEFT => (Some("ok"), None),
        _ => (None, None),
    }
}

/// A unit read over SNMP, with what it says in this answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub unit: Unit,
    pub state: Option<&'static str>,
    pub share: Option<u8>,
}

/// The units this answer adds to what IPP lists: the supplies table's rows
/// of kinds IPP does not list (not containers that fill up), then a
/// Brother's units, which stand for the table's rows of their kind.
pub fn found(ipp: &[Supply], a: &Answer) -> Vec<Found> {
    let brother = brother::units(&a.maintenance);
    let mut out = Vec::new();
    for r in &a.supplies {
        let k = r.kind.map_or("unknown", kind);
        if r.class == Some(RECEPTACLE)
            || api::is_waste(k)
            || listed(ipp, k)
            || brother.iter().any(|(u, _)| family(u.kind) == family(k))
        {
            continue;
        }
        let (state, share) = row_level(r);
        let name = if r.name.is_empty() {
            format!("Supply {}", r.index)
        } else {
            r.name.clone()
        };
        out.push(Found {
            unit: Unit {
                part: format!("supply_mib_{}", r.index),
                name,
                kind: k.to_owned(),
                level: share.is_some(),
            },
            state,
            share,
        });
    }
    for (u, share) in brother {
        if listed(ipp, u.kind) {
            continue;
        }
        out.push(Found {
            unit: Unit {
                part: u.part.to_owned(),
                name: u.name.to_owned(),
                kind: u.kind.to_owned(),
                level: true,
            },
            state: Some(state_of(share)),
            share: Some(share),
        });
    }
    out.truncate(api::MAX_SUPPLIES);
    out
}

/// The pages printed: a Brother's own count, else the first marker's life
/// count when it counts impressions or sheets (or does not say).
pub fn pages(a: &Answer) -> Option<u64> {
    brother::pages(&a.counters).or(match a.counter_unit {
        None | Some(IMPRESSIONS | SHEETS) => a.life_count,
        _ => None,
    })
}

/// What an answer adds to a printer's description: whether it tells its
/// page count, and its units.
pub fn describe(ipp: &[Supply], a: &Answer) -> (bool, Vec<Unit>) {
    (
        pages(a).is_some(),
        found(ipp, a).into_iter().map(|f| f.unit).collect(),
    )
}

fn one(part: &str, capability: &'static str, value: &'static str, data: Data) -> Read {
    Read {
        part: part.to_owned(),
        capability,
        value,
        data,
    }
}

/// The readings in an answer, for what the profile describes.
pub fn readings(p: &Profile, a: &Answer) -> Vec<Read> {
    let mut out = Vec::new();
    if p.pages {
        let d = pages(a).map_or(Data::Null, |n| Data::Number(n as f64));
        out.push(one(MAIN, "printer", "pages", d));
    }
    for f in found(&p.supplies, a) {
        let Some(u) = p.units.iter().find(|u| u.part == f.unit.part) else {
            continue;
        };
        let state = f.state.map_or(Data::Null, |s| Data::Text(s.into()));
        out.push(one(&u.part, "supply_level", "state", state));
        if u.level {
            let d = f.share.map_or(Data::Null, |s| Data::Number(f64::from(s)));
            out.push(one(&u.part, "supply_level", "level", d));
        }
    }
    out
}

/// The values read over SNMP, none: the printer stopped answering it.
pub fn unavailable(p: &Profile) -> Vec<Read> {
    let mut out = Vec::new();
    if p.pages {
        out.push(one(MAIN, "printer", "pages", Data::Null));
    }
    for u in &p.units {
        out.push(one(&u.part, "supply_level", "state", Data::Null));
        if u.level {
            out.push(one(&u.part, "supply_level", "level", Data::Null));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snmp::oid;

    fn row(index: u32, class: i64, kind: i64, name: &str, max: i64, level: i64) -> Row {
        Row {
            index,
            class: Some(class),
            kind: Some(kind),
            name: name.into(),
            max: Some(max),
            level: Some(level),
        }
    }

    fn supply(index: usize, name: &str, kind: &str) -> Supply {
        Supply {
            index,
            name: name.into(),
            kind: kind.into(),
            level: false,
        }
    }

    fn bytes(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// A Brother HL-L2340DW: its counters and maintenance values as the
    /// `brother` library recorded them, and a supplies table as the
    /// Printer MIB has it (toner, drum, waste toner).
    fn hl_l2340dw() -> Answer {
        Answer {
            life_count: Some(1279),
            counter_unit: Some(IMPRESSIONS),
            supplies: vec![
                row(1, 3, 21, "Black Toner Cartridge", 100, -3),
                row(2, 3, 9, "Drum Unit", 12000, 11040),
                row(3, 4, 4, "Waste Toner Box", 100, -3),
            ],
            counters: brother::records(&bytes("000104000003daff")),
            maintenance: brother::records(&bytes(
                "63010400000001110104000003da410104000023f0310104000000016f010400001d4c810104000000508601040000000aff",
            )),
        }
    }

    #[test]
    fn a_brother_laser_adds_its_drum_and_page_count() {
        let a = hl_l2340dw();
        // Brother's own count wins over the life count.
        assert_eq!(pages(&a), Some(986));
        let ipp = vec![supply(0, "Black Toner", "toner-cartridge")];
        let (has_pages, units) = describe(&ipp, &a);
        assert!(has_pages);
        // The toner IPP lists; the drum is Brother's, not the table's;
        // the waste toner box is a container.
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].part, "drum");
        assert_eq!(units[0].name, "Drum Unit");
        assert!(units[0].level);
        let p = Profile {
            supplies: ipp,
            pages: has_pages,
            units,
            ..Profile::default()
        };
        let r = readings(&p, &a);
        assert_eq!(r[0].data, Data::Number(986.0));
        assert_eq!((r[1].part.as_str(), r[1].value), ("drum", "state"));
        assert_eq!(r[1].data, Data::Text("ok".into()));
        assert_eq!(r[2].data, Data::Number(92.0));
        let gone = unavailable(&p);
        assert_eq!(gone.len(), 3);
        assert!(gone.iter().all(|r| r.data == Data::Null));
    }

    #[test]
    fn any_printer_adds_what_ipp_does_not_list() {
        // Without Brother's values the table's drum is the drum, named as
        // the printer names it; the life count counts the pages.
        let mut a = hl_l2340dw();
        a.counters.clear();
        a.maintenance.clear();
        assert_eq!(pages(&a), Some(1279));
        a.supplies.push(row(4, 3, 15, "Fuser Kit", 150_000, 9_000));
        a.supplies.push(row(5, 3, 20, "", -2, -2));
        let ipp = vec![supply(0, "Black Toner", "toner-cartridge")];
        let f = found(&ipp, &a);
        let parts: Vec<&str> = f.iter().map(|f| f.unit.part.as_str()).collect();
        assert_eq!(parts, vec!["supply_mib_2", "supply_mib_4", "supply_mib_5"]);
        assert_eq!(f[0].unit.name, "Drum Unit");
        assert_eq!(f[0].unit.kind, "opc");
        assert_eq!((f[0].state, f[0].share), (Some("ok"), Some(92)));
        assert_eq!((f[1].state, f[1].share), (Some("low"), Some(6)));
        assert_eq!(
            (f[1].unit.name.as_str(), f[1].unit.kind.as_str()),
            ("Fuser Kit", "fuser")
        );
        // A level the printer cannot tell: a part with no level, no state.
        assert_eq!(f[2].unit.name, "Supply 5");
        assert!(!f[2].unit.level);
        assert_eq!((f[2].state, f[2].share), (None, None));
        // Without IPP's supplies, the toner comes from the table too, with
        // "some left".
        let f = found(&[], &a);
        assert_eq!(f[0].unit.part, "supply_mib_1");
        assert_eq!((f[0].state, f[0].share), (Some("ok"), None));
        // IPP lists a drum: neither the table's nor Brother's is added.
        let a = hl_l2340dw();
        let ipp = vec![supply(0, "Black Toner", "toner"), supply(1, "Drum", "opc")];
        assert!(found(&ipp, &a).is_empty());
        // IPP supplies without kinds stand for the toners.
        assert!(!listed(&[supply(0, "Black", "")], "opc"));
        assert!(listed(&[supply(0, "Black", "")], "toner-cartridge"));
    }

    #[test]
    fn the_life_count_counts_pages_only_in_pages() {
        let a = Answer {
            life_count: Some(5000),
            counter_unit: Some(3),
            ..Answer::default()
        };
        assert_eq!(pages(&a), None, "ten-thousandths of inches");
        let a = Answer {
            life_count: Some(5000),
            counter_unit: Some(SHEETS),
            ..Answer::default()
        };
        assert_eq!(pages(&a), Some(5000));
        assert_eq!(pages(&Answer::default()), None);
    }

    #[test]
    fn levels_become_states() {
        let r = |level, max| row_level(&row(1, 3, 9, "Drum", max, level));
        assert_eq!(r(0, 100), (Some("empty"), Some(0)));
        assert_eq!(r(10, 100), (Some("low"), Some(10)));
        assert_eq!(r(11, 100), (Some("ok"), Some(11)));
        assert_eq!(r(150, 100), (Some("ok"), Some(100)));
        assert_eq!(r(-3, 100), (Some("ok"), None));
        assert_eq!(r(0, -2), (Some("empty"), None));
        assert_eq!(r(-1, 100), (None, None));
        assert_eq!(kind(9), "opc");
        assert_eq!(kind(21), "toner-cartridge");
        assert_eq!(kind(99), "other");
    }

    #[test]
    fn the_supplies_table_is_joined_by_its_index() {
        let col = |c: &[u32], rows: &[(u32, u32, Value)]| -> Vec<(Vec<u32>, Value)> {
            rows.iter()
                .map(|(d, i, v)| {
                    let mut o = c.to_vec();
                    o.extend([*d, *i]);
                    (o, v.clone())
                })
                .collect()
        };
        let columns = [
            SUPPLY_CLASS,
            SUPPLY_TYPE,
            SUPPLY_DESCRIPTION,
            SUPPLY_MAX,
            SUPPLY_LEVEL,
        ];
        let walked = vec![
            col(
                SUPPLY_CLASS,
                &[
                    (1, 1, Value::Int(3)),
                    (1, 2, Value::Int(3)),
                    (2, 1, Value::Int(3)),
                ],
            ),
            col(SUPPLY_TYPE, &[(1, 1, Value::Int(21)), (1, 2, Value::Int(9))]),
            col(
                SUPPLY_DESCRIPTION,
                &[
                    (1, 1, Value::Bytes(b"Toner Noir".to_vec())),
                    // Latin-1, and a trailing NUL.
                    (1, 2, Value::Bytes(b"Tambour \xe9\x00".to_vec())),
                ],
            ),
            col(SUPPLY_MAX, &[(1, 1, Value::Int(3000)), (1, 2, Value::Int(12000))]),
            col(
                SUPPLY_LEVEL,
                &[(1, 1, Value::Int(1500)), (1, 2, Value::Unsigned(6000))],
            ),
        ];
        let r = rows(&columns, &walked);
        assert_eq!(r.len(), 2, "the first device's rows");
        assert_eq!(r[0], row(1, 3, 21, "Toner Noir", 3000, 1500));
        assert_eq!(r[1].name, "Tambour \u{e9}");
        assert_eq!(r[1].level, Some(6000));
        // A row whose index is not two arcs is passed over.
        let odd = vec![vec![(oid("1.3.6.1.2.1.43.11.1.1.4.1"), Value::Int(3))]];
        assert!(rows(&columns[..1], &odd).is_empty());
    }
}
