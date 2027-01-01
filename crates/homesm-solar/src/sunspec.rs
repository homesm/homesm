//! SunSpec over Modbus TCP: the map of a device's information models, found
//! by its "SunS" mark at holding register 40000, 0 or 50000 and walked model
//! by model (each an id, a length and its points) to the end mark 0xFFFF;
//! then the models this module reads, by their points' offsets in the SunSpec
//! Alliance's model definitions (github.com/sunspec/models, `json/model_<id>.json`;
//! an offset counts from the first register after the model's id and length):
//!
//! - common (1): maker, model, version, serial number;
//! - inverters, integers with scale factors (101, 102, 103) or floats (111,
//!   112, 113): AC power and the lifetime energy produced;
//! - MPPT (160): each string's DC power and its name;
//! - meters, integers with scale factors (201–204) or floats (211–214): the
//!   power and the totals imported and exported;
//! - storage (124) and battery (802): the charge, the reserve, the state,
//!   a battery's rated energy and power.
//!
//! A point a device does not have reads as SunSpec's "not implemented":
//! int16 0x8000, uint16 and enum16 0xFFFF, acc32 0, a scale factor 0x8000,
//! a float that is not a number.

use crate::modbus::{Block, Client, Error, HOLDING, Order, scaled};
use crate::model::{BATTERY, Ident, Kind, SOLAR, Thing, Values, percent, watts, wh};
use crate::source::Failure;

/// Where a map may start, in the order tried.
pub const BASES: [u16; 3] = [40000, 0, 50000];
/// "SunS".
pub const MARK: [u16; 2] = [0x5375, 0x6E53];
pub const END: u16 = 0xFFFF;
/// Models walked at most.
const MAX_MODELS: usize = 64;
/// A model's points read at most.
const MAX_LEN: u16 = 400;
/// Strings of model 160 read at most.
const MAX_MODULES: usize = 16;
/// The first pause before a read the device answered "failed" or "busy" is
/// asked again (then 2 s, 4 s), as for Huawei and Sungrow.
const BUSY: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether an exception says there is nothing there: no such function (1),
/// no such register (2), a count it does not take (3). Any other (failed,
/// busy, a gateway's 10 and 11) is a missed read.
fn absent(e: &Error) -> bool {
    matches!(e, Error::Exception(1..=3))
}

/// A model in the map: its id, the address of its id register, its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub id: u16,
    pub at: u16,
    pub len: u16,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Map {
    pub base: u16,
    pub models: Vec<Model>,
}

impl Map {
    fn first(&self, ids: &[u16]) -> Option<Model> {
        self.models.iter().find(|m| ids.contains(&m.id)).copied()
    }
}

/// Finds the map and walks its models.
pub async fn find(c: &mut Client, unit: u8) -> Result<Map, Failure> {
    for base in BASES {
        match c.read_patient(unit, HOLDING, base, 2, BUSY).await {
            Ok(r) if r == MARK => return walk(c, unit, base).await,
            Ok(_) => continue,
            Err(e) if absent(&e) => continue,
            Err(e) => return Err(Failure::Unreachable(e.to_string())),
        }
    }
    Err(Failure::NotThis(format!(
        "{} answers Modbus, but its unit {unit} has no SunSpec map at 40000, 0 or 50000",
        c.authority()
    )))
}

async fn walk(c: &mut Client, unit: u8, base: u16) -> Result<Map, Failure> {
    let mut map = Map {
        base,
        models: Vec::new(),
    };
    let mut at = base.checked_add(2);
    while let Some(a) = at {
        if map.models.len() >= MAX_MODELS {
            break;
        }
        // A device that ends its map without the end mark, or with a header
        // past the last register, ends it there; a header it is busy with is
        // asked again, and is a missed read past that, never the map's end.
        let r = match c.read_patient(unit, HOLDING, a, 2, BUSY).await {
            Ok(r) => r,
            Err(e) if absent(&e) => break,
            Err(e) => return Err(Failure::Unreachable(e.to_string())),
        };
        // Some devices give no length after the end mark: it is not needed.
        if r[0] == END {
            break;
        }
        map.models.push(Model {
            id: r[0],
            at: a,
            len: r[1],
        });
        at = a.checked_add(2).and_then(|x| x.checked_add(r[1]));
    }
    Ok(map)
}

