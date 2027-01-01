//! Energy roles (docs/contracts/api.md, "Roles and the device tree"): what
//! each part that counts energy is to the home, the roles it may take, its
//! default role and the questions asked once for the roles never set in
//! silence, a meter's phases, the device tree and its checks, a meter
//! replaced, and the sums by roles: each level's rest and its reason, the
//! home's use, and several grid parts netted by step. The sums are pure
//! functions over each part's energy per hour or per 5-minute step, so every
//! reader of energy (the answer of `GET /energy`, a day's rollup) works them
//! out the same way.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use homesm_base::time::{HOUR, format_rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::model::{DeviceRec, Model};

/// The deepest a device tree goes: a part and at most 7 levels above it.
pub const MAX_LEVELS: usize = 8;
/// The questions listed at once, the oldest first.
pub const MAX_QUESTIONS: usize = 100;
/// The parts one question covers, and one record of an answer (a
/// micro-inverter system's per-inverter parts).
pub const MAX_QUESTION_PARTS: usize = 64;
/// The parts listed in `GET /energy/roles`, and those found and not used.
pub const MAX_LISTED: usize = 500;
/// A rest below zero within this share of its level's energy, or within
/// [`TIMING_WH`], is a matter of timing.
pub const TIMING_SHARE: f64 = 0.02;
pub const TIMING_WH: f64 = 10.0;

/// What a part is to the home's energy (`EnergyRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Grid,
    Solar,
    Battery,
    Charger,
    Consumer,
    Home,
    Gas,
    Water,
    Heat,
}

impl Role {
    pub const ALL: [Role; 9] = [
        Role::Grid,
        Role::Solar,
        Role::Battery,
        Role::Charger,
        Role::Consumer,
        Role::Home,
        Role::Gas,
        Role::Water,
        Role::Heat,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Grid => "grid",
            Role::Solar => "solar",
            Role::Battery => "battery",
            Role::Charger => "charger",
            Role::Consumer => "consumer",
            Role::Home => "home",
            Role::Gas => "gas",
            Role::Water => "water",
            Role::Heat => "heat",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// A role of electricity, which gas, water and heat are not.
    pub fn electric(self) -> bool {
        !matches!(self, Role::Gas | Role::Water | Role::Heat)
    }

    /// A role of what devices use: listed part by part (`GET /energy`'s
    /// `parts`), the top level added up when the home has no grid or home
    /// meter.
    pub fn uses(self) -> bool {
        matches!(self, Role::Consumer | Role::Charger)
    }
}

/// A device's part.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PartRef {
    pub device: String,
    pub part: String,
}

impl PartRef {
    pub fn new(device: &str, part: &str) -> PartRef {
        PartRef {
            device: device.to_owned(),
            part: part.to_owned(),
        }
    }

    pub fn json(&self) -> Json {
        json!({ "device": self.device, "part": self.part })
    }

    pub fn named(&self) -> String {
        format!("{} {}", self.device, self.part)
    }
}

/// A meter replaced, kept with the part that replaced it: the part it
/// replaced and the moment, whose hour the new part counts from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Swap {
    pub device: String,
    pub part: String,
    #[serde(with = "instant")]
    pub at: i64,
}

