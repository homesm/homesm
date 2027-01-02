//! Phases and the main fuse (docs/contracts/api.md, "Energy", "Phases and
//! the main fuse").
//!
//! The home's main fuse (`EnergyMainFuse`) is one of its energy settings,
//! set with `PATCH /energy/roles` and kept in `home.db`'s `meta` under
//! `energy_main_fuse:<home>` as its JSON; the model holds every home's
//! ([`Model::main_fuses`]), loaded at the start ([`load`]). It gives:
//!
//! - **the limit** of a grid or home part's totals ([`mains_limit`]): a
//!   grid part's 1.6 × `amps` × `volts` × `phases` (a gG fuse's
//!   conventional fusing current), a home part's that or 43 kW, whichever
//!   is higher; 43 kW for both with no fuse;
//! - **a phase's load** ([`phase_load`]): its current over `amps`.
//!
//! The grid's phases are numbered by one rule ([`numbers`]): a part named
//! `l1`, `l2` or `l3` keeps its number; every other, in the order of its
//! device's adding, then its device's id, then its place among its
//! device's parts, takes the lowest number no named part and no phase
//! before it has; three at most.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::roles::{self, HomesRoles, Role};
use crate::api::ApiError;
use crate::model::Model;

/// A grid or home part's limit with no main fuse set, in W.
pub const NO_FUSE_W: f64 = 43_000.0;
/// A gG fuse's conventional fusing current over its rating.
pub const FUSING: f64 = 1.6;
/// The voltage a fuse set without one takes.
pub const DEFAULT_VOLTS: u32 = 230;
/// The phases a home has, at most.
pub const MAX_PHASES: u8 = 3;

/// The home's main fuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainFuse {
    /// The current it is rated for, on each phase (6 to 400 A).
    pub amps: u32,
    /// 1 or 3.
    pub phases: u8,
    /// A phase's voltage against neutral (100 to 400 V).
    pub volts: u32,
}

impl MainFuse {
    /// What it is rated for, in W: `amps` × `volts` × `phases`.
    pub fn watts(&self) -> f64 {
        f64::from(self.amps) * f64::from(self.volts) * f64::from(self.phases)
    }

    /// As the API gives it.
    pub fn json(&self) -> Json {
        json!({ "amps": self.amps, "phases": self.phases, "volts": self.volts })
    }

    /// A body's `main_fuse` (not null), checked: the field of the first
    /// fault under `/main_fuse`.
    pub fn parse(v: &Json) -> Result<MainFuse, ApiError> {
        let o = v
            .as_object()
            .ok_or_else(|| ApiError::invalid("/main_fuse", "an object, or null"))?;
        if let Some(k) = o
            .keys()
            .find(|k| !matches!(k.as_str(), "amps" | "phases" | "volts"))
        {
            return Err(ApiError::invalid(
                format!("/main_fuse/{k}"),
                "not a field of the main fuse",
            ));
        }
        let int = |k: &str, lo: u64, hi: u64| -> Result<Option<u32>, ApiError> {
            match o.get(k) {
                None => Ok(None),
                Some(x) => x
                    .as_u64()
                    .filter(|n| (lo..=hi).contains(n))
                    .and_then(|n| u32::try_from(n).ok())
                    .map(Some)
                    .ok_or_else(|| {
                        ApiError::invalid(format!("/main_fuse/{k}"), format!("a whole number {lo} to {hi}"))
                    }),
            }
        };
        let amps = int("amps", 6, 400)?.ok_or_else(|| ApiError::invalid("/main_fuse/amps", "required"))?;
        let phases = match int("phases", 1, 3)? {
            Some(1) => 1,
            Some(3) => 3,
            Some(_) => return Err(ApiError::invalid("/main_fuse/phases", "1 or 3")),
            None => return Err(ApiError::invalid("/main_fuse/phases", "required")),
        };
        let volts = int("volts", 100, 400)?.unwrap_or(DEFAULT_VOLTS);
        Ok(MainFuse { amps, phases, volts })
    }
}

/// The limit of a grid part's (`home` false) or a home part's totals, in
/// W, by the home's fuse.
pub fn limit(fuse: Option<&MainFuse>, home: bool) -> f64 {
    match fuse {
        None => NO_FUSE_W,
        Some(f) if home => (FUSING * f.watts()).max(NO_FUSE_W),
        Some(f) => FUSING * f.watts(),
    }
}

/// A grid or home part's limit (set or by itself, or a helper on one), by
/// its home's fuse; none for any other part.
pub fn mains_limit(m: &Model, homes: &mut HomesRoles, device: &str, part: &str) -> Option<f64> {
    let role = roles::mains_role(m, homes, device, part)?;
    let fuse = m.devices.get(device).and_then(|d| m.main_fuses.get(&d.home));
    Some(limit(fuse, role == Role::Home))
}

/// A phase's load: its current over the fuse's `amps`, where both are
/// known (the live topic and the Energy device read it).
pub(crate) fn phase_load(current: Option<f64>, amps: Option<u32>) -> Option<f64> {
    let (a, amps) = (current?, amps?);
    (amps > 0 && a.is_finite()).then(|| a.abs() / f64::from(amps))
}

/// One source of a phase of the grid: its part's name and its order (its
/// device's adding, its device's id, its place among its device's parts).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source {
    pub added: i64,
    pub device: String,
    pub place: usize,
    pub part: String,
}

/// The number of a part named for a phase.
fn named(part: &str) -> Option<u8> {
    match part {
        "l1" => Some(1),
        "l2" => Some(2),
        "l3" => Some(3),
        _ => None,
    }
}