/// A model's points, as a block from offset 0.
async fn points(c: &mut Client, unit: u8, m: Model) -> Result<Block, Error> {
    let start =
        m.at.checked_add(2)
            .ok_or_else(|| Error::Link("a model past the last register".into()))?;
    let regs = c.read_all(unit, HOLDING, start, m.len.min(MAX_LEN), BUSY).await?;
    Ok(Block::new(0, regs))
}

/// A scale factor, none where it is not implemented.
fn sf(b: &Block, off: u16) -> Option<i16> {
    b.i16(off).filter(|s| *s != i16::MIN && (-10..=10).contains(s))
}

fn int16(b: &Block, off: u16, sf_off: u16) -> Option<f64> {
    let v = b.i16(off).filter(|v| *v != i16::MIN)?;
    Some(scaled(f64::from(v), sf(b, sf_off)?))
}

fn uint16(b: &Block, off: u16, sf_off: u16) -> Option<f64> {
    let v = b.u16(off).filter(|v| *v != 0xFFFF)?;
    Some(scaled(f64::from(v), sf(b, sf_off)?))
}

/// An accumulator: 0 is SunSpec's "not implemented".
fn acc32(b: &Block, off: u16, sf_off: u16) -> Option<f64> {
    let v = b.u32(off, Order::High).filter(|v| *v != 0)?;
    Some(scaled(f64::from(v), sf(b, sf_off)?))
}

fn float(b: &Block, off: u16) -> Option<f64> {
    b.f32(off, Order::High)
}

/// Model 1.
pub fn common(b: &Block) -> Ident {
    Ident {
        maker: b.text(0, 16),
        model: b.text(16, 16),
        version: b.text(40, 8),
        serial: b.text(48, 16),
    }
}

/// Models 101–103: W (12, its scale factor 13), WH (acc32 22, 24). An
/// inverter's W is what it gives out, so it is turned: below zero while it
/// produces.
pub fn inverter_int(b: &Block) -> Values {
    Values {
        power: int16(b, 12, 13).map(|w| watts(-w)),
        exported: acc32(b, 22, 24).and_then(wh),
        ..Default::default()
    }
}

/// Models 111–113: W (float 20), WH (float 30).
pub fn inverter_float(b: &Block) -> Values {
    Values {
        power: float(b, 20).map(|w| watts(-w)),
        exported: float(b, 30).filter(|e| *e > 0.0).and_then(wh),
        ..Default::default()
    }
}

/// What a module of model 160 is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Pv,
    /// A hybrid's battery charging through the inverter.
    Charge,
    /// Its battery discharging.
    Discharge,
}

/// A module of model 160: its name, its DC power and energy as given.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub label: String,
    pub dcw: Option<f64>,
    pub dcwh: Option<f64>,
    pub role: Role,
}

/// Model 160: its scale factors for DC power (2) and energy (3), N (6),
/// and each module of 20 registers from 8: IDStr (1, 8 registers), DCW
/// (11), DCWH (acc32 12). A module named for a battery's charge or
/// discharge (StCha, StDisCha and the like) is the battery's; failing
/// names, on a unit with a storage model, modules 3 and 4 of four are, as
/// a hybrid such as Fronius's GEN24 lays them out.
pub fn modules(b: &Block, storage: bool) -> Vec<Module> {
    let n = b.u16(6).filter(|n| *n != 0xFFFF).unwrap_or(0) as usize;
    let (dcw_sf, dcwh_sf) = (sf(b, 2), sf(b, 3));
    let mut out: Vec<Module> = (0..n.min(MAX_MODULES))
        .map(|k| {
            let base = 8 + 20 * k as u16;
            let label = b.text(base + 1, 8);
            let named = label.to_ascii_lowercase().replace([' ', '_', '-'], "");
            let role = if named.contains("dischar") || named.contains("stdis") {
                Role::Discharge
            } else if named.contains("stcha") || named.contains("charge") {
                Role::Charge
            } else {
                Role::Pv
            };
            Module {
                label,
                dcw: b
                    .u16(base + 11)
                    .filter(|v| *v != 0xFFFF)
                    .zip(dcw_sf)
                    .map(|(v, s)| scaled(f64::from(v), s)),
                dcwh: acc32(b, base + 12, 3).filter(|_| dcwh_sf.is_some()),
                role,
            }
        })
        .collect();
    // Only modules with no label at all: a labelled one ("PV3", "DC 3",
    // "Input 3") is a string.
    if storage
        && out.len() == 4
        && out.iter().all(|m| m.role == Role::Pv)
        && out[2].label.is_empty()
        && out[3].label.is_empty()
    {
        out[2].role = Role::Charge;
        out[3].role = Role::Discharge;
    }
    out
}