/// Instants as RFC 3339, as the API and the record of changes give them;
/// a number of milliseconds is read too.
mod instant {
    use serde::{Deserialize, Deserializer, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Given {
        Ms(i64),
        Text(String),
    }

    fn read(g: Given) -> Option<i64> {
        match g {
            Given::Ms(x) => Some(x),
            Given::Text(t) => homesm_base::time::parse_rfc3339(&t),
        }
    }

    pub fn serialize<S: Serializer>(t: &i64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&homesm_base::time::format_rfc3339(*t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        read(Given::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("an RFC 3339 instant"))
    }

    pub mod opt {
        use serde::{Deserialize, Deserializer, Serializer};

        pub fn serialize<S: Serializer>(t: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
            match t {
                Some(t) => super::serialize(t, s),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
            match Option::<super::Given>::deserialize(d)? {
                None => Ok(None),
                Some(g) => super::read(g)
                    .map(Some)
                    .ok_or_else(|| serde::de::Error::custom("an RFC 3339 instant")),
            }
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A part's energy settings (`PartOverride.energy`, `PartEnergy` in the
/// API): what a person set, the roles they answered "Not this one" to (or
/// cleared), a meter replaced, and a new serial its device reported. A
/// default role is not stored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartEnergy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<PartRef>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub excluded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declined: Vec<Role>,
    /// The part this one replaced: it counts from the hour of `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Swap>,
    /// Replaced by another part at this instant: it counts the hours
    /// before the instant's hour.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "instant::opt")]
    pub until: Option<i64>,
    /// When its device first reported a new serial: the question whether
    /// its meter was replaced waits since then.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "instant::opt")]
    pub new_serial: Option<i64>,
    /// A heat part's electricity: the part that counts the electricity that
    /// made its heat (energy/heat.rs), as a person set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by: Option<PartRef>,
    /// A home battery's usable capacity a person typed, in watt-hours: it
    /// wins over the device's (`energy_storage.capacity`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_wh: Option<f64>,
}

impl PartEnergy {
    pub fn is_empty(&self) -> bool {
        *self == PartEnergy::default()
    }

    /// Its settings back to the default role: what a person set goes, what
    /// answers and a replacement wrote stays.
    pub fn cleared(&self) -> PartEnergy {
        PartEnergy {
            role: None,
            parent: None,
            invert: false,
            excluded: false,
            made_by: None,
            capacity_wh: None,
            ..self.clone()
        }
    }

    /// Records a role answered "Not this one", or cleared, once.
    pub fn decline(&mut self, role: Role) {
        if !self.declined.contains(&role) {
            self.declined.push(role);
            self.declined.sort();
        }
    }

    /// As the API gives it (`PartEnergy`): its stored form but the moment a
    /// new serial came; none when nothing of it shows.
    pub fn json(&self) -> Option<Json> {
        let mut v = serde_json::to_value(self).ok()?;
        if let Some(o) = v.as_object_mut() {
            o.remove("new_serial");
        }
        v.as_object().is_some_and(|o| !o.is_empty()).then_some(v)
    }
}

// ------------------------------------------------------------------ what a part is

fn has(d: &DeviceRec, part: &str, capability: &str) -> bool {
    d.part_capability(part, capability).is_some()
}

/// An energy-from-power helper's type.
const ENERGY_HELPER: &str = "energy";

/// Whether a device's parts may count energy: a device of the home's own or
/// an energy-from-power helper; never a list, another home's device or a
/// helper of another type (which counts again what a meter counted).
pub fn may_count(d: &DeviceRec) -> bool {
    match d.module.as_str() {
        crate::lists::MODULE | crate::homes::MODULE => false,
        crate::helpers::MODULE => {
            d.helper
                .as_ref()
                .and_then(|h| h.get("type"))
                .and_then(Json::as_str)
                == Some(ENERGY_HELPER)
        }
        _ => true,
    }
}

/// The part an energy-from-power helper counts the power of.
pub fn counts(d: &DeviceRec) -> Option<PartRef> {
    if d.module != crate::helpers::MODULE || !may_count(d) {
        return None;
    }
    let input = &d.helper.as_ref()?["inputs"][0];
    Some(PartRef::new(input["device"].as_str()?, input["part"].as_str()?))
}

/// Whether an energy-from-power helper is a second one on the part it
/// counts: of two helpers on one part only the first by id counts; the
/// other is found and not used (`second_helper`).
pub fn second_helper(m: &Model, d: &DeviceRec) -> bool {
    let Some(c) = counts(d) else { return false };
    m.devices
        .values()
        .any(|h| h.id < d.id && h.home == d.home && counts(h).as_ref() == Some(&c))
}

/// Whether a part counts electricity: an energy meter (an energy-from-power
/// helper's too) or power alone.
fn electricity(d: &DeviceRec, part: &str) -> bool {
    has(d, part, "energy_meter") || has(d, part, "power_measurement")
}

/// Whether a part's EV charger counts the energy it charged.
pub fn charger_energy(d: &DeviceRec, part: &str) -> bool {
    d.part_capability(part, "ev_charger")
        .is_some_and(|c| c.values.iter().any(|v| v == "energy"))
}

/// Whether a part counts energy itself: an energy meter, or a charger's
/// energy charged.
fn counts_energy(d: &DeviceRec, part: &str) -> bool {
    has(d, part, "energy_meter") || charger_energy(d, part)
}

/// Whether a part counts by a net register (`energy_meter.net`).
pub fn net(d: &DeviceRec, part: &str) -> bool {
    d.part_capability(part, "energy_meter")
        .is_some_and(|c| c.values.iter().any(|v| v == "net"))
}

/// A part's own kind, as declared: a person's, else its module's
/// (`Part.kind`), even when it is the device's; none when neither declared
/// one (the part then takes its device's kind).
fn own_kind(d: &DeviceRec, part: &str) -> Option<String> {
    d.parts
        .get(part)
        .and_then(|o| o.kind.clone())
        .or_else(|| d.part(part).and_then(|p| p.kind.clone()))
}

/// The meter a part that measures power alone is a phase of: a part whose
/// kind nobody declared (a declared kind is its own, the device's
/// included), on a device with exactly one other part that counts energy,
/// which is that meter. None for any other part, and for a helper.
pub fn phase_of(d: &DeviceRec, part: &str) -> Option<PartRef> {
    if d.module == crate::helpers::MODULE
        || !has(d, part, "power_measurement")
        || counts_energy(d, part)
        || own_kind(d, part).is_some()
    {
        return None;
    }
    let mut meters = d
        .info
        .parts
        .iter()
        .filter(|p| p.part != part && counts_energy(d, &p.part));
    match (meters.next(), meters.next()) {
        (Some(m), None) => Some(PartRef::new(&d.id, &m.part)),
        _ => None,
    }
}

/// The roles a part may take (`fits`), in the roles' order: `grid`,
/// `solar`, `battery` and `home` a part that counts electricity (an energy
/// meter, an energy-from-power helper, or power alone, whose energy only a
/// helper on it counts); `charger` those and a charger's energy; `consumer`
/// any of those and an estimate; `battery` a home battery's store too; gas,
/// water and heat their own meter. None for a part that counts nothing.
pub fn fits(d: &DeviceRec, part: &str) -> Vec<Role> {
    if !may_count(d) || d.part(part).is_none() {
        return Vec::new();
    }
    let mut out = BTreeSet::new();
    if electricity(d, part) {
        out.extend([
            Role::Grid,
            Role::Solar,
            Role::Battery,
            Role::Charger,
            Role::Consumer,
            Role::Home,
        ]);
    }
    if charger_energy(d, part) {
        out.extend([Role::Charger, Role::Consumer]);
    }
    if d.parts.get(part).and_then(|o| o.estimate).is_some() && crate::energy::can_estimate(d, part) {
        out.insert(Role::Consumer);
    }
    for (cap, role) in [
        ("energy_storage", Role::Battery),
        ("gas_meter", Role::Gas),
        ("water_meter", Role::Water),
        ("heat_meter", Role::Heat),
    ] {
        if has(d, part, cap) {
            out.insert(role);
        }
    }
    out.into_iter().collect()
}

// ------------------------------------------------------------------ default roles and questions

/// What a rule of the default roles looks at.
#[derive(Debug, Clone, Copy)]
pub enum Look {
    /// The part's kind (its own, else its device's).
    Kind(&'static str),
    /// A capability of the part.
    Capability(&'static str),
    /// Anything the part counts of electricity, or an estimate.
    Uses,
}

/// How a rule's role comes to the part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Takes {
    /// Asked once, never set in silence: until a person answers, the part
    /// waits and counts nowhere.
    Asked,
    /// Taken by itself, as its default.
    ByItself,
    /// Taken by itself by the first such part of the home (its device added
    /// first, then the lowest id), while no part is set to the role.
    First,
}

/// A rule of the default roles: a part that looks so takes or is asked for
/// the role; one `only_while_none` only while the home has no part set to
/// that role on another device. Where the rule does not apply for that
/// reason (or a `First` rule's part is not the first), the part is found,
/// not used, `otherwise` saying why; with none, the next rule applies.
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    pub look: Look,
    pub role: Role,
    pub takes: Takes,
    pub only_while_none: bool,
    pub otherwise: Option<&'static str>,
}

const fn rule(
    look: Look,
    role: Role,
    takes: Takes,
    only_while_none: bool,
    otherwise: Option<&'static str>,
) -> Rule {
    Rule {
        look,
        role,
        takes,
        only_while_none,
        otherwise,
    }
}

/// The default roles: the first rule that applies and whose role fits the
/// part. A part that declined a role its kind or capabilities ask (or whose
/// role was cleared) is a consumer, never asked again and never found
/// (`by_rules`); a role set by a person comes before every rule.
pub const RULES: [Rule; 12] = [
    rule(
        Look::Capability("gas_meter"),
        Role::Gas,
        Takes::ByItself,
        false,
        None,
    ),
    rule(
        Look::Capability("water_meter"),
        Role::Water,
        Takes::ByItself,
        false,
        None,
    ),
    rule(
        Look::Capability("energy_storage"),
        Role::Battery,
        Takes::Asked,
        false,
        None,
    ),
    rule(
        Look::Kind("home_battery"),
        Role::Battery,
        Takes::Asked,
        false,
        None,
    ),
    rule(
        Look::Capability("ev_charger"),
        Role::Charger,
        Takes::Asked,
        false,
        None,
    ),
    rule(Look::Kind("ev_charger"), Role::Charger, Takes::Asked, false, None),
    rule(
        Look::Kind("solar_inverter"),
        Role::Solar,
        Takes::Asked,
        false,
        None,
    ),
    rule(
        Look::Kind("grid_meter"),
        Role::Grid,
        Takes::Asked,
        true,
        Some("second_grid"),
    ),
    rule(Look::Kind("power_meter"), Role::Grid, Takes::Asked, true, None),
    rule(
        Look::Kind("home_meter"),
        Role::Home,
        Takes::First,
        false,
        Some("second_home"),
    ),
    rule(Look::Uses, Role::Consumer, Takes::ByItself, false, None),
    rule(
        Look::Capability("heat_meter"),
        Role::Heat,
        Takes::ByItself,
        false,
        None,
    ),
];

/// Where a part's role comes from (`EnergyRoles.parts[].source`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// Set by a person, or by an answer.
    Set,
    /// By its capabilities.
    Default,
    /// Waiting for its question.
    Asked,
    /// A meter's phase: no role of its own, counted nowhere.
    Phase,
    /// A second grid or home meter beside the home's own: counted nowhere
    /// until a person gives it a role.
    Found,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Set => "set",
            Source::Default => "default",
            Source::Asked => "asked",
            Source::Phase => "phase",
            Source::Found => "found",
        }
    }
}

/// A part's role as it counts, and its settings: its own, or for an
/// energy-from-power helper those of the part it counts (the same meter,
/// counted once, by the helper).
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    /// None while it waits for its question, for a meter's phase, and for
    /// a part that counts nothing.
    pub role: Option<Role>,
    pub source: Source,
    /// The role its question asks, while it waits.
    pub asked: Option<Role>,
    /// The meter it is a phase of.
    pub phase_of: Option<PartRef>,
    /// Why a part found is not used: `second_grid`, `second_home`.
    pub found: Option<&'static str>,
    pub parent: Option<PartRef>,
    pub invert: bool,
    pub excluded: bool,
}

impl Effective {
    /// Whether it counts nowhere: it waits for its question, is a meter's
    /// phase, or was excluded.
    pub fn nowhere(&self) -> bool {
        self.excluded || matches!(self.source, Source::Asked | Source::Phase | Source::Found)
    }
}

/// The energy settings stored for a part.
pub fn stored<'a>(m: &'a Model, device: &str, part: &str) -> Option<&'a PartEnergy> {
    m.devices.get(device)?.parts.get(part)?.energy.as_ref()
}

