//! Net registers (docs/contracts/capabilities.md, "Energy, gas, water and
//! heat"): a meter that counts both ways in one register (`energy_meter.net`)
//! has its part's `imported` and `exported` from the core, split by each
//! step between readings: a rise is energy into the part, a fall energy out
//! of it. The split values are readings like a meter's, so history, rules,
//! the Energy page and its rollups read them as any meter's; they go on
//! after a restart from the last values the core keeps of the part
//! (`state.db`), as their totals go on from their stored rows.

use std::collections::HashMap;

use homesm_base::Data;
use homesm_protocol::Reading;

use crate::model::{Model, ValueNames};

const METER: &str = "energy_meter";
const NET: &str = "net";
const IN: &str = "imported";
const OUT: &str = "exported";

/// A net register's part: its last register, and its levels each way.
#[derive(Debug, Clone, Copy, Default)]
struct Levels {
    net: Option<f64>,
    /// When the last register was read.
    at: Option<i64>,
    imported: f64,
    exported: f64,
}

/// The readings of a module's batch, each net register's followed by the
/// part's `imported` and `exported` split from it; a module's own
/// `imported` or `exported` of a part that lists `net` is left out, as one
/// register is never counted both ways.
/// A net reading older than the newest is dropped, as a total's is, and
/// never split.
pub fn split(m: &Model, module: &str, readings: Vec<Reading>) -> Vec<Reading> {
    if !readings.iter().any(|r| r.capability == METER) {
        return readings;
    }
    let mut parts: HashMap<(String, String), Levels> = HashMap::new();
    let mut out = Vec::with_capacity(readings.len());
    for r in readings {
        if r.capability != METER {
            out.push(r);
            continue;
        }
        let Some((did, part)) = core_part(m, module, &r.device, &r.part) else {
            out.push(r);
            continue;
        };
        let netted = m
            .devices
            .get(&did)
            .is_some_and(|d| crate::energy::roles::net(d, &part));
        if !netted {
            out.push(r);
            continue;
        }
        if r.value != NET {
            // A part that counts by its net register: its own each way are
            // the core's.
            continue;
        }
        let number = |v: &str| {
            let key: ValueNames = (did.clone(), part.clone(), METER.to_owned(), v.to_owned());
            m.values.get(&key).and_then(|x| x.data.as_f64())
        };
        let l = parts
            .entry((did.clone(), part.clone()))
            .or_insert_with(|| Levels {
                net: number(NET),
                at: m
                    .values
                    .get(&(did.clone(), part.clone(), METER.to_owned(), NET.to_owned()))
                    .map(|x| x.at),
                imported: number(IN).unwrap_or(0.0),
                exported: number(OUT).unwrap_or(0.0),
            });
        if l.at.is_some_and(|t| r.at < t) {
            continue;
        }
        l.at = Some(r.at);
        let derived = |value: &str, data: Data| {
            Reading::new(r.device.clone(), r.part.clone(), METER, value, data)
                .at(r.at)
                .quality(r.quality)
        };
        let (i, o) = match &r.data {
            Data::Number(x) => {
                if let Some(before) = l.net {
                    let step = x - before;
                    if step > 0.0 {
                        l.imported += step;
                    } else {
                        l.exported -= step;
                    }
                }
                l.net = Some(*x);
                (Data::Number(l.imported), Data::Number(l.exported))
            }
            // Not to be had now: nor are its two ways.
            other => (other.clone(), other.clone()),
        };
        let (i, o) = (derived(IN, i), derived(OUT, o));
        out.push(r);
        out.push(i);
        out.push(o);
    }
    out
}

/// The core's device and part of a module's reading.
fn core_part(m: &Model, module: &str, device: &str, part: &str) -> Option<(String, String)> {
    let did = m.device_id_for(module, device)?.clone();
    let d = m.devices.get(&did)?;
    let part = d.core_part(part)?.to_owned();
    Some((did, part))
}