/// The PV modules as strings, each what it gives.
pub fn mppt(m: &[Module]) -> Vec<(String, Option<f64>)> {
    m.iter()
        .filter(|m| m.role == Role::Pv)
        .map(|m| (m.label.clone(), m.dcw.map(watts)))
        .collect()
}

/// A hybrid's inverter from its PV modules' DC side: their power, and
/// their energy where every one gives it.
pub fn pv_side(m: &[Module]) -> Values {
    let pv: Vec<&Module> = m.iter().filter(|m| m.role == Role::Pv).collect();
    let power = pv.iter().filter_map(|m| m.dcw).reduce(|a, b| a + b);
    let energy = pv
        .iter()
        .map(|m| m.dcwh)
        .collect::<Option<Vec<f64>>>()
        .map(|e| e.iter().sum::<f64>());
    Values {
        power: power.map(|w| watts(-w)),
        exported: energy.filter(|_| !pv.is_empty()).and_then(wh),
        ..Default::default()
    }
}

/// The inverter of a unit: without a battery its AC side as it gives it;
/// with one whose power is known, from model 802's W or the storage
/// modules, its PV modules' DC side where model 160 has them, else, with
/// 802's W, its AC power less the battery's and no total, as its AC output
/// carries the battery's charge and discharge; with the battery's power
/// unknown, its AC power and no total.
pub fn inverter_side(ac: Values, mods: &[Module], battery: Option<&Values>, from_802: bool) -> Values {
    let Some(b) = battery else { return ac };
    let pv_mods = mods.iter().any(|m| m.role == Role::Pv);
    let power = match b.power {
        Some(_) if pv_mods => return pv_side(mods),
        Some(bp) if from_802 => ac.power.map(|p| watts(p - bp)),
        _ => ac.power,
    };
    Values {
        power,
        ..Default::default()
    }
}

/// A battery from its storage modules: its power positive while charging,
/// its charge (`imported`) and discharge (`exported`) totals.
pub fn storage_side(m: &[Module]) -> Values {
    let sum = |r: Role, f: fn(&Module) -> Option<f64>| {
        m.iter()
            .filter(|m| m.role == r)
            .filter_map(f)
            .reduce(|a, b| a + b)
    };
    let (cha, dis) = (sum(Role::Charge, |m| m.dcw), sum(Role::Discharge, |m| m.dcw));
    Values {
        power: (cha.is_some() || dis.is_some()).then(|| watts(cha.unwrap_or(0.0) - dis.unwrap_or(0.0))),
        imported: sum(Role::Charge, |m| m.dcwh).and_then(wh),
        exported: sum(Role::Discharge, |m| m.dcwh).and_then(wh),
        ..Default::default()
    }
}

/// Models 201–204: W (16, 20), TotWhExp (acc32 36), TotWhImp (acc32 44),
/// their scale factor (52). A grid meter's W is read as positive while the
/// home draws.
pub fn meter_int(b: &Block) -> Values {
    Values {
        power: int16(b, 16, 20).map(watts),
        exported: acc32(b, 36, 52).and_then(wh),
        imported: acc32(b, 44, 52).and_then(wh),
        ..Default::default()
    }
}

/// Models 211–214: W (float 26), TotWhExp (58), TotWhImp (66).
pub fn meter_float(b: &Block) -> Values {
    Values {
        power: float(b, 26).map(watts),
        exported: float(b, 58).filter(|e| *e > 0.0).and_then(wh),
        imported: float(b, 66).filter(|e| *e > 0.0).and_then(wh),
        ..Default::default()
    }
}