/// The roles a person set on parts of a home that count, excluded parts
/// aside, with the devices that have them; and the home's first meter of
/// its own use (kind `home_meter`) that counts energy (a meter, or power
/// with an energy-from-power helper on it), which takes `home` by itself.
#[derive(Debug, Clone, Default)]
pub struct SetRoles {
    by: BTreeMap<Role, BTreeSet<String>>,
    first_home_meter: Option<PartRef>,
}

impl SetRoles {
    pub fn of(m: &Model, home: &str) -> SetRoles {
        let mut by: BTreeMap<Role, BTreeSet<String>> = BTreeMap::new();
        let mut devices: Vec<&DeviceRec> = m.devices.values().filter(|d| d.home == home).collect();
        devices.sort_by(|a, b| a.added.cmp(&b.added).then_with(|| a.id.cmp(&b.id)));
        // The parts an energy-from-power helper counts the power of.
        let helped: BTreeSet<PartRef> = devices.iter().filter_map(|d| counts(d)).collect();
        let mut first_home_meter = None;
        for d in devices {
            for o in d.parts.values() {
                if let Some(r) = o.energy.as_ref().filter(|e| !e.excluded).and_then(|e| e.role) {
                    by.entry(r).or_default().insert(d.id.clone());
                }
            }
            if first_home_meter.is_none() && may_count(d) {
                first_home_meter = d
                    .info
                    .parts
                    .iter()
                    .find(|p| {
                        let pe = d.parts.get(&p.part).and_then(|o| o.energy.as_ref());
                        d.part_kind(&p.part) == "home_meter"
                            && pe.is_none_or(|e| {
                                e.role.is_none() && !e.excluded && !e.declined.contains(&Role::Home)
                            })
                            && fits(d, &p.part).contains(&Role::Home)
                            && phase_of(d, &p.part).is_none()
                            // It counts energy: a meter of its own, or a
                            // helper on its power.
                            && (counts_energy(d, &p.part) || helped.contains(&PartRef::new(&d.id, &p.part)))
                    })
                    .map(|p| PartRef::new(&d.id, &p.part));
            }
        }
        SetRoles { by, first_home_meter }
    }

    /// Whether a device other than `device` has a part set to `role`.
    pub fn elsewhere(&self, role: Role, device: &str) -> bool {
        self.by.get(&role).is_some_and(|d| d.iter().any(|x| x != device))
    }

    /// Whether any part is set to `role`.
    fn any(&self, role: Role) -> bool {
        self.by.contains_key(&role)
    }
}

/// What the rules give a part with no role set.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ByRules {
    Takes(Role),
    Asked(Role),
    Found(&'static str),
    Nothing,
}

/// The role a part's rules give it with no role set: by itself, asked
/// (never one it `declined`), or found and not used; none for a part that
/// counts nothing. Without `set`, a rule applies whatever the home holds.
fn by_rules(d: &DeviceRec, part: &str, declined: &[Role], set: Option<&SetRoles>) -> ByRules {
    let fits = fits(d, part);
    let applies = |r: &Rule| {
        let looks = match r.look {
            Look::Kind(k) => d.part_kind(part) == k,
            Look::Capability(c) => has(d, part, c),
            Look::Uses => fits.contains(&Role::Consumer),
        };
        looks && fits.contains(&r.role)
    };
    // A role its kind asks that it declined (or whose role was cleared):
    // a consumer, never asked again, never found.
    if RULES
        .iter()
        .any(|r| r.takes == Takes::Asked && applies(r) && declined.contains(&r.role))
    {
        return if fits.contains(&Role::Consumer) {
            ByRules::Takes(Role::Consumer)
        } else {
            ByRules::Nothing
        };
    }
    for r in RULES {
        if !applies(&r) {
            continue;
        }
        let held = match (set, r.takes) {
            (None, _) => false,
            // No part of the home takes the role, and none could by itself
            // (a home meter that counts no energy): the next rule applies.
            (Some(s), Takes::First) if !s.any(r.role) && s.first_home_meter.is_none() => continue,
            (Some(s), Takes::First) => s.any(r.role) || s.first_home_meter != Some(PartRef::new(&d.id, part)),
            (Some(s), _) => r.only_while_none && s.elsewhere(r.role, &d.id),
        };
        if held {
            match r.otherwise {
                Some(why) => return ByRules::Found(why),
                None => continue,
            }
        }
        match r.takes {
            Takes::Asked => return ByRules::Asked(r.role),
            Takes::ByItself | Takes::First => return ByRules::Takes(r.role),
        }
    }
    ByRules::Nothing
}