/// Each source's phase number, as `sources` are ordered (the one rule): a
/// part named `l1` to `l3` keeps its number; every other, in the sources'
/// order, takes the lowest number that no named part and no phase before
/// it has; one that finds none left (three at most) is no phase.
pub(crate) fn numbers(sources: &[Source]) -> Vec<Option<u8>> {
    let mut order: Vec<usize> = (0..sources.len()).collect();
    order.sort_by(|a, b| sources[*a].cmp(&sources[*b]));
    let mut taken = [false; MAX_PHASES as usize + 1];
    for s in sources {
        if let Some(n) = named(&s.part) {
            taken[usize::from(n)] = true;
        }
    }
    let mut out = vec![None; sources.len()];
    for i in order {
        out[i] = match named(&sources[i].part) {
            Some(n) => Some(n),
            None => {
                let free = (1..=MAX_PHASES).find(|n| !taken[usize::from(*n)]);
                if let Some(n) = free {
                    taken[usize::from(n)] = true;
                }
                free
            }
        };
    }
    out
}

/// The `meta` key of a home's fuse.
fn key(home: &str) -> String {
    format!("energy_main_fuse:{home}")
}

/// A home's fuse as `home.db` holds it.
pub fn read(conn: &Connection, home: &str) -> Result<Option<MainFuse>, String> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key(home)], |r| r.get(0))
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
        .map_err(|e| e.to_string())?;
    Ok(v.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Writes a home's fuse, `None` taking it away.
pub fn write(conn: &Connection, home: &str, fuse: Option<&MainFuse>) -> Result<(), String> {
    match fuse {
        Some(f) => conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key(home), serde_json::to_string(f).map_err(|e| e.to_string())?],
        ),
        None => conn.execute("DELETE FROM meta WHERE key = ?1", [key(home)]),
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Every home's fuse, at the start.
pub fn load(conn: &Connection) -> Result<BTreeMap<String, MainFuse>, String> {
    let prefix = key("");
    let mut st = conn
        .prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![prefix, "energy_main_fuse;"], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (k, v) = row.map_err(|e| e.to_string())?;
        if let (Some(home), Ok(f)) = (k.strip_prefix(&prefix), serde_json::from_str::<MainFuse>(&v)) {
            out.insert(home.to_owned(), f);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(added: i64, device: &str, place: usize, part: &str) -> Source {
        Source {
            added,
            device: device.into(),
            place,
            part: part.into(),
        }
    }

    #[test]
    fn a_3_x_25_a_fuse_gives_a_grid_part_27_6_kw_and_a_home_part_43_kw() {
        let f = MainFuse {
            amps: 25,
            phases: 3,
            volts: 230,
        };
        assert_eq!(f.watts(), 17_250.0);
        assert!((limit(Some(&f), false) - 27_600.0).abs() < 1e-6);
        assert_eq!(limit(Some(&f), true), 43_000.0);
        let big = MainFuse {
            amps: 63,
            phases: 3,
            volts: 230,
        };
        assert!((limit(Some(&big), true) - 1.6 * 63.0 * 230.0 * 3.0).abs() < 1e-6);
        assert_eq!(limit(None, false), 43_000.0);
        assert_eq!(limit(None, true), 43_000.0);
    }

    #[test]
    fn a_phase_load_is_its_current_over_the_fuse() {
        assert!((phase_load(Some(15.5), Some(25)).unwrap_or(0.0) - 0.62).abs() < 1e-9);
        assert_eq!(phase_load(None, Some(25)), None);
        assert_eq!(phase_load(Some(15.5), None), None);
    }

    #[test]
    fn named_phases_keep_their_number_and_the_others_take_the_lowest_free() {
        // A Shelly Pro 3EM's em_0_a, _b, _c: 1, 2, 3.
        let shelly = [
            src(1, "s", 0, "em_0_a"),
            src(1, "s", 1, "em_0_b"),
            src(1, "s", 2, "em_0_c"),
        ];
        assert_eq!(numbers(&shelly), vec![Some(1), Some(2), Some(3)]);
        // l2 named: the others take 1 and 3, a fourth none.
        let mixed = [
            src(1, "a", 0, "x"),
            src(1, "a", 1, "l2"),
            src(2, "b", 0, "y"),
            src(3, "c", 0, "z"),
        ];
        assert_eq!(numbers(&mixed), vec![Some(1), Some(2), Some(3), None]);
        // Three single-phase meters, by their adding, not their ids.
        let three = [
            src(30, "a", 0, "main"),
            src(10, "b", 0, "main"),
            src(20, "c", 0, "main"),
        ];
        assert_eq!(numbers(&three), vec![Some(3), Some(1), Some(2)]);
        // The l1 of two meters are one phase.
        let two = [src(1, "a", 0, "l1"), src(2, "b", 0, "l1")];
        assert_eq!(numbers(&two), vec![Some(1), Some(1)]);
    }

    #[test]
    fn a_fuse_is_checked() {
        let ok = MainFuse::parse(&json!({ "amps": 25, "phases": 3 })).ok();
        assert_eq!(
            ok,
            Some(MainFuse {
                amps: 25,
                phases: 3,
                volts: 230
            })
        );
        for (bad, at) in [
            (json!({ "amps": 5, "phases": 3 }), "/main_fuse/amps"),
            (json!({ "amps": 25, "phases": 2 }), "/main_fuse/phases"),
            (json!({ "amps": 25 }), "/main_fuse/phases"),
            (
                json!({ "amps": 25, "phases": 1, "volts": 500 }),
                "/main_fuse/volts",
            ),
            (json!({ "amps": 25, "phases": 1, "x": 1 }), "/main_fuse/x"),
        ] {
            let e = MainFuse::parse(&bad).err().map(|e| e.field);
            assert_eq!(e, Some(Some(at.to_owned())), "{bad}");
        }
    }
}