/// A charge state's word (ChaSt of models 124 and 802): OFF, HOLDING and
/// TESTING are idle.
fn cha_st(v: Option<u16>) -> Option<&'static str> {
    match v? {
        1 | 6 | 7 => Some("idle"),
        2 => Some("empty"),
        3 => Some("discharging"),
        4 => Some("charging"),
        5 => Some("full"),
        _ => None,
    }
}

/// Model 124: MinRsvPct (5, its scale factor 19), ChaState (6, 20), ChaSt (9).
pub fn storage(b: &Block) -> Values {
    Values {
        level: uint16(b, 6, 20).and_then(percent),
        reserve: uint16(b, 5, 19).and_then(percent),
        state: cha_st(b.u16(9)),
        ..Default::default()
    }
}

/// Model 802: WHRtg (1, 51), SoCMax (5, 54), SoCMin (6, 54), SoCRsvMin (8,
/// 54), SoC (9, 54), ChaSt (14), State (20, 99 a fault), W (45, 61). WHRtg
/// is the nameplate: the usable capacity is its share between SoCMin and
/// SoCMax, none without them. Its W is read as positive while the battery
/// discharges, so it is turned.
pub fn battery(b: &Block) -> Values {
    let fault = b.u16(20) == Some(99);
    let span = uint16(b, 5, 54)
        .zip(uint16(b, 6, 54))
        .map(|(max, min)| (max - min).clamp(0.0, 100.0));
    Values {
        capacity: uint16(b, 1, 51)
            .zip(span)
            .map(|(rated, span)| rated * span / 100.0)
            .filter(|c| *c > 0.0)
            .and_then(wh),
        reserve: uint16(b, 8, 54).and_then(percent),
        level: uint16(b, 9, 54).and_then(percent),
        state: if fault { Some("fault") } else { cha_st(b.u16(14)) },
        power: int16(b, 45, 61).map(|w| watts(-w)),
        ..Default::default()
    }
}

/// Fills what `a` lacks from `b`.
fn fill(a: &mut Values, b: Values) {
    a.power = a.power.or(b.power);
    a.level = a.level.or(b.level);
    a.reserve = a.reserve.or(b.reserve);
    a.state = a.state.or(b.state);
    a.capacity = a.capacity.or(b.capacity);
}

/// One unit of a SunSpec device: its map found at its first read and kept.
#[derive(Debug, Clone)]
pub struct Reader {
    pub unit: u8,
    map: Option<Map>,
    ident: Option<Ident>,
}

impl Reader {
    pub fn new(unit: u8) -> Reader {
        Reader {
            unit,
            map: None,
            ident: None,
        }
    }

    pub async fn read(&mut self, c: &mut Client, _totals: bool) -> Result<Vec<Thing>, Failure> {
        let unit = self.unit;
        let map = match &self.map {
            Some(m) => m.clone(),
            None => {
                let m = find(c, unit).await?;
                tracing::debug!(
                    "{}: unit {unit}: SunSpec map at {}: {:?}",
                    c.authority(),
                    m.base,
                    m.models
                );
                self.map = Some(m.clone());
                m
            }
        };
        let result = self.read_models(c, &map).await;
        if let Err(e) = &result
            && absent(e)
        {
            // A device that answers otherwise after an update is walked
            // anew; one busy or failing keeps its map.
            self.map = None;
        }
        result.map_err(|e| Failure::Unreachable(e.to_string()))
    }