/// The role a part's kind or capabilities ask, whatever the home holds and
/// whatever it declined: what clearing its role declines.
pub fn would_ask(d: &DeviceRec, part: &str) -> Option<Role> {
    if phase_of(d, part).is_some() {
        return None;
    }
    match by_rules(d, part, &[], None) {
        ByRules::Asked(r) => Some(r),
        _ => None,
    }
}

/// A part's own role, from its settings `pe` and the rules, in a home with
/// the roles `set` already.
pub fn own(d: &DeviceRec, part: &str, pe: Option<&PartEnergy>, set: &SetRoles) -> Effective {
    let mut e = Effective {
        role: None,
        source: Source::Default,
        asked: None,
        phase_of: None,
        found: None,
        parent: pe.and_then(|p| p.parent.clone()),
        invert: pe.is_some_and(|p| p.invert),
        excluded: pe.is_some_and(|p| p.excluded),
    };
    if let Some(r) = pe.and_then(|p| p.role) {
        e.role = Some(r);
        e.source = Source::Set;
        return e;
    }
    if let Some(m) = phase_of(d, part) {
        e.source = Source::Phase;
        e.phase_of = Some(m);
        return e;
    }
    let declined = pe.map(|p| p.declined.as_slice()).unwrap_or_default();
    match by_rules(d, part, declined, Some(set)) {
        ByRules::Takes(r) => e.role = Some(r),
        ByRules::Asked(r) => {
            e.source = Source::Asked;
            e.asked = Some(r);
        }
        ByRules::Found(why) => {
            e.source = Source::Found;
            e.found = Some(why);
        }
        ByRules::Nothing => {}
    }
    e
}

/// A part's role as it counts, the settings of each part read by `pe_of`:
/// an energy-from-power helper has the settings of the part it counts.
pub fn effective_with(
    m: &Model,
    d: &DeviceRec,
    part: &str,
    set: &SetRoles,
    pe_of: &dyn Fn(&str, &str) -> Option<PartEnergy>,
) -> Effective {
    if second_helper(m, d) {
        return Effective {
            role: None,
            source: Source::Found,
            asked: None,
            phase_of: None,
            found: Some("second_helper"),
            parent: None,
            invert: false,
            excluded: false,
        };
    }
    if let Some(c) = counts(d)
        && let Some(cd) = m.devices.get(&c.device)
        && cd.part(&c.part).is_some()
    {
        let mut theirs = own(cd, &c.part, pe_of(&c.device, &c.part).as_ref(), set);
        // A part that counts nothing of its own is counted by its helper:
        // a consumer by default.
        if theirs.role.is_none() && theirs.source == Source::Default {
            theirs.role = Some(Role::Consumer);
        }
        return theirs;
    }
    own(d, part, pe_of(&d.id, part).as_ref(), set)
}

/// A part's role as it counts, as the model holds the settings.
pub fn effective(m: &Model, d: &DeviceRec, part: &str, set: &SetRoles) -> Effective {
    effective_with(m, d, part, set, &|dev, p| stored(m, dev, p).cloned())
}

/// The roles set in each home ([`SetRoles`]), built once for a batch of
/// readings or descriptions, not for each reading.
#[derive(Debug, Default)]
pub struct HomesRoles(HashMap<String, SetRoles>);

impl HomesRoles {
    /// The roles set in `home`, built at its first use in the batch.
    pub fn of(&mut self, m: &Model, home: &str) -> &SetRoles {
        self.0
            .entry(home.to_owned())
            .or_insert_with(|| SetRoles::of(m, home))
    }
}

/// A part's role, set or by itself, as its home holds it now; for an
/// energy-from-power helper, the part's it counts.
fn role_now(m: &Model, homes: &mut HomesRoles, device: &str, part: &str) -> Option<Role> {
    let d = m.devices.get(device)?;
    let (d, part) = match counts(d).and_then(|c| m.devices.get(&c.device).map(|cd| (cd, c.part))) {
        Some((cd, cp)) => (cd, cp),
        None => (d, part.to_owned()),
    };
    match stored(m, &d.id, &part) {
        Some(e) if e.role.is_some() => e.role,
        // Only a home meter takes a role of the mains by itself.
        pe if d.part_kind(&part) == "home_meter" => own(d, &part, pe, homes.of(m, &d.home)).role,
        _ => None,
    }
}

/// A grid or home part's role, set or by itself (or a helper on one's):
/// which of the main fuse's limits its totals take (energy/phases.rs).
pub fn mains_role(m: &Model, homes: &mut HomesRoles, device: &str, part: &str) -> Option<Role> {
    role_now(m, homes, device, part).filter(|r| matches!(r, Role::Grid | Role::Home))
}

/// Whether a device described anew says a new serial: one given where
/// another was ([`new_serial`]).
pub fn serial_changed(before: &homesm_protocol::Device, after: &homesm_protocol::Device) -> bool {
    match (serial_of(before), serial_of(after)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

fn serial_of(i: &homesm_protocol::Device) -> Option<&str> {
    i.identifiers
        .iter()
        .find(|x| x.scheme == "serial" && !x.value.is_empty())
        .map(|x| x.value.as_str())
}

/// The parts of a device a new serial asks `replaced` for: those with a
/// role of the home's balance, set or by itself.
pub fn serial_parts(m: &Model, homes: &mut HomesRoles, device: &str) -> Vec<String> {
    let Some(d) = m.devices.get(device) else {
        return Vec::new();
    };
    d.info
        .parts
        .iter()
        .filter(|p| role_now(m, homes, device, &p.part).is_some_and(|r| r != Role::Consumer && r.electric()))
        .map(|p| p.part.clone())
        .collect()
}

/// A question waiting for an answer (`EnergyRoles.questions`): one per
/// device and role asked, covering each of its parts asked it; `replaced`
/// one part each.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub device: String,
    pub parts: Vec<String>,
    /// `grid`, `solar`, `battery`, `charger` or `replaced`.
    pub ask: &'static str,
    pub since: i64,
}

impl Question {
    pub fn json(&self) -> Json {
        json!({ "device": self.device, "parts": self.parts, "ask": self.ask, "since": format_rfc3339(self.since) })
    }
}

/// The questions of a home, the oldest first, at most [`MAX_QUESTIONS`].
pub fn questions(m: &Model, home: &str) -> Vec<Question> {
    let mut out = all_questions(m, home);
    out.truncate(MAX_QUESTIONS);
    out
}

/// Every question of a home, the oldest first: each device's parts waiting
/// for a role (since the device was added), and each role part whose device
/// reported a new serial (since that moment).
pub fn all_questions(m: &Model, home: &str) -> Vec<Question> {
    let set = SetRoles::of(m, home);
    let mut out: Vec<Question> = Vec::new();
    for d in m
        .devices
        .values()
        .filter(|d| d.home == home && may_count(d) && counts(d).is_none())
    {
        let mut asked: BTreeMap<Role, Vec<String>> = BTreeMap::new();
        for p in &d.info.parts {
            let pe = d.parts.get(&p.part).and_then(|o| o.energy.as_ref());
            let e = own(d, &p.part, pe, &set);
            if let Some(r) = e.asked {
                let parts = asked.entry(r).or_default();
                if parts.len() < MAX_QUESTION_PARTS {
                    parts.push(p.part.clone());
                }
            }
            // One `replaced` question at a time for a device.
            if let Some(t) = pe.and_then(|x| x.new_serial).filter(|_| e.role.is_some())
                && !out.iter().any(|q| q.device == d.id && q.ask == "replaced")
            {
                out.push(Question {
                    device: d.id.clone(),
                    parts: vec![p.part.clone()],
                    ask: "replaced",
                    since: t,
                });
            }
        }
        for (r, parts) in asked {
            out.push(Question {
                device: d.id.clone(),
                parts,
                ask: r.as_str(),
                since: d.added,
            });
        }
    }
    out.sort_by(|a, b| a.since.cmp(&b.since).then_with(|| a.device.cmp(&b.device)));
    out
}

/// A device described anew: a role part (`parts`, [`serial_parts`]) whose
/// device's serial changed waits for the question whether its meter was
/// replaced, from `now`. Whether any part's settings changed.
pub fn new_serial(d: &mut DeviceRec, info: &homesm_protocol::Device, now: i64, parts: &[String]) -> bool {
    // A serial that goes away is no new one: only a serial given where
    // another was.
    if !serial_changed(&d.info, info) {
        return false;
    }
    let mut changed = false;
    for part in parts {
        let e = d
            .parts
            .entry(part.clone())
            .or_default()
            .energy
            .get_or_insert_with(PartEnergy::default);
        if e.new_serial.is_none() {
            e.new_serial = Some(now);
            changed = true;
        }
    }
    changed
}

/// The start of the hour `t` is in.
pub fn hour_of(t: i64) -> i64 {
    t - t.rem_euclid(HOUR)
}

// ------------------------------------------------------------------ a change and its checks

/// The settings of a change as `PATCH /devices/{id}` gives them for a part
/// (`parts.<part>.energy`), over those it has: null clears what a person
/// set; an object replaces the fields it names. A role cleared that the
/// part's kind asks is recorded as declined, so it takes `consumer` and is
/// not asked again. With whether it changes what needs `configure` of the
/// home (role, parent, excluded). None when nothing is left.
pub fn changed(
    cur: Option<&PartEnergy>,
    d: &DeviceRec,
    part: &str,
    v: &Json,
) -> Result<(Option<PartEnergy>, bool), ApiError> {
    let field = format!("/parts/{part}/energy");
    if counts(d).is_some() {
        return Err(ApiError::invalid(
            field,
            "a helper's energy settings are those of the part it counts: set them on that part",
        ));
    }
    let base = cur.cloned().unwrap_or_default();
    let (mut next, home) = if v.is_null() {
        (
            base.cleared(),
            base.role.is_some() || base.parent.is_some() || base.excluded || base.made_by.is_some(),
        )
    } else {
        fields(base, d, part, v, &field)?
    };
    // A role cleared that the part's kind asks is answered: declined.
    if next.role.is_none()
        && cur.is_some_and(|c| c.role.is_some())
        && let Some(r) = would_ask(d, part)
    {
        next.decline(r);
    }

    Ok(((!next.is_empty()).then_some(next), home))
}

/// The fields of a change's object, over `next`.
fn fields(
    mut next: PartEnergy,
    d: &DeviceRec,
    part: &str,
    v: &Json,
    field: &str,
) -> Result<(PartEnergy, bool), ApiError> {
    let Some(o) = v.as_object() else {
        return Err(ApiError::invalid(
            field,
            "an object of the part's energy settings, or null",
        ));
    };
    let mut home = false;
    let a_part = || ApiError::invalid(format!("{field}/parent"), "a part: {device, part}, or null");
    for (k, x) in o {
        match k.as_str() {
            "role" => {
                home = true;
                next.role = match x {
                    Json::Null => None,
                    Json::String(s) => {
                        let r = Role::parse(s)
                            .ok_or_else(|| ApiError::invalid(format!("{field}/role"), "no such role"))?;
                        let fits = fits(d, part);
                        if !fits.contains(&r) {
                            let may: Vec<&str> = fits.iter().map(|r| r.as_str()).collect();
                            return Err(ApiError::invalid(
                                format!("{field}/role"),
                                if may.is_empty() {
                                    "this part counts no energy, so it takes no role".to_owned()
                                } else {
                                    format!(
                                        "this part cannot be {}: it may be {}",
                                        r.as_str(),
                                        may.join(", ")
                                    )
                                },
                            ));
                        }
                        Some(r)
                    }
                    _ => return Err(ApiError::invalid(format!("{field}/role"), "a role, or null")),
                };
            }
            "parent" => {
                home = true;
                next.parent = match x {
                    Json::Null => None,
                    Json::Object(p) => match (
                        p.get("device").and_then(Json::as_str),
                        p.get("part").and_then(Json::as_str),
                    ) {
                        (Some(dv), Some(pt)) if p.len() == 2 => Some(PartRef::new(dv, pt)),
                        _ => return Err(a_part()),
                    },
                    _ => return Err(a_part()),
                };
            }
            "made_by" => {
                home = true;
                let a_part =
                    || ApiError::invalid(format!("{field}/made_by"), "a part: {device, part}, or null");
                next.made_by = match x {
                    Json::Null => None,
                    Json::Object(p) => match (
                        p.get("device").and_then(Json::as_str),
                        p.get("part").and_then(Json::as_str),
                    ) {
                        (Some(dv), Some(pt)) if p.len() == 2 => Some(PartRef::new(dv, pt)),
                        _ => return Err(a_part()),
                    },
                    _ => return Err(a_part()),
                };
            }
            "invert" => {
                next.invert = x
                    .as_bool()
                    .ok_or_else(|| ApiError::invalid(format!("{field}/invert"), "true or false"))?;
            }
            "excluded" => {
                home = true;
                next.excluded = x
                    .as_bool()
                    .ok_or_else(|| ApiError::invalid(format!("{field}/excluded"), "true or false"))?;
            }
            "declined" | "replaces" | "until" => {
                return Err(ApiError::invalid(
                    format!("{field}/{k}"),
                    "written by the answers to the questions and by replacing a meter",
                ));
            }
            other => {
                return Err(ApiError::invalid(
                    format!("{field}/{other}"),
                    "a part's energy settings are its role, parent, invert, excluded and made_by",
                ));
            }
        }
    }
    Ok((next, home))
}

/// Whether a part of role `child` may have a parent of role `parent`: the
/// same role, or for a consumer or a charger a consumer part (a circuit).
pub fn parent_fits(child: Role, parent: Role) -> bool {
    child == parent || (child.uses() && parent == Role::Consumer)
}

/// The checks of the device tree as changes in `overlay` would leave it, for
/// the parts changed: a parent of the same home that counts energy, with a
/// role it fits; parts below that still fit; no cycle (named in the
/// message); at most [`MAX_LEVELS`] levels. Refused `invalid` at the part.
pub fn check_tree(
    m: &Model,
    home: &str,
    overlay: &HashMap<PartRef, Option<PartEnergy>>,
    parts: &[PartRef],
) -> Result<(), ApiError> {
    let pe_of = |dev: &str, part: &str| -> Option<PartEnergy> {
        match overlay.get(&PartRef::new(dev, part)) {
            Some(x) => x.clone(),
            None => stored(m, dev, part).cloned(),
        }
    };
    let set = SetRoles::of(m, home);
    let role_of = |r: &PartRef| -> Option<Role> {
        let d = m.devices.get(&r.device)?;
        effective_with(m, d, &r.part, &set, &pe_of).role
    };
    // A helper is the part it counts: one meter.
    let canon = |r: PartRef| -> PartRef { m.devices.get(&r.device).and_then(counts).unwrap_or(r) };
    let parent_of = |r: &PartRef| pe_of(&r.device, &r.part).and_then(|e| e.parent).map(canon);
    // Every part of the home and the part above it, with the changes.
    let mut below: HashMap<PartRef, Vec<PartRef>> = HashMap::new();
    for d in m.devices.values().filter(|d| d.home == home) {
        let ids: BTreeSet<&str> = d
            .parts
            .keys()
            .map(String::as_str)
            .chain(
                overlay
                    .keys()
                    .filter(|k| k.device == d.id)
                    .map(|k| k.part.as_str()),
            )
            .collect();
        for p in ids {
            let r = PartRef::new(&d.id, p);
            if let Some(up) = parent_of(&r) {
                below.entry(up).or_default().push(r);
            }
        }
    }
    for at in parts {
        let field = format!("/parts/{}/energy", at.part);
        let role = role_of(at);
        // A heat part's electricity: a part of the home with an electricity
        // role, on a heat part only.
        if let Some(by) = pe_of(&at.device, &at.part).and_then(|e| e.made_by) {
            let by = canon(by);
            let at_field = format!("{field}/made_by");
            if role != Some(Role::Heat) {
                return Err(ApiError::invalid(
                    at_field,
                    "only a heat part is paired with the electricity that made its heat",
                ));
            }
            let home_part = m.devices.get(&by.device).is_some_and(|d| d.home == home);
            if !home_part || !role_of(&by).is_some_and(Role::electric) {
                return Err(ApiError::invalid(
                    at_field,
                    format!("{} is no part of the home that counts electricity", by.named()),
                ));
            }
        }
        if let Some(up) = parent_of(at) {
            check_parent(m, home, at, &up, role, role_of(&up), &field)?;
            // No cycle: up the chain, never back to the part.
            let mut chain = vec![at.clone(), up.clone()];
            let mut next = parent_of(&up);
            while let Some(n) = next {
                if n == *at {
                    chain.push(n);
                    let named: Vec<String> = chain.iter().map(PartRef::named).collect();
                    return Err(ApiError::invalid(
                        format!("{field}/parent"),
                        format!("a cycle: {}", named.join(" → ")),
                    ));
                }
                if chain.contains(&n) || chain.len() > MAX_LEVELS + 1 {
                    break;
                }
                next = parent_of(&n);
                chain.push(n);
            }
        }
        // The parts below it still fit its role.
        for c in below.get(at).into_iter().flatten() {
            match (role_of(c), role) {
                (Some(cr), Some(r)) if !parent_fits(cr, r) => {
                    return Err(ApiError::invalid(
                        field,
                        format!(
                            "{} is below it as a {} part, which a {} part cannot hold: move it first",
                            c.named(),
                            cr.as_str(),
                            r.as_str()
                        ),
                    ));
                }
                (_, None) => {
                    return Err(ApiError::invalid(
                        field,
                        format!("{} is below it: move it first", c.named()),
                    ));
                }
                _ => {}
            }
        }
        // At most MAX_LEVELS levels: the levels above it, it, and below.
        let mut up = 0;
        let mut seen = vec![at.clone()];
        let mut next = parent_of(at);
        while let Some(n) = next {
            if seen.contains(&n) || up > MAX_LEVELS {
                break;
            }
            up += 1;
            next = parent_of(&n);
            seen.push(n);
        }
        let height = height_below(&below, at, 0);
        if up + 1 + height > MAX_LEVELS {
            return Err(ApiError::invalid(
                format!("{field}/parent"),
                format!("a device tree has at most {MAX_LEVELS} levels"),
            ));
        }
    }
    Ok(())
}

/// The checks of one part's parent: a part of the same home that counts
/// energy, not itself, whose role the part's fits.
fn check_parent(
    m: &Model,
    home: &str,
    at: &PartRef,
    up: &PartRef,
    role: Option<Role>,
    parent_role: Option<Role>,
    field: &str,
) -> Result<(), ApiError> {
    let pd = m.devices.get(&up.device).filter(|d| d.home == home);
    if pd.is_none_or(|d| fits(d, &up.part).is_empty()) {
        return Err(ApiError::invalid(
            format!("{field}/parent"),
            "no part of this home that counts energy",
        ));
    }
    if up == at {
        return Err(ApiError::invalid(
            format!("{field}/parent"),
            "a part is not its own parent",
        ));
    }
    let Some(child) = role else {
        return Err(ApiError::invalid(
            format!("{field}/parent"),
            "a part with no role yet has no parent",
        ));
    };
    match parent_role {
        Some(p) if parent_fits(child, p) => Ok(()),
        Some(p) => Err(ApiError::invalid(
            format!("{field}/parent"),
            format!(
                "a {c} part's parent is a {c} part{}, not a {} part",
                if child.uses() && child != Role::Consumer {
                    " or a consumer part"
                } else {
                    ""
                },
                p.as_str(),
                c = child.as_str(),
            ),
        )),
        None => Err(ApiError::invalid(
            format!("{field}/parent"),
            "the parent part has no role yet",
        )),
    }
}

/// How many levels lie below a part, at most [`MAX_LEVELS`] + 1 looked at.
fn height_below(below: &HashMap<PartRef, Vec<PartRef>>, at: &PartRef, depth: usize) -> usize {
    if depth > MAX_LEVELS {
        return 0;
    }
    below
        .get(at)
        .into_iter()
        .flatten()
        .map(|c| 1 + height_below(below, c, depth + 1))
        .max()
        .unwrap_or(0)
}

// ------------------------------------------------------------------ the sums

/// Why a rest is below zero (`EnergyRestReason`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// The estimated parts below alone make it so.
    EstimatesHigh,
    /// Within 2 % of the level's energy, or 10 Wh.
    Timing,
    /// At the home: a part waits for its question, or energy was returned
    /// with no solar or battery part.
    MissingSource,
    MetersDisagree,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::EstimatesHigh => "estimates_high",
            Reason::Timing => "timing",
            Reason::MissingSource => "missing_source",
            Reason::MetersDisagree => "meters_disagree",
        }
    }
}