    async fn read_models(&mut self, c: &mut Client, map: &Map) -> Result<Vec<Thing>, Error> {
        let unit = self.unit;
        if self.ident.is_none()
            && let Some(m) = map.first(&[1])
        {
            self.ident = Some(common(&points(c, unit, m).await?));
        }
        let ident = self.ident.clone().unwrap_or_default();
        let mut things = Vec::new();
        let bat = map.first(&[802]);
        let sto = map.first(&[124]);
        let storage_model = bat.is_some() || sto.is_some();
        let mods = match map.first(&[160]) {
            Some(m) => modules(&points(c, unit, m).await?, storage_model),
            None => Vec::new(),
        };
        let storage_mods = mods.iter().any(|m| m.role != Role::Pv);
        // A hybrid: its AC side carries its battery's charge and discharge,
        // counted at the battery, so the inverter is its PV modules' DC side.
        let hybrid = storage_model || storage_mods;
        let mut from_802 = false;
        let battery_values = if hybrid {
            let mut v = Values::default();
            if let Some(m) = bat {
                v = battery(&points(c, unit, m).await?);
                from_802 = v.power.is_some();
            }
            if let Some(m) = sto {
                let s = storage(&points(c, unit, m).await?);
                fill(&mut v, s);
            }
            // Its power from 802 where it gives it, else from the storage
            // modules; its totals from them, as 802 gives none.
            let s = storage_side(&mods);
            fill(&mut v, s.clone());
            v.imported = s.imported;
            v.exported = s.exported;
            Some(v)
        } else {
            None
        };
        let ac = match map.first(&[101, 102, 103, 111, 112, 113]) {
            Some(m) => {
                let b = points(c, unit, m).await?;
                Some(if m.id < 110 {
                    inverter_int(&b)
                } else {
                    inverter_float(&b)
                })
            }
            None => None,
        };
        let mut lone_battery = None;
        match (ac, battery_values) {
            // A hybrid inverter: one device, its panels and its battery each
            // a part of their own, its AC output a reading.
            (Some(ac), Some(bv)) => {
                let solar = inverter_side(ac.clone(), &mods, Some(&bv), from_802);
                let mut t = Thing::hybrid("inverter").with(SOLAR, Kind::Inverter, solar).with(
                    BATTERY,
                    Kind::Battery,
                    bv,
                );
                t.ac = ac.exported;
                t.strings = mppt(&mods);
                things.push(t);
            }
            (Some(ac), None) => {
                let mut t = Thing::new("inverter", Kind::Inverter);
                t.values = ac;
                t.strings = mppt(&mods);
                things.push(t);
            }
            // A unit with a battery and no inverter model: the battery alone.
            (None, Some(bv)) => {
                let mut t = Thing::new("battery", Kind::Battery);
                t.values = bv;
                lone_battery = Some(t);
            }
            (None, None) => {}
        }
        if let Some(m) = map.first(&[201, 202, 203, 204, 211, 212, 213, 214]) {
            let b = points(c, unit, m).await?;
            // A meter model does not tell where the meter sits: the grid
            // point or a circuit.
            let mut t = Thing::new("meter", Kind::Meter);
            t.values = if m.id < 210 {
                meter_int(&b)
            } else {
                meter_float(&b)
            };
            things.push(t);
        }
        things.extend(lone_battery);
        // The common model names the unit's first thing; the others take
        // its maker.
        for (i, t) in things.iter_mut().enumerate() {
            if i == 0 {
                t.ident = ident.clone();
            } else {
                t.ident.maker = ident.maker.clone();
            }
        }
        Ok(things)
    }
}

#[cfg(test)]
pub mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::modbus::tests::words;

    /// A model's points, `len` registers, all "not implemented" (0xFFFF for
    /// most, as devices fill what they lack), with `set` written over them
    /// at their offsets.
    pub fn model(len: usize, set: &[(usize, &[u16])]) -> Vec<u16> {
        let mut p = vec![0xFFFF; len];
        for (off, w) in set {
            p[*off..*off + w.len()].copy_from_slice(w);
        }
        p
    }

    fn split(v: u32) -> [u16; 2] {
        [(v >> 16) as u16, v as u16]
    }

    fn f(v: f32) -> [u16; 2] {
        split(v.to_bits())
    }

    /// An inverter of model 103 by day, written from model_103.json's
    /// offsets: 1,234.5 W out (W 12345, W_SF −1), 12,345,678 Wh produced
    /// (WH 12345678 with WH_SF 0).
    pub fn inverter_103(w: i16, w_sf: i16, wh: u32, wh_sf: i16) -> Vec<u16> {
        model(
            50,
            &[
                (12, &[w as u16, w_sf as u16]),
                (22, &split(wh)),
                (24, &[wh_sf as u16]),
                (36, &[4]),
            ],
        )
    }

    /// Model 160 with two modules, their DCW at scale factor 0.
    pub fn mppt_160(a: u16, b: u16) -> Vec<u16> {
        let mut p = model(8, &[(0, &[0xFFFE, 0xFFFF, 0, 0]), (6, &[2, 0])]);
        for (i, (name, w)) in [("PV East", a), ("PV West", b)].iter().enumerate() {
            let mut m = model(20, &[(0, &[i as u16 + 1]), (11, &[*w])]);
            m[1..9].copy_from_slice(&words(name, 8));
            p.extend(m);
        }
        p
    }

    /// A meter of model 203: W (int16 at 16, W_SF at 20), TotWhExp and
    /// TotWhImp (acc32 at 36 and 44), TotWh_SF at 52.
    pub fn meter_203(w: i16, exp: u32, imp: u32, tot_sf: i16) -> Vec<u16> {
        model(
            105,
            &[
                (16, &[w as u16]),
                (20, &[0]),
                (36, &split(exp)),
                (44, &split(imp)),
                (52, &[tot_sf as u16]),
            ],
        )
    }

    /// A battery of model 802: WHRtg 10,240 Wh (1024, WHRtg_SF 1), SoC
    /// 65.0 % (650, SoC_SF −1), SoCRsvMin 20 %, ChaSt, W at W_SF 0.
    pub fn battery_802(soc: u16, cha_st: u16, w: i16) -> Vec<u16> {
        model(
            62,
            &[
                (1, &[1024]),
                // SoCMax 100 %, SoCMin 5 %.
                (5, &[1000, 50]),
                (8, &[200, soc]),
                (14, &[cha_st]),
                (20, &[3]),
                (45, &[w as u16]),
                (51, &[1]),
                // SoC_SF −1.
                (54, &[0xFFFF]),
                (61, &[0]),
            ],
        )
    }

    /// A whole map from `base`: "SunS", common, and the models given.
    pub fn map(base: u16, models: &[(u16, Vec<u16>)]) -> Vec<u16> {
        let mut regs = MARK.to_vec();
        let mut common = model(66, &[(64, &[1])]);
        common[0..16].copy_from_slice(&words("Fronius", 16));
        common[16..32].copy_from_slice(&words("Symo GEN24 10.0", 16));
        common[40..48].copy_from_slice(&words("1.30.6-1", 8));
        common[48..64].copy_from_slice(&words("34119102", 16));
        regs.extend([1, 66]);
        regs.extend(common);
        for (id, p) in models {
            regs.push(*id);
            regs.push(p.len() as u16);
            regs.extend(p);
        }
        regs.extend([END, 0]);
        let _ = base;
        regs
    }

    #[test]
    fn the_common_model_names_the_device() {
        let m = map(40000, &[]);
        let b = Block::new(0, m[4..70].to_vec());
        let i = common(&b);
        assert_eq!(i.maker, "Fronius");
        assert_eq!(i.model, "Symo GEN24 10.0");
        assert_eq!(i.version, "1.30.6-1");
        assert_eq!(i.serial, "34119102");
    }

    /// By day: producing (turned below zero), with scale factors; at night
    /// nothing; a total that wrapped is read as it stands, one not
    /// implemented is none.
    #[test]
    fn an_inverters_power_and_total_with_their_scale_factors() {
        let day = inverter_int(&Block::new(0, inverter_103(12345, -1, 12_345_678, 0)));
        assert_eq!(day.power, Some(-1234.5));
        assert_eq!(day.exported, Some(12_345_678.0));
        let kwh = inverter_int(&Block::new(0, inverter_103(23, 2, 12_346, 3)));
        assert_eq!(kwh.power, Some(-2300.0));
        assert_eq!(kwh.exported, Some(12_346_000.0));
        let night = inverter_int(&Block::new(0, inverter_103(0, 0, 12_345_700, 0)));
        assert_eq!(night.power, Some(0.0));
        // An accumulator that wrapped past 2³² starts again from a small value.
        let wrapped = inverter_int(&Block::new(0, inverter_103(100, 0, 41, 0)));
        assert_eq!(wrapped.exported, Some(41.0));
        let none = inverter_int(&Block::new(0, inverter_103(i16::MIN, 0, 0, 0)));
        assert_eq!((none.power, none.exported), (None, None));
        // A scale factor not implemented leaves its value out.
        let no_sf = inverter_int(&Block::new(0, inverter_103(100, i16::MIN, 5, 0)));
        assert_eq!(no_sf.power, None);
        let mut p = model(60, &[(20, &f(3200.5)), (30, &f(9_876_543.0))]);
        let fl = inverter_float(&Block::new(0, p.clone()));
        assert_eq!((fl.power, fl.exported), (Some(-3200.5), Some(9_876_543.0)));
        p[30..32].copy_from_slice(&[0x7FC0, 0]);
        assert_eq!(inverter_float(&Block::new(0, p)).exported, None);
    }

    /// Four modules of a hybrid, as written from model_160.json: two PV
    /// strings (3,000 and 2,000 W), the battery's charge (1,500 W) and its
    /// discharge (0 W), so that its AC output, model 103's W, is 3,500 W.
    fn hybrid_160(names: [&str; 4]) -> Vec<u16> {
        let mut p = model(8, &[(0, &[0, 0, 0, 0]), (6, &[4, 0])]);
        let w = [3000u16, 2000, 1500, 0];
        let wh = [9_000_000u32, 6_000_000, 2_290_800, 2_100_400];
        for i in 0..4 {
            let mut m = model(20, &[(0, &[i as u16 + 1]), (11, &[w[i]]), (12, &split(wh[i]))]);
            m[1..9].copy_from_slice(&words(names[i], 8));
            p.extend(m);
        }
        p
    }

    #[test]
    fn a_hybrids_storage_modules_are_its_batterys() {
        let named = modules(
            &Block::new(0, hybrid_160(["PV1", "PV2", "StCha 3", "StDisCha 4"])),
            false,
        );
        let roles: Vec<Role> = named.iter().map(|m| m.role).collect();
        assert_eq!(roles, [Role::Pv, Role::Pv, Role::Charge, Role::Discharge]);
        // The inverter is its PV side: 5,000 W, not the AC 3,500 W.
        let inv = pv_side(&named);
        assert_eq!(inv.power, Some(-5000.0));
        assert_eq!(inv.exported, Some(15_000_000.0));
        assert_eq!(mppt(&named).len(), 2);
        let bat = storage_side(&named);
        assert_eq!(bat.power, Some(1500.0));
        assert_eq!(
            (bat.imported, bat.exported),
            (Some(2_290_800.0), Some(2_100_400.0))
        );
        // Unnamed, on a unit with a storage model: modules 3 and 4 are.
        let unnamed = modules(&Block::new(0, hybrid_160(["", "", "", ""])), true);
        assert_eq!(unnamed[2].role, Role::Charge);
        assert_eq!(unnamed[3].role, Role::Discharge);
        // Without a storage model and unnamed: four strings.
        assert_eq!(
            mppt(&modules(&Block::new(0, hybrid_160(["", "", "", ""])), false)).len(),
            4
        );
        // A PV module without its energy: no total.
        let mut p = hybrid_160(["PV1", "PV2", "StCha 3", "StDisCha 4"]);
        p[8 + 12..8 + 14].copy_from_slice(&[0, 0]);
        assert_eq!(pv_side(&modules(&Block::new(0, p), false)).exported, None);
    }

    /// Four strings named PV1 to PV4 beside a storage model stay strings.
    #[test]
    fn strings_named_pv_are_never_a_batterys() {
        let m = modules(&Block::new(0, hybrid_160(["PV1", "PV2", "PV3", "PV4"])), true);
        assert_eq!(mppt(&m).len(), 4);
        assert_eq!(storage_side(&m).power, None);
        let m = modules(
            &Block::new(0, hybrid_160(["MPPT 1", "MPPT 2", "MPPT 3", "MPPT 4"])),
            true,
        );
        assert!(m.iter().all(|m| m.role == Role::Pv));
        // Any label keeps a string a string beside a model 124.
        let m = modules(&Block::new(0, hybrid_160(["DC 1", "DC 2", "DC 3", "DC 4"])), true);
        assert_eq!(mppt(&m).len(), 4);
        assert_eq!(storage_side(&m).power, None);
    }

    /// The inverter's side follows what is known of the battery's power.
    #[test]
    fn the_inverters_side_follows_the_batterys_power() {
        let ac = Values {
            power: Some(-3500.0),
            exported: Some(9_999.0),
            ..Default::default()
        };
        let bat = Values {
            power: Some(1500.0),
            ..Default::default()
        };
        // 802's W and no model 160: the AC power less the battery's, no total.
        let v = inverter_side(ac.clone(), &[], Some(&bat), true);
        assert_eq!((v.power, v.exported), (Some(-5000.0), None));
        // The battery's power unknown: the AC power, no total.
        let none = Values::default();
        let v = inverter_side(ac.clone(), &[], Some(&none), false);
        assert_eq!((v.power, v.exported), (Some(-3500.0), None));
        // No battery: as the inverter gives it.
        assert_eq!(inverter_side(ac.clone(), &[], None, false), ac);
        // A model 124 alone beside PV modules, the battery's power unknown:
        // the AC power, no total.
        let pv_only = modules(&Block::new(0, hybrid_160(["PV1", "PV2", "PV3", "PV4"])), true);
        let v = inverter_side(ac.clone(), &pv_only, Some(&Values::default()), false);
        assert_eq!((v.power, v.exported), (Some(-3500.0), None));
        // The PV modules' DC side where model 160 has them.
        let m = modules(
            &Block::new(0, hybrid_160(["PV1", "PV2", "StCha 3", "StDisCha 4"])),
            true,
        );
        let s = storage_side(&m);
        assert_eq!(inverter_side(ac, &m, Some(&s), false).power, Some(-5000.0));
    }

    #[test]
    fn strings_come_from_the_mppt_model() {
        let s = mppt(&modules(&Block::new(0, mppt_160(1650, 1200)), false));
        assert_eq!(
            s,
            [
                ("PV East".to_owned(), Some(1650.0)),
                ("PV West".to_owned(), Some(1200.0))
            ]
        );
    }

    /// A grid meter by day returning (W below zero) and at night drawing;
    /// its totals with their scale factor.
    #[test]
    fn a_meters_power_and_totals() {
        let day = meter_int(&Block::new(0, meter_203(-2500, 5_310_200, 8_123_456, 0)));
        assert_eq!(day.power, Some(-2500.0));
        assert_eq!(day.exported, Some(5_310_200.0));
        assert_eq!(day.imported, Some(8_123_456.0));
        let night = meter_int(&Block::new(0, meter_203(820, 53_102, 81_235, 2)));
        assert_eq!(night.power, Some(820.0));
        assert_eq!(night.imported, Some(8_123_500.0));
        let p = model(124, &[(26, &f(-950.0)), (58, &f(1000.0)), (66, &f(0.0))]);
        let fl = meter_float(&Block::new(0, p));
        assert_eq!(
            (fl.power, fl.exported, fl.imported),
            (Some(-950.0), Some(1000.0), None)
        );
    }

    /// A battery charging by day (802's W below zero, turned) and
    /// discharging at night, with model 124 filling what 802 lacks.
    #[test]
    fn a_batterys_charge_state_and_capacity() {
        let day = battery(&Block::new(0, battery_802(650, 4, -1500)));
        assert_eq!(day.level, Some(65.0));
        // 10,240 Wh on the nameplate, 95 % of it usable.
        assert_eq!(day.capacity, Some(9_728.0));
        let mut no_span = battery_802(650, 4, -1500);
        no_span[5] = 0xFFFF;
        assert_eq!(battery(&Block::new(0, no_span)).capacity, None);
        assert_eq!(day.reserve, Some(20.0));
        assert_eq!(day.state, Some("charging"));
        assert_eq!(day.power, Some(1500.0));
        let night = battery(&Block::new(0, battery_802(310, 3, 700)));
        assert_eq!((night.power, night.state), (Some(-700.0), Some("discharging")));
        let mut fault = battery_802(310, 3, 0);
        fault[20] = 99;
        assert_eq!(battery(&Block::new(0, fault)).state, Some("fault"));
        let s = storage(&Block::new(
            0,
            model(
                24,
                &[(5, &[15]), (6, &[987]), (9, &[5]), (19, &[0, (-1i16) as u16])],
            ),
        ));
        assert_eq!(
            (s.level, s.reserve, s.state),
            (Some(98.7), Some(15.0), Some("full"))
        );
        let mut both = Values::default();
        fill(&mut both, s);
        assert_eq!(both.level, Some(98.7));
    }
}