/// The reason of a rest below zero: `rest` of a level of `level` Wh, of
/// which `unestimated` is the level less its measured parts below (not
/// below zero: the estimates alone make the rest so); `missing` whether a
/// source is missing (at the home only).
pub fn reason(rest: f64, level: f64, unestimated: f64, missing: bool) -> Reason {
    if unestimated >= 0.0 {
        Reason::EstimatesHigh
    } else if -rest <= (TIMING_SHARE * level.abs()).max(TIMING_WH) {
        Reason::Timing
    } else if missing {
        Reason::MissingSource
    } else {
        Reason::MetersDisagree
    }
}

/// A rest and its reason when it is below zero: `level` less the parts
/// below, `measured` and `estimated`. Never clamped.
pub fn rest(level: f64, measured: f64, estimated: f64, missing: bool) -> (f64, Option<Reason>) {
    let r = level - measured - estimated;
    let why = (r < -1e-9).then(|| reason(r, level, level - measured, missing));
    (r, why)
}

/// The meters of an answer's parts: each part counted itself, and the
/// energy-from-power helpers by the part they count. A parent names a
/// part: the part itself when it is counted, else the helper that counts
/// it (one meter).
#[derive(Debug, Clone, Default)]
pub struct Meters {
    own: BTreeSet<PartRef>,
    helpers: HashMap<PartRef, PartRef>,
}

impl Meters {
    /// From each part counted and, for a helper, the part it counts.
    pub fn of<'a>(parts: impl IntoIterator<Item = (PartRef, Option<&'a PartRef>)>) -> Meters {
        let mut m = Meters::default();
        for (at, counts) in parts {
            if let Some(c) = counts {
                m.helpers.entry(c.clone()).or_insert_with(|| at.clone());
            }
            m.own.insert(at);
        }
        m
    }

    /// The part a reference stands for: itself when counted, else its
    /// helper, else as it is.
    pub fn resolve(&self, r: &PartRef) -> PartRef {
        if self.own.contains(r) {
            return r.clone();
        }
        self.helpers.get(r).cloned().unwrap_or_else(|| r.clone())
    }
}

/// The swaps of an answer's parts: each part replaced, with the part that
/// replaced it and the hour from which.
#[derive(Debug, Clone, Default)]
pub struct Swaps(HashMap<PartRef, (PartRef, i64)>);

/// The longest chain of replacements followed.
const MAX_SWAPS: usize = 16;

impl Swaps {
    /// From each part, the part it replaced and from which hour, and
    /// whether it is a helper: a new part with a meter of its own resolves
    /// to its meter, not to its helper.
    pub fn of<'a>(
        parts: impl IntoIterator<Item = (PartRef, Option<&'a PartRef>, Option<i64>, bool)>,
        meters: &Meters,
    ) -> Swaps {
        let mut by: HashMap<PartRef, (PartRef, i64, bool)> = HashMap::new();
        for (at, replaces, from, helper) in parts {
            let (Some(old), Some(from)) = (replaces, from) else {
                continue;
            };
            let old = meters.resolve(old);
            match by.get(&old) {
                Some((_, _, false)) if helper => {}
                _ => {
                    by.insert(old, (at, from, helper));
                }
            }
        }
        Swaps(by.into_iter().map(|(k, (v, f, _))| (k, (v, f))).collect())
    }

    /// The part a parent stands for in the hour `hour`: the part of its
    /// chain of replacements in force then.
    pub fn parent_in<'a>(&'a self, parent: &'a PartRef, hour: i64) -> &'a PartRef {
        let mut p = parent;
        for _ in 0..MAX_SWAPS {
            match self.0.get(p) {
                Some((next, from)) if hour >= *from => p = next,
                _ => break,
            }
        }
        p
    }
}

/// One part of a device tree: its energy each hour, measured or estimated,
/// and the part above it (resolved to its meter, [`Meters::resolve`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub at: PartRef,
    pub parent: Option<PartRef>,
    /// Its hours with energy, oldest first.
    pub hours: Vec<(i64, f64)>,
    pub estimated: bool,
}

/// A part's place in its tree as a person sees it: of each of its hours (as
/// its node gives them) whether it counts at the top for them; for a part
/// with parts below it that they see, its rest and the reason of a rest
/// below zero, and the first hour of a part below it they see; and the part
/// above it they see, in its last hour inside one (with no energy in the
/// period, at the period's end).
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub top: Vec<bool>,
    pub rest: Option<(f64, Option<Reason>)>,
    pub under: Option<PartRef>,
    pub first_below: Option<i64>,
}

impl Level {
    /// Whether it counts at the top in every hour.
    pub fn at_top(&self) -> bool {
        self.top.iter().all(|t| *t)
    }
}

/// The device tree of a home's parts, worked out from every part whoever
/// asks: a part is inside its parent's part in force each hour (its chain
/// of replacements, `swaps`), at the top where that part is not among the
/// nodes (its device gone), or where its chain comes back to it or goes
/// beyond [`MAX_LEVELS`]. What a person may see applies last ([`Tree::view`]).
pub struct Tree<'a> {
    nodes: &'a [Node],
    swaps: &'a Swaps,
    at: HashMap<&'a PartRef, usize>,
}

impl<'a> Tree<'a> {
    pub fn of(nodes: &'a [Node], swaps: &'a Swaps) -> Tree<'a> {
        Tree {
            nodes,
            swaps,
            at: nodes.iter().enumerate().map(|(i, n)| (&n.at, i)).collect(),
        }
    }

    /// The node right above `i` in `hour`, cycles not judged.
    fn step(&self, i: usize, hour: i64) -> Option<usize> {
        let p = self.nodes[i].parent.as_ref()?;
        self.at
            .get(self.swaps.parent_in(p, hour))
            .copied()
            .filter(|j| *j != i)
    }

    /// Whether `i`'s chain in `hour` does not end: it comes back to `i`, or
    /// goes beyond [`MAX_LEVELS`].
    fn endless(&self, i: usize, hour: i64) -> bool {
        let mut j = i;
        for _ in 0..=MAX_LEVELS {
            match self.step(j, hour) {
                Some(k) if k == i => return true,
                Some(k) => j = k,
                None => return false,
            }
        }
        true
    }

    /// The node `i` is right inside in `hour`; none at the top.
    pub fn up(&self, i: usize, hour: i64) -> Option<usize> {
        if self.endless(i, hour) {
            return None;
        }
        self.step(i, hour)
    }

    /// The nearest node above `i` in `hour` that is `shown`; none when no
    /// part above it is.
    fn shown_above(&self, i: usize, hour: i64, shown: &[bool]) -> Option<usize> {
        if self.endless(i, hour) {
            return None;
        }
        let mut j = i;
        for _ in 0..=MAX_LEVELS {
            j = self.step(j, hour)?;
            if shown.get(j).copied().unwrap_or(false) {
                return Some(j);
            }
        }
        None
    }

    /// The parts `shown` to a person, each node's [`Level`]: a part they see
    /// is inside the nearest part above it they see, and at the top in the
    /// hours they see none above it, the energy of the parts between inside
    /// the rest without a name; a part they do not see counts at no level.
    /// `end` is the period's last hour, for a part with no energy in it.
    pub fn view(&self, shown: &[bool], end: i64) -> Vec<Level> {
        let n = self.nodes.len();
        // Below each node: measured, estimated, any, and the first hour.
        let mut kids: Vec<(f64, f64, bool)> = vec![(0.0, 0.0, false); n];
        let mut first_below: Vec<Option<i64>> = vec![None; n];
        let mut levels: Vec<Level> = Vec::with_capacity(n);
        for (i, node) in self.nodes.iter().enumerate() {
            let seen = shown.get(i).copied().unwrap_or(false);
            let mut top = Vec::with_capacity(node.hours.len());
            let mut under = None;
            for &(hour, e) in &node.hours {
                match seen.then(|| self.shown_above(i, hour, shown)).flatten() {
                    Some(j) => {
                        let k = &mut kids[j];
                        if node.estimated {
                            k.1 += e;
                        } else {
                            k.0 += e;
                        }
                        k.2 = true;
                        first_below[j] = Some(first_below[j].map_or(hour, |f| f.min(hour)));
                        under = Some(j);
                        top.push(false);
                    }
                    None => top.push(seen),
                }
            }
            if node.hours.is_empty() && seen {
                under = self.shown_above(i, end, shown);
            }
            levels.push(Level {
                top,
                rest: None,
                under: under.map(|j| self.nodes[j].at.clone()),
                first_below: None,
            });
        }
        for (i, l) in levels.iter_mut().enumerate() {
            l.first_below = first_below[i];
            let wh: f64 = self.nodes[i].hours.iter().map(|h| h.1).sum();
            l.rest = kids[i].2.then(|| rest(wh, kids[i].0, kids[i].1, false));
        }
        levels
    }
}

/// Nesting within a role, among the parts of the home's balance: a part
/// right below a part of its own role (grid under grid, a string under its
/// inverter) is inside it, its parent followed through the chain of
/// replacements each hour; each role's sums take its top level.
pub struct RoleNesting<'a> {
    parts: &'a [(PartRef, Role, Option<PartRef>)],
    swaps: &'a Swaps,
    role_at: HashMap<&'a PartRef, Role>,
}

impl<'a> RoleNesting<'a> {
    /// Of `(the part, its role, its parent resolved)`.
    pub fn of(parts: &'a [(PartRef, Role, Option<PartRef>)], swaps: &'a Swaps) -> RoleNesting<'a> {
        RoleNesting {
            parts,
            swaps,
            role_at: parts.iter().map(|(p, r, _)| (p, *r)).collect(),
        }
    }

    /// Whether part `k` is inside a part of its own role in `hour`.
    pub fn inside(&self, k: usize, hour: i64) -> bool {
        let Some((at, role, Some(up))) = self.parts.get(k) else {
            return false;
        };
        let up = self.swaps.parent_in(up, hour);
        up != at && self.role_at.get(up) == Some(role)
    }
}

/// One hour's streams of the home, in watt-hours.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Flows {
    pub drawn: f64,
    pub returned: f64,
    pub produced: f64,
    pub charged: f64,
    pub discharged: f64,
    pub from_car: f64,
}

impl Flows {
    /// The home's use: drawn + produced + discharged + from the car −
    /// returned − charged, exact in each hour.
    pub fn home(&self) -> f64 {
        self.drawn + self.produced + self.discharged + self.from_car - self.returned - self.charged
    }
}

/// A grid part's energy in an hour: into the part (`imported`, after
/// `invert`) and out of it, and by 5-minute step when the steps hold the
/// hour's energy.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridPart {
    pub drawn: f64,
    pub returned: f64,
    pub steps: Option<BTreeMap<i64, (f64, f64)>>,
}

/// What the home drew from the grid and returned to it in an hour, and
/// whether several parts were netted: the parts with energy in the hour
/// alone; one part as it counted; several with
/// each step's net energy (imported less exported) added (by 5-minute step
/// when every part has its steps, else by the hour) before it is split into
/// drawn and returned, as a netting meter counts; apart (`phases_apart`),
/// each way on its own.
pub fn grid_hour(parts: &[GridPart], apart: bool) -> (f64, f64, bool) {
    // A part with no energy in the hour (outside its span) is not in it.
    let parts: Vec<&GridPart> = parts
        .iter()
        .filter(|p| p.drawn != 0.0 || p.returned != 0.0)
        .collect();
    let each = |f: fn(&GridPart) -> f64| parts.iter().map(|p| f(p)).sum::<f64>();
    if apart || parts.len() < 2 {
        return (each(|p| p.drawn), each(|p| p.returned), false);
    }
    let split = |net: f64| (net.max(0.0), (-net).max(0.0));
    if parts.iter().all(|p| p.steps.is_some()) {
        let mut by_step: BTreeMap<i64, f64> = BTreeMap::new();
        for p in &parts {
            for (t, (i, o)) in p.steps.iter().flatten() {
                *by_step.entry(*t).or_insert(0.0) += i - o;
            }
        }
        let (mut d, mut r) = (0.0, 0.0);
        for net in by_step.values() {
            let (a, b) = split(*net);
            d += a;
            r += b;
        }
        return (d, r, true);
    }
    let (d, r) = split(each(|p| p.drawn - p.returned));
    (d, r, true)
}

/// A part's 5-minute steps in an hour, when they hold its hourly energy each
/// way (within half a watt-hour): `(into, out of)` by the step's start.
pub fn steps_of(
    hour: i64,
    drawn: f64,
    returned: f64,
    steps: &BTreeMap<i64, (f64, f64)>,
) -> Option<BTreeMap<i64, (f64, f64)>> {
    let of: BTreeMap<i64, (f64, f64)> = steps.range(hour..hour + HOUR).map(|(k, v)| (*k, *v)).collect();
    let (i, o) = of.values().fold((0.0, 0.0), |a, v| (a.0 + v.0, a.1 + v.1));
    ((i - drawn).abs() <= 0.5 && (o - returned).abs() <= 0.5 && !of.is_empty()).then_some(of)
}
