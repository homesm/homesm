//! The home model in memory: places, people, devices with their parts and
//! capabilities, and the live value of everything that has a reading. It is
//! loaded from `home.db` and `state.db` at start and kept in step with them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use homesm_base::catalogue::Catalogue;
use homesm_base::time::format_rfc3339;
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol as proto;
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::readings::Reading;

/// The longest name of a device, a place or a person, in characters.
pub const MAX_NAME: usize = 60;

/// The installation's first home: the place the first run makes, never
/// removed. A record without a home of its own (from before homes, or of
/// the installation) is this home's.
pub const FIRST_HOME: &str = "p_home";

/// A radio of a module's network: the module's id, the network's and the
/// radio's, as the module reports them in its health.
pub type RadioKey = (String, String, String);
/// A module's network: module and network.
pub type NetworkKey = (String, String);

/// A part of a subject's id: every character outside `A-Z a-z 0-9 - . _ ~`
/// written as `%XX`, so that it is also its place in an address.
fn subject_part(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// A radio as the record of changes names it: `<module>/<network>/<radio>`,
/// each part written as [`subject_part`].
pub fn radio_subject(k: &RadioKey) -> String {
    let enc = subject_part;
    format!("{}/{}/{}", enc(&k.0), enc(&k.1), enc(&k.2))
}

/// A module's network as the record of changes names it:
/// `<module>/<network>`, each part written as [`subject_part`].
pub fn network_subject(module: &str, network: &str) -> String {
    format!("{}/{}", subject_part(module), subject_part(network))
}

/// A part of a subject's id as [`subject_part`] wrote it, read back.
fn unpart(p: &str) -> Option<String> {
    let b = p.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The radio a subject of [`radio_subject`] names.
pub fn parse_radio_subject(s: &str) -> Option<RadioKey> {
    let mut it = s.split('/');
    let k = (unpart(it.next()?)?, unpart(it.next()?)?, unpart(it.next()?)?);
    it.next().is_none().then_some(k)
}

/// The network a subject of [`network_subject`] names.
pub fn parse_network_subject(s: &str) -> Option<NetworkKey> {
    let mut it = s.split('/');
    let k = (unpart(it.next()?)?, unpart(it.next()?)?);
    it.next().is_none().then_some(k)
}

/// A value's four names: device (core id), part, capability, value.
pub type ValueNames = (String, String, String, String);

/// A value, by its four names (`.0` to `.3`). They are in memory once for all
/// that hold the key: a clone counts one more holder and copies no text. A map
/// by keys is looked up with the names alone.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueKey {
    names: Arc<ValueNames>,
}

impl std::ops::Deref for ValueKey {
    type Target = ValueNames;
    fn deref(&self) -> &ValueNames {
        &self.names
    }
}

impl std::borrow::Borrow<ValueNames> for ValueKey {
    fn borrow(&self) -> &ValueNames {
        &self.names
    }
}

impl From<ValueNames> for ValueKey {
    fn from(names: ValueNames) -> ValueKey {
        ValueKey {
            names: Arc::new(names),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Right {
    #[default]
    None,
    See,
    Control,
    Configure,
    Administer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Rights {
    pub home: Right,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, Right>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, Right>,
    #[serde(default)]
    pub protected_kinds: bool,
    /// When a person's rights apply; outside it they have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<crate::hours::Validity>,
    /// A person's sign-in, sessions and tokens only from the home's network.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub home_network_only: bool,
    /// In a building, a membership's right for what the common areas share
    /// with its home; its `home` right when not set (building.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<Right>,
    /// Who may use chat, and with whom (`chat::rights`): left out it sets
    /// nothing, but on a ready-made group it is the core's default for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<crate::chat::rights::ChatRights>,
}

/// Rights for single devices one person may have.
pub const MAX_DEVICE_RIGHTS: usize = 500;

impl Rights {
    pub fn administrator() -> Rights {
        Rights {
            home: Right::Administer,
            places: BTreeMap::new(),
            devices: BTreeMap::new(),
            protected_kinds: true,
            valid: None,
            home_network_only: false,
            shared: None,
            chat: None,
        }
    }
    pub fn is_admin(&self) -> bool {
        self.home == Right::Administer
    }
    /// The widest right in any place or device; for "may this person see
    /// anything at all".
    pub fn widest(&self) -> Right {
        let mut r = self.home.max(self.shared.unwrap_or_default());
        for v in self.places.values().chain(self.devices.values()) {
            r = r.max(*v);
        }
        r
    }
    /// A person's own rights with their group's (docs/contracts/api.md,
    /// "Groups of people"): the wider right for the home, each place and
    /// each device, protected kinds when either gives them, the home
    /// network only when either asks for it, and the group's weekly hours
    /// besides the person's own (`valid.group_weekly`); for chat the wider
    /// level, and every `with` together, a limit that either sets.
    pub fn joined(&self, group: &Rights) -> Rights {
        let mut r = self.clone();
        r.home = self.home.max(group.home);
        for (k, v) in &group.places {
            let e = r.places.entry(k.clone()).or_insert(*v);
            *e = (*e).max(*v);
        }
        for (k, v) in &group.devices {
            let e = r.devices.entry(k.clone()).or_insert(*v);
            *e = (*e).max(*v);
        }
        r.protected_kinds = self.protected_kinds || group.protected_kinds;
        r.home_network_only = self.home_network_only || group.home_network_only;
        // Left out, `shared` is the `home` right of the same rights.
        r.shared = match (self.shared, group.shared) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(self.home).max(b.unwrap_or(group.home))),
        };
        if let Some(w) = group.valid.as_ref().map(|v| &v.weekly).filter(|w| !w.is_empty()) {
            r.valid.get_or_insert_with(Default::default).group_weekly = w.clone();
        }
        r.chat = crate::chat::rights::join(self.chat.as_ref(), group.chat.as_ref());
        r
    }
    /// The person's hours and network carried over to rights of their own
    /// token or connection, which follow the person's.
    pub fn following(mut self, person: &Rights) -> Rights {
        self.valid = person.valid.clone();
        self.home_network_only = person.home_network_only;
        self
    }
    /// Whether nothing in these rights is wider than `limit`.
    pub fn within(&self, limit: &Rights, model: &Model) -> bool {
        if self.home > limit.home {
            return false;
        }
        if self.protected_kinds && !limit.protected_kinds {
            return false;
        }
        for (p, r) in &self.places {
            if *r > model.right_for_place(limit, p) {
                return false;
            }
        }
        for (d, r) in &self.devices {
            if *r > model.right_for_device(limit, d) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent: Option<String>,
    pub order: i64,
    pub icon: Option<String>,
    /// The home it is in: the place of type `home` at the top of its chain,
    /// itself for a home. A place never moves to another home.
    pub home: String,
}

impl Place {
    pub fn json(&self) -> Json {
        let mut v = json!({ "id": self.id, "name": self.name, "type": self.kind, "order": self.order, "home": self.home });
        if let Some(p) = &self.parent {
            v["parent"] = json!(p);
        }
        if let Some(i) = &self.icon {
            v["icon"] = json!(i);
        }
        v
    }
}

#[derive(Debug, Clone)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// The sign-in name; `None` for a person who does not sign in. The
    /// password's hash is read from `home.db` when needed, never kept here.
    pub user: Option<String>,
    /// What the person may do in a household: their own rights with their
    /// group's, worked out by [`crate::groups::apply`] whenever either
    /// changes. Every check of a person's rights reads these.
    pub rights: Rights,
    /// The person's own rights, as `home.db` keeps them (`person.rights`).
    pub own: Rights,
    /// How HomeSM shows things to them, as they chose it (region.rs).
    pub region: crate::region::Region,
    /// Whether signing in asks for a code after the password.
    pub second_step: bool,
    /// The avatar's colour, when chosen (`presence::colour` otherwise).
    pub colour: Option<String>,
    /// What the children of the home call the person ("Mum"), when set:
    /// the Kids view's name for them.
    pub kids_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PartOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Its typical power when on, for estimated energy (energy.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Estimate>,
    /// Its energy settings: its role, parent, invert, exclusion
    /// (energy/roles.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy: Option<crate::energy::roles::PartEnergy>,
}

/// A part's typical power when it is on, and what it draws while off when
/// it draws any, set by a person (`EnergyEstimate` in the API); or, with
/// `constant`, what it draws all the time (energy/constant.rs).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Estimate {
    pub watts: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_watts: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub constant: bool,
}

/// The hardware behind a device, as its module names it (`Hardware` in
/// the API).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hardware {
    pub module: String,
    pub module_device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// A device replaced by new hardware: when, and the hardware before and
/// after (`Replacement` in the API).
#[derive(Debug, Clone, PartialEq)]
pub struct Replacement {
    pub at: i64,
    pub before: Hardware,
    pub after: Hardware,
}

impl Replacement {
    pub fn json(&self) -> Json {
        json!({ "at": format_rfc3339(self.at), "before": self.before, "after": self.after })
    }
}

/// The `module_device` of a device that waits for its hardware: a
/// placeholder no module gives, so that the device's own id within its
/// module (`info.device`) stays free for the hardware when it joins.
pub const WAITING: &str = "waiting:";

/// A device that waits for its hardware (docs/contracts/api.md, "A device
/// that waits for its hardware"): brought in with a home or restored with
/// one, its hardware not here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub since: i64,
    /// `brought_in` or `restored`.
    pub why: String,
}

#[derive(Debug, Clone)]
pub struct DeviceRec {
    pub id: String,
    /// The home it is in; its place, when it has one, is inside it.
    pub home: String,
    pub module: String,
    pub module_device: String,
    pub name: String,
    pub kind: String,
    pub kind_declared_by: Option<String>,
    pub place: Option<String>,
    pub hidden: bool,
    pub added: i64,
    /// What the module says about the device.
    pub info: proto::Device,
    /// Names and kinds of parts given by people.
    pub parts: BTreeMap<String, PartOverride>,
    /// Each part's last event since the core started (not stored).
    pub last_events: BTreeMap<String, Json>,
    /// A helper's type and settings.
    pub helper: Option<Json>,
    /// An icon a person chose, by name from the web UI's set.
    pub icon: Option<String>,
    /// The parts whose id in the core is not their module's, since the
    /// device was replaced by new hardware: core part to module part.
    pub part_map: BTreeMap<String, String>,
    /// When it was replaced by new hardware, newest first.
    pub replacements: Vec<Replacement>,
    /// The firmware update that runs on it, or the last one that ended
    /// since the core started (not stored).
    pub firmware_run: Option<Box<crate::firmware::Run>>,
    /// The person whose presence source it is (presence.rs); not stored.
    pub person: Option<String>,
    /// While it waits for its hardware: since when and why.
    pub waiting: Option<Box<Waiting>>,
    /// The device it is built into (`info.part_of`), by its id in the core;
    /// set by [`Model::parts_follow`], not stored.
    pub part_of: Option<String>,
}

impl DeviceRec {
    /// In no room: without a place yet, or in the whole home (its place is
    /// the home itself).
    pub fn in_no_room(&self) -> bool {
        self.place.as_ref().is_none_or(|p| *p == self.home)
    }
    /// The placeholder `module_device` of a device that waits.
    pub fn placeholder(id: &str) -> String {
        format!("{WAITING}{id}")
    }
    /// The hardware behind it now; for one that waits, the hardware it
    /// waits for.
    pub fn hardware(&self) -> Hardware {
        Hardware {
            module: self.module.clone(),
            module_device: if self.waiting.is_some() {
                self.info.device.clone()
            } else {
                self.module_device.clone()
            },
            maker: self.info.maker.clone(),
            model: self.info.model.clone(),
            model_id: self.info.model_id.clone(),
        }
    }
    /// The module's id of one of its parts.
    pub fn module_part<'a>(&'a self, part: &'a str) -> &'a str {
        self.part_map.get(part).map_or(part, String::as_str)
    }
    /// The core's id of a part the module names; none for a part the
    /// module added later under an id the core gives another part.
    pub fn core_part<'a>(&'a self, module_part: &'a str) -> Option<&'a str> {
        if self.part_map.is_empty() {
            return Some(module_part);
        }
        if let Some((c, _)) = self.part_map.iter().find(|(_, m)| m.as_str() == module_part) {
            return Some(c);
        }
        (!self.part_map.contains_key(module_part)).then_some(module_part)
    }
    /// What the module says of the device, with the core's part ids.
    pub fn with_core_parts(&self, mut info: proto::Device) -> proto::Device {
        if self.part_map.is_empty() {
            return info;
        }
        info.parts
            .retain_mut(|p| match self.core_part(&p.part).map(str::to_owned) {
                Some(c) => {
                    p.part = c;
                    true
                }
                None => false,
            });
        info
    }
    pub fn part(&self, part: &str) -> Option<&proto::Part> {
        self.info.parts.iter().find(|p| p.part == part)
    }
    pub fn part_capability(&self, part: &str, capability: &str) -> Option<&proto::PartCapability> {
        self.part(part)?
            .capabilities
            .iter()
            .find(|c| c.capability == capability)
    }
    /// The kind of a part: given by a person, declared by the module, or
    /// the device's kind.
    pub fn part_kind(&self, part: &str) -> String {
        if let Some(k) = self.parts.get(part).and_then(|o| o.kind.clone()) {
            return k;
        }
        if let Some(k) = self.part(part).and_then(|p| p.kind.clone()) {
            return k;
        }
        self.kind.clone()
    }
    /// Every value a part's capability has: the required ones of the
    /// catalogue and the optional ones the module listed.
    pub fn values_of(&self, pc: &proto::PartCapability) -> Vec<String> {
        value_names(pc).map(str::to_owned).collect()
    }

    /// The device as the API shows it to its own home ([`Shown`]).
    pub fn json(&self) -> Json {
        serde_json::to_value(Shown(self)).unwrap_or(Json::Null)
    }
}

/// The values of a part's capability ([`DeviceRec::values_of`]).
fn value_names(pc: &proto::PartCapability) -> impl Iterator<Item = &str> {
    Catalogue::get()
        .capability(&pc.capability)
        .into_iter()
        .flat_map(|cap| &cap.values)
        .filter(|v| {
            // The core works `exported` out where the meter splits it from
            // `net` (energy/net.rs).
            let split = || {
                pc.capability == "energy_meter" && v.id == "exported" && pc.values.iter().any(|x| x == "net")
            };
            !v.optional || pc.values.contains(&v.id) || split()
        })
        .map(|v| v.id.as_str())
}

/// A device as the API shows it to its own home, written straight from the
/// record: the home's whole list is asked for by every page that opens.
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a>(pub &'a DeviceRec);

impl Serialize for Shown<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let d = self.0;
        let mut v = s.serialize_map(None)?;
        v.serialize_entry("id", &d.id)?;
        v.serialize_entry("home", &d.home)?;
        v.serialize_entry("name", &d.name)?;
        v.serialize_entry("kind", &d.kind)?;
        v.serialize_entry("module", &d.module)?;
        v.serialize_entry("module_device", &d.module_device)?;
        v.serialize_entry("availability", d.info.availability.as_str())?;
        v.serialize_entry("hidden", &d.hidden)?;
        v.serialize_entry("added", &format_rfc3339(d.added))?;
        v.serialize_entry("parts", &ShownParts(d))?;
        if let Some(k) = &d.kind_declared_by {
            v.serialize_entry("kind_declared_by", k)?;
        }
        if let Some(i) = &d.icon {
            v.serialize_entry("icon", i)?;
        }
        if let Some(p) = &d.person {
            v.serialize_entry("person", p)?;
        }
        if let Some(p) = &d.part_of {
            v.serialize_entry("part_of", p)?;
        }
        if let Some(p) = &d.place {
            v.serialize_entry("place", p)?;
        }
        if let Some(r) = &d.info.suggested_room
            && d.in_no_room()
        {
            v.serialize_entry("suggested_room", r)?;
        }
        if d.info.service == Some(true) {
            v.serialize_entry("service", &true)?;
        }
        if let Some(m) = &d.info.maker {
            v.serialize_entry("maker", m)?;
        }
        if let Some(h) = &d.helper {
            v.serialize_entry("helper", h)?;
        }
        if let Some(m) = &d.info.model {
            v.serialize_entry("model", m)?;
        }
        if let Some(m) = &d.info.model_id {
            v.serialize_entry("model_id", m)?;
        }
        if !d.info.identifiers.is_empty() {
            v.serialize_entry("identifiers", &d.info.identifiers)?;
        }
        if let Some(t) = d.info.joined_at {
            v.serialize_entry("joined_at", &format_rfc3339(t))?;
        }
        if let Some(t) = d.info.left_at {
            v.serialize_entry("left_at", &format_rfc3339(t))?;
        }
        if let Some(ver) = &d.info.versions {
            v.serialize_entry("versions", ver)?;
        }
        if let Some(f) = crate::firmware::json(d) {
            v.serialize_entry("firmware", &f)?;
        }
        if let Some(r) = d.info.firmware_required.as_deref() {
            v.serialize_entry("firmware_required", r)?;
        }
        if let Some(r) = &d.info.reconnect {
            v.serialize_entry("reconnect", r)?;
        }
        if let Some(t) = &d.info.description {
            v.serialize_entry("description", t)?;
        }
        if let Some(n) = &d.info.network {
            v.serialize_entry("network", &n.chars().take(64).collect::<String>())?;
        }
        if !d.replacements.is_empty() {
            v.serialize_entry(
                "replacements",
                &d.replacements.iter().map(Replacement::json).collect::<Vec<_>>(),
            )?;
        }
        if let Some(w) = &d.waiting {
            v.serialize_entry(
                "waiting",
                &json!({ "since": format_rfc3339(w.since), "why": w.why, "module_device": d.info.device }),
            )?;
        }
        v.end()
    }
}

/// The parts of [`Shown`].
struct ShownParts<'a>(&'a DeviceRec);

impl Serialize for ShownParts<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.info.parts.iter().map(|p| ShownPart(self.0, p)))
    }
}

/// One part of [`Shown`].
struct ShownPart<'a>(&'a DeviceRec, &'a proto::Part);

impl Serialize for ShownPart<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let ShownPart(d, p) = self;
        let o = d.parts.get(&p.part);
        let mut v = s.serialize_map(None)?;
        v.serialize_entry("id", &p.part)?;
        v.serialize_entry("capabilities", &ShownCapabilities(&p.capabilities))?;
        v.serialize_entry("kind", &d.part_kind(&p.part))?;
        if let Some(name) = o.and_then(|o| o.name.as_ref()).or(p.label.as_ref()) {
            v.serialize_entry("name", name)?;
        }
        if let Some(e) = o.and_then(|o| o.estimate.as_ref()) {
            v.serialize_entry("estimate", e)?;
        }
        if let Some(e) = o.and_then(|o| o.energy.as_ref()).and_then(|e| e.json()) {
            v.serialize_entry("energy", &e)?;
        }
        if let Some(e) = d.last_events.get(&p.part) {
            v.serialize_entry("last_event", e)?;
        }
        v.end()
    }
}

/// The capabilities of [`ShownPart`].
struct ShownCapabilities<'a>(&'a [proto::PartCapability]);

impl Serialize for ShownCapabilities<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter().map(ShownCapability))
    }
}

struct ShownCapability<'a>(&'a proto::PartCapability);

impl Serialize for ShownCapability<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let c = self.0;
        let mut v = s.serialize_map(None)?;
        v.serialize_entry("capability", &c.capability)?;
        v.serialize_entry("values", &ShownValues(c))?;
        if !c.features.is_empty() {
            v.serialize_entry("features", &c.features)?;
        }
        if !c.limits.is_empty() {
            v.serialize_entry("limits", &c.limits)?;
        }
        v.end()
    }
}

struct ShownValues<'a>(&'a proto::PartCapability);

impl Serialize for ShownValues<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(value_names(self.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValueState {
    pub data: Data,
    pub quality: Quality,
    /// When it was observed.
    pub at: i64,
    /// When the data last changed.
    pub since: i64,
}

#[derive(Debug, Clone)]
pub struct Meta {
    pub name: String,
    pub time_zone: String,
    pub tz: TimeZone,
    pub location: Option<(f64, f64)>,
    pub temperature_unit: Option<String>,
    pub setup_done: bool,
    pub language: Option<String>,
    /// The maps' tile source (`map_source`): `openfreemap` when unset.
    pub map_source: Option<String>,
    /// Whether maps search addresses (`map_search`): on when unset.
    pub map_search: Option<bool>,
    /// The rain radar's source (`map_radar`): `auto` when unset.
    pub map_radar: Option<String>,
    /// A web server on this machine passes visitors on (`behind_web_server`,
    /// beside.rs): off when unset.
    pub behind_web_server: bool,
    /// The machine's own page (`own_page`, beside.rs).
    pub own_page: Option<crate::beside::OwnPage>,
}

impl Default for Meta {
    fn default() -> Self {
        Meta {
            name: String::new(),
            time_zone: "UTC".into(),
            tz: TimeZone::utc(),
            location: None,
            temperature_unit: None,
            setup_done: false,
            language: None,
            map_source: None,
            map_search: None,
            map_radar: None,
            behind_web_server: false,
            own_page: None,
        }
    }
}

/// A home's own time zone and location (docs/contracts/api.md, "A home's
/// time zone and location"): kept only for a home other than the first
/// that has one or both; every other home uses the installation's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HomeTime {
    pub tz: Option<TimeZone>,
    pub location: Option<(f64, f64)>,
}

impl HomeTime {
    pub fn is_empty(&self) -> bool {
        self.tz.is_none() && self.location.is_none()
    }
}

/// A location as `home.db` keeps it: `<latitude>,<longitude>`.
pub fn parse_location(s: &str) -> Option<(f64, f64)> {
    let (a, b) = s.split_once(',')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

#[derive(Debug, Default)]
pub struct Model {
    pub meta: Meta,
    pub places: BTreeMap<String, Place>,
    pub people: BTreeMap<String, Person>,
    /// When each person's own picture was set, by person (pictures.rs); the
    /// picture itself stays in `home.db`.
    pub pictures: BTreeMap<String, i64>,
    /// The people each home's wall panels are signed in as, as (home,
    /// person) (panels.rs).
    pub panel_people: BTreeSet<(String, String)>,
    pub devices: BTreeMap<String, DeviceRec>,
    /// (module, module's device id) → core device id.
    pub by_module: HashMap<(String, String), String>,
    pub values: HashMap<ValueKey, ValueState>,
    pub value_ids: HashMap<ValueKey, i64>,
    pub value_keys: HashMap<i64, ValueKey>,
    /// Values that a reading that came late took back in time, by id: the
    /// newest report time and the newest last change each has had, while
    /// either is newer than what it holds now ([`Model::keep_ahead`]).
    /// History keeps the newer rows, so the walk for a value's newest
    /// stored row starts from these (`history::known_report`). Kept in
    /// `state.db` with the last values.
    pub ahead: HashMap<i64, (i64, i64)>,
    pub next_value_id: i64,
    /// The rooms people put radios in: the module's, never stored by it.
    pub radio_places: BTreeMap<RadioKey, String>,
    /// The homes a network serves, when they were chosen; a network without
    /// an entry serves every home (`network_home`, networks.rs). Never the
    /// module's.
    pub network_homes: BTreeMap<NetworkKey, BTreeSet<String>>,
    /// Hardware that a replacement took out of the home, with when: its
    /// module may still list it (a broken device it could not remove), and
    /// it is not added again until it joins its network again.
    pub replaced_away: HashMap<(String, String), i64>,
    /// A building's homes, memberships and installation rights
    /// (building.rs); empty in a household.
    pub building: crate::building::Building,
    /// People's presence and the household, per home (presence.rs).
    pub presence: crate::presence::Presence,
    /// The groups of people and who is in which (groups.rs).
    pub groups: crate::groups::Groups,
    /// Each person's own menu and the menu presets (menus.rs).
    pub menus: crate::menus::Menus,
    /// The homes with a time zone or location of their own, by home.
    pub home_time: BTreeMap<String, HomeTime>,
    /// The homes with energy on (energy/switch.rs): nothing of energy runs
    /// for any other.
    pub energy: crate::energy::switch::Switch,
    /// Every home's own tariffs (energy/tariffs.rs).
    pub tariffs: crate::energy::tariffs::Store,
    /// Every home's main fuse, once set (energy/phases.rs).
    pub main_fuses: BTreeMap<String, crate::energy::phases::MainFuse>,
    /// Every home's quiet hours (quiet.rs).
    pub quiet: crate::quiet::Quiet,
    /// Every home's Adaptive Lighting, its pauses and its next steps
    /// (adaptive.rs).
    pub adaptive: crate::adaptive::Adaptive,
    /// Every home's power hunt, the one that runs or the last
    /// (energy/hunt.rs).
    pub hunt: crate::energy::hunt::Hunts,
    /// Every room's Room Lighting, its holds, runs and timers
    /// (room_lighting.rs).
    pub room_lighting: crate::room_lighting::RoomLighting,
    /// Every home's power-down hours, the one coming or running and those
    /// that ended (energy/power_down.rs).
    pub power_down: crate::energy::power_down::Hours,
    /// Every home's hunches, rules suggested from its habits (hunches.rs).
    pub hunches: crate::hunches::Hunches,
    /// Every home's zones for people, and where things and people are now,
    /// in memory only (zones.rs).
    pub whereabouts: crate::zones::Whereabouts,
    /// Chat of every home that turned it on once (chat.rs): nothing for a
    /// home that never did.
    pub chat: crate::chat::Chat,
    /// What each calendar's owner shares, by its device (calendar.rs): a
    /// personal calendar's rights are its owner's to give, and a calendar
    /// exists for a person only at `busy` or above.
    pub calendars: BTreeMap<String, std::sync::Arc<crate::calendar::Sharing>>,
    /// Gas and water parts' moments of flow, in memory only: whether water
    /// runs now, and since when (energy/running.rs).
    pub runs: crate::energy::running::Runs,
}

/// The names taken in each home, and among the devices shown there from
/// another, for devices of one module that are named together
/// ([`Model::default_name`]): gathered once, not for each device of a large
/// network.
#[derive(Debug, Default)]
pub struct Names(HashMap<(String, Option<Option<String>>), Taken>);

/// Names that devices have.
#[derive(Debug)]
struct Taken {
    /// In small letters.
    names: HashSet<String>,
    /// By a name asked for, in small letters: the number to try next.
    next: HashMap<String, usize>,
}

impl Taken {
    /// `base`, at most [`MAX_NAME`] characters, numbered from 2 when a
    /// device has that name; the answer is taken from then on.
    fn name(&mut self, base: &str) -> String {
        let base: String = base.chars().take(MAX_NAME).collect();
        let small = base.to_lowercase();
        if self.names.insert(small.clone()) {
            return base;
        }
        let first = self.next.get(&small).copied().unwrap_or(2);
        // Of these numbers, one is free: there are no more names than that.
        for n in first..=first + self.names.len() {
            let suffix = format!(" {n}");
            let head: String = base
                .chars()
                .take(MAX_NAME.saturating_sub(suffix.chars().count()))
                .collect();
            let name = format!("{}{suffix}", head.trim_end());
            if self.names.insert(name.to_lowercase()) {
                self.next.insert(small, n + 1);
                return name;
            }
        }
        base
    }
}

impl Model {
    /// Keeps the newest report time and last change value `id` has had
    /// ([`Model::ahead`]) as a reading stamped `at` moves it from `old` to
    /// `new`: while either is newer than `new`'s, history may hold rows
    /// after `new`'s times (a reading that came late, or the empty
    /// readings stored while a value kept its last one), and the walk for
    /// its newest stored row starts after them.
    pub fn keep_ahead(&mut self, id: i64, old: Option<&ValueState>, at: i64, new: &ValueState) {
        let (mut newest_at, mut newest_since) = self.ahead.get(&id).copied().unwrap_or((i64::MIN, i64::MIN));
        if let Some(o) = old {
            newest_at = newest_at.max(o.at);
            newest_since = newest_since.max(o.since);
        }
        newest_at = newest_at.max(at);
        if newest_at > new.at || newest_since > new.since {
            self.ahead
                .insert(id, (newest_at.max(new.at), newest_since.max(new.since)));
        } else {
            self.ahead.remove(&id);
        }
    }

    /// The time zone a home's own times are in: its own, else the
    /// installation's.
    pub fn tz_of(&self, home: &str) -> &TimeZone {
        self.home_time
            .get(home)
            .and_then(|h| h.tz.as_ref())
            .unwrap_or(&self.meta.tz)
    }

    /// The location a home's sun is worked out for: its own, else the
    /// installation's.
    pub fn location_of(&self, home: &str) -> Option<(f64, f64)> {
        self.home_time
            .get(home)
            .and_then(|h| h.location)
            .or(self.meta.location)
    }

    /// The time zone of a device's home.
    pub fn device_tz(&self, device: &str) -> &TimeZone {
        self.tz_of(self.device_home(device).unwrap_or(FIRST_HOME))
    }

    /// The first home's place.
    pub fn home_place(&self) -> Option<&Place> {
        self.places.get(FIRST_HOME).or_else(|| {
            self.places
                .values()
                .find(|p| p.kind == "home" && p.parent.is_none())
        })
    }

    /// Whether `id` is a home of this installation.
    pub fn is_home(&self, id: &str) -> bool {
        self.places
            .get(id)
            .is_some_and(|p| p.kind == "home" && p.parent.is_none())
    }

    /// Whether a home has a room yet.
    pub fn has_rooms(&self, home: &str) -> bool {
        self.places.values().any(|p| p.home == home && p.kind == "room")
    }

    /// The place a device that first appears takes (docs/contracts/api.md,
    /// "Where a new device goes"): the room its module suggests when the
    /// home has one of that name; else the whole home for a service, or in
    /// a home with no rooms; else none, and it waits among the new devices.
    /// A phone waits to be someone's.
    pub fn first_place(&self, home: &str, info: &proto::Device) -> Option<String> {
        if let Some(r) = &info.suggested_room
            && let Some(p) = self
                .places
                .values()
                .find(|p| p.home == home && p.kind == "room" && p.name.eq_ignore_ascii_case(r))
        {
            return Some(p.id.clone());
        }
        // Before the first run there is no home to be in.
        let phone = info.kind.as_deref() == Some("phone");
        (self.is_home(home) && !phone && (info.service == Some(true) || !self.has_rooms(home)))
            .then(|| home.to_owned())
    }

    /// Whether a module's network serves `home`: every home, unless homes
    /// were chosen for it.
    pub fn network_serves(&self, module: &str, network: &str, home: &str) -> bool {
        self.network_homes
            .get(&(module.to_owned(), network.to_owned()))
            .is_none_or(|h| h.contains(home))
    }

    /// The homes of this installation: the first, then by order and name.
    pub fn homes(&self) -> Vec<&Place> {
        let mut out: Vec<&Place> = self
            .places
            .values()
            .filter(|p| p.kind == "home" && p.parent.is_none())
            .collect();
        out.sort_by(|a, b| {
            (b.id == FIRST_HOME)
                .cmp(&(a.id == FIRST_HOME))
                .then(a.order.cmp(&b.order))
                .then(a.name.cmp(&b.name))
        });
        out
    }

    /// The home a place is in.
    /// Devices built into another of their module (`info.part_of`) are
    /// in its home and its place (docs/contracts/api.md, "A device built
    /// into another"): sets each one's `part_of` and returns those whose
    /// link, home or place this changed (a device without a place first
    /// takes one of its components').
    pub fn parts_follow(&mut self) -> Vec<String> {
        let links: Vec<(String, Option<String>, bool)> = self
            .devices
            .values()
            .filter(|d| d.part_of.is_some() || d.info.part_of.is_some())
            .map(|d| {
                let parent = d
                    .info
                    .part_of
                    .as_ref()
                    .and_then(|p| self.by_module.get(&(d.module.clone(), p.clone())))
                    .filter(|p| **p != d.id && self.devices.contains_key(*p))
                    .cloned();
                (d.id.clone(), parent, d.part_of.is_none())
            })
            .collect();
        let mut moved = Vec::new();
        // A device without a place takes the place a person gave one of
        // its components before it was one (in the same home), when the
        // link is first made.
        for (id, parent, first) in &links {
            let Some(pid) = parent.as_ref().filter(|_| *first) else {
                continue;
            };
            let Some((home, place)) = self.devices.get(id).map(|d| (d.home.clone(), d.place.clone())) else {
                continue;
            };
            if let (Some(place), Some(p)) = (place, self.devices.get_mut(pid))
                && p.place.is_none()
                && p.home == home
            {
                p.place = Some(place);
                moved.push(pid.clone());
            }
        }
        for (id, parent, _) in links {
            let to = parent
                .as_ref()
                .and_then(|p| self.devices.get(p))
                .map(|p| (p.home.clone(), p.place.clone()));
            let Some(d) = self.devices.get_mut(&id) else {
                continue;
            };
            let mut changed = d.part_of != parent;
            d.part_of = parent;
            if let Some((home, place)) = to
                && (d.home != home || d.place != place)
            {
                d.home = home;
                d.place = place;
                changed = true;
            }
            if changed {
                moved.push(id);
            }
        }
        moved
    }

    pub fn place_home(&self, place: &str) -> Option<&str> {
        self.places.get(place).map(|p| p.home.as_str())
    }

    /// The home a device is in.
    pub fn device_home(&self, device: &str) -> Option<&str> {
        self.devices.get(device).map(|d| d.home.as_str())
    }

    /// The home at the top of a place's chain, worked out from its parents:
    /// for a place being loaded or added.
    pub fn home_above(&self, place: &str) -> Option<String> {
        let top = self.place_chain(place).pop()?;
        self.is_home(&top).then_some(top)
    }

    /// A home's name: the first home's is the installation's.
    pub fn home_name(&self, home: &str) -> String {
        if home == FIRST_HOME && !self.meta.name.is_empty() {
            return self.meta.name.clone();
        }
        self.places.get(home).map(|p| p.name.clone()).unwrap_or_default()
    }

    /// The place and every place above it, innermost first.
    pub fn place_chain(&self, place: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = Some(place.to_owned());
        while let Some(p) = cur {
            if out.contains(&p) || out.len() > 16 {
                break;
            }
            cur = self.places.get(&p).and_then(|x| x.parent.clone());
            out.push(p);
        }
        out
    }

    /// Whether `inner` is `outer` or inside it.
    pub fn place_contains(&self, outer: &str, inner: &str) -> bool {
        self.place_chain(inner).iter().any(|p| p == outer)
    }

    /// Places in order: parents before children, then by order and name.
    pub fn places_sorted(&self) -> Vec<&Place> {
        let mut out: Vec<&Place> = Vec::new();
        fn walk<'a>(m: &'a Model, parent: Option<&str>, out: &mut Vec<&'a Place>) {
            let mut kids: Vec<&Place> = m
                .places
                .values()
                .filter(|p| p.parent.as_deref() == parent)
                .collect();
            kids.sort_by(|a, b| a.order.cmp(&b.order).then(a.name.cmp(&b.name)));
            for k in kids {
                if out.iter().any(|o| o.id == k.id) {
                    continue;
                }
                out.push(k);
                walk(m, Some(&k.id), out);
            }
        }
        walk(self, None, &mut out);
        out
    }

    pub fn right_for_place(&self, rights: &Rights, place: &str) -> Right {
        let mut r = rights.home;
        for p in self.place_chain(place) {
            if let Some(x) = rights.places.get(&p) {
                r = r.max(*x);
            }
        }
        r
    }

    /// A person's right for a device, with what is personal: a device that
    /// is someone's presence source is theirs and the administrators'
    /// (docs/contracts/api.md, "People and presence"). `person` is `None`
    /// for the core itself and its rules.
    pub fn right_of(&self, person: Option<&str>, rights: &Rights, device: &str) -> Right {
        let r = self.right_for_device(rights, device);
        // A home's Energy device: its figures are the home's as a whole.
        if let Some(d) = self
            .devices
            .get(device)
            .filter(|d| d.module == crate::energy::device::MODULE)
        {
            return crate::energy::device::right_on(self, person, rights, d, r);
        }
        // A calendar: its owner's levels and grants (calendar.rs).
        if let Some(c) = crate::calendar::device_right(self, person, device, r) {
            return c;
        }
        // A wake-up alarm: its person changes and commands their own, those
        // who may configure the home anyone's; anyone else sees it at most.
        if let Some(owner) = self
            .devices
            .get(device)
            .and_then(crate::helpers::alarm::person_of)
        {
            return if rights.is_admin() || rights.home >= Right::Configure {
                r
            } else if person == Some(owner) {
                r.max(Right::Configure)
            } else {
                r.min(Right::See)
            };
        }
        match (self.presence.owner_of(device), person) {
            (Some(owner), Some(p)) if owner == p => r.max(Right::See),
            (Some(_), Some(_)) if !rights.is_admin() => Right::None,
            _ => r,
        }
    }

    pub fn right_for_device(&self, rights: &Rights, device: &str) -> Right {
        // A program on this machine is given by its device alone: no right
        // for the home or a place covers it (docs/modules/commands.md).
        if self
            .devices
            .get(device)
            .is_some_and(|d| d.module == crate::commands::PROGRAMS)
            && !rights.is_admin()
        {
            return rights.devices.get(device).copied().unwrap_or(Right::None);
        }
        let mut r = rights.home;
        if let Some(p) = self.devices.get(device).and_then(|d| d.place.as_ref()) {
            r = r.max(self.right_for_place(rights, p));
        }
        if let Some(x) = rights.devices.get(device) {
            r = r.max(*x);
        }
        r
    }

    /// The readings of the values `of` names, in one walk of all values,
    /// sorted by device, then part, capability and value.
    pub fn readings(&self, of: impl Fn(&ValueKey) -> bool) -> Vec<Reading<'_>> {
        let mut found: Vec<Reading> = self
            .values
            .iter()
            .filter(|(k, _)| of(k))
            .map(|(k, st)| Reading(k, st))
            .collect();
        found.sort_unstable_by_key(|r| r.0);
        found
    }

    /// The number of a value, made when first needed.
    pub fn value_id(&mut self, names: &ValueNames) -> (i64, bool) {
        match self.value_ids.get(names) {
            Some(id) => (*id, false),
            None => (self.new_value(names.clone()).1, true),
        }
    }

    /// A value the tables have, as they hold it, and its number.
    pub fn known_value(&self, names: &ValueNames) -> Option<(ValueKey, i64)> {
        self.value_ids
            .get_key_value(names)
            .map(|(k, id)| (k.clone(), *id))
    }

    /// Gives a value that has no number yet the next one. The key returned is
    /// the one the tables hold.
    pub fn new_value(&mut self, names: ValueNames) -> (ValueKey, i64) {
        self.next_value_id += 1;
        let id = self.next_value_id;
        let key = ValueKey::from(names);
        self.value_ids.insert(key.clone(), id);
        self.value_keys.insert(id, key.clone());
        (key, id)
    }

    /// The core's id for a module's device.
    pub fn device_id_for(&self, module: &str, module_device: &str) -> Option<&String> {
        self.by_module.get(&(module.to_owned(), module_device.to_owned()))
    }

    /// A name for a new device: the module's `suggested_name` (the name the
    /// person gave in set-up), else the name the device carries (a part's
    /// label), else its model, else its kind's title; numbered when another
    /// device has that name ([`Taken::name`]). A device shown from another
    /// home (the module `homes`) keeps its name there, numbered only when
    /// another device shown from the same home has it: screens add the
    /// home's name to it. `taken` is kept for all that are named together.
    pub fn default_name(
        &self,
        home: &str,
        module: &str,
        info: &proto::Device,
        kind: &str,
        taken: &mut Names,
    ) -> String {
        let text = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        let base = info
            .suggested_name
            .as_deref()
            .and_then(text)
            .or_else(|| info.parts.iter().find_map(|p| p.label.as_deref().and_then(text)))
            .or_else(|| info.model.as_deref().and_then(text))
            .or_else(|| {
                Catalogue::get()
                    .kind(kind)
                    .filter(|_| kind != "other")
                    .map(|k| k.title.clone())
            })
            .unwrap_or_else(|| info.device.clone());
        // The other home a device is shown from.
        let from = (module == crate::homes::MODULE).then(|| info.network.clone());
        taken
            .0
            .entry((home.to_owned(), from.clone()))
            .or_insert_with(|| {
                self.taken(home, |d| {
                    from.as_ref()
                        .is_none_or(|n| d.module == module && d.info.network == *n)
                })
            })
            .name(&base)
    }

    /// `base`, at most [`MAX_NAME`] characters, when no device of `home` has
    /// that name (letter case aside); otherwise with the first number from 2
    /// that makes it unique ("TRETAKT smart plug 2"), `base` shortened to fit.
    pub fn unique_name(&self, home: &str, base: &str) -> String {
        self.taken(home, |_| true).name(base)
    }

    /// The names of the devices of `home` that `of` names.
    fn taken(&self, home: &str, of: impl Fn(&DeviceRec) -> bool) -> Taken {
        Taken {
            names: self
                .devices
                .values()
                .filter(|d| d.home == home && of(d))
                .map(|d| d.name.to_lowercase())
                .collect(),
            next: HashMap::new(),
        }
    }

    /// Devices whose part has `kind` (as part kind or device kind) in
    /// `place` (and its inner places when asked), with the part ids.
    pub fn parts_of_kind_in(&self, place: &str, kind: &str, inner: bool) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for d in self.devices.values() {
            let Some(p) = &d.place else { continue };
            let inside = if inner {
                self.place_contains(place, p)
            } else {
                p == place
            };
            if !inside {
                continue;
            }
            for part in &d.info.parts {
                if d.part_kind(&part.part) == kind {
                    out.push((d.id.clone(), part.part.clone()));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_radio_is_named_in_one_part_of_an_address() {
        let k: RadioKey = ("zigbee".into(), "6f1c/2b 7e".into(), "coordinator%1".into());
        let s = radio_subject(&k);
        assert_eq!(s, "zigbee/6f1c%2F2b%207e/coordinator%251");
        assert_eq!(parse_radio_subject(&s), Some(k));
        assert_eq!(parse_radio_subject("a/b"), None);
        assert_eq!(parse_radio_subject("a/b/c/d"), None);
        assert_eq!(parse_radio_subject("a/b/%zz"), None);
        let s = network_subject("zigbee", "6f1c/2b 7e");
        assert_eq!(s, "zigbee/6f1c%2F2b%207e");
        assert_eq!(
            parse_network_subject(&s),
            Some(("zigbee".into(), "6f1c/2b 7e".into()))
        );
        assert_eq!(parse_network_subject("a"), None);
        assert_eq!(parse_network_subject("a/b/c"), None);
    }

    fn model() -> Model {
        let mut m = Model::default();
        for (id, kind, parent) in [
            ("p_home", "home", None),
            ("p_floor", "floor", Some("p_home")),
            ("p_hall", "room", Some("p_floor")),
        ] {
            m.places.insert(
                id.into(),
                Place {
                    id: id.into(),
                    name: id.into(),
                    kind: kind.into(),
                    parent: parent.map(Into::into),
                    order: 0,
                    icon: None,
                    home: "p_home".into(),
                },
            );
        }
        m
    }

    fn gadget(m: &mut Model, id: &str, part_of: Option<&str>, place: Option<&str>) {
        let info: proto::Device = serde_json::from_value(json!({
            "device": id, "identifiers": [], "availability": "online",
            "parts": [{ "part": "main", "capabilities": [] }],
            "part_of": part_of,
        }))
        .unwrap();
        let d = format!("d_{id}");
        m.by_module.insert(("smlight".into(), id.into()), d.clone());
        m.devices.insert(
            d.clone(),
            DeviceRec {
                id: d,
                home: "p_home".into(),
                module: "smlight".into(),
                module_device: id.into(),
                name: id.into(),
                kind: "other".into(),
                kind_declared_by: None,
                place: place.map(Into::into),
                hidden: false,
                added: 0,
                info,
                parts: BTreeMap::new(),
                last_events: BTreeMap::new(),
                helper: None,
                icon: None,
                part_map: BTreeMap::new(),
                replacements: Vec::new(),
                firmware_run: None,
                person: None,
                waiting: None,
                part_of: None,
            },
        );
    }

    const FULL: &str = concat!(
        r#"{"id":"d_plug","home":"p_home","name":"plug","kind":"other","module":"smlight","#,
        r#""module_device":"plug","availability":"offline","hidden":false,"#,
        r#""added":"1970-01-01T00:00:00.000Z","parts":[{"id":"a","#,
        r#""capabilities":[{"capability":"color_temperature","values":["kelvin"],"features":["x"],"#,
        r#""limits":{"kelvin":{"min":2200.0,"max":6500.0}}},{"capability":"energy_meter","#,
        r#""values":["imported","exported","net"]},{"capability":"unknown_here","values":[]}],"#,
        r#""kind":"light","name":"Left","last_event":{"event":"pressed"}},{"id":"b","capabilities":[],"#,
        r#""kind":"other","name":"Right","estimate":{"watts":5.0}}],"kind_declared_by":"person","#,
        r#""icon":"plug","person":"u_amy","part_of":"d_hub","suggested_room":"Hall","service":true,"#,
        r#""maker":"Maker","helper":{"type":"toggle"},"model":"Mo\"del","model_id":"M1","#,
        r#""identifiers":[{"scheme":"mac","value":"aa"}],"joined_at":"1970-01-01T00:00:01.000Z","#,
        r#""left_at":"1970-01-01T00:00:02.000Z","versions":{"software":"1.2"},"#,
        r#""firmware":{"installed":"1.2"},"firmware_required":{"version":"1.3"},"reconnect":"needed","#,
        r#""description":"acme.plug","network":"zb","replacements":[{"at":"1970-01-01T00:00:00.000Z","#,
        r#""before":{"module":"smlight","module_device":"plug","maker":"Maker","model":"Mo\"del","#,
        r#""model_id":"M1"},"after":{"module":"smlight","module_device":"plug","maker":"Maker","#,
        r#""model":"Mo\"del","model_id":"M1"}}],"waiting":{"since":"1970-01-01T00:00:00.000Z","#,
        r#""why":"restored","module_device":"plug"}}"#,
    );

    /// Devices named together get the numbers they would get one after
    /// another, from names gathered once.
    #[test]
    fn devices_named_together_are_numbered_on() {
        let mut m = model();
        for (id, name) in [("a", "Plug"), ("b", "plug 3")] {
            gadget(&mut m, id, None, None);
            m.devices.get_mut(&format!("d_{id}")).unwrap().name = name.into();
        }
        let info = |name: &str| -> proto::Device {
            serde_json::from_value(json!({
                "device": "n", "identifiers": [], "availability": "online", "parts": [], "suggested_name": name,
            }))
            .unwrap()
        };
        let mut taken = Names::default();
        let mut name = |n: &str| m.default_name("p_home", "zb", &info(n), "plug", &mut taken);
        assert_eq!(
            [
                name("Plug"),
                name("PLUG"),
                name("Lamp"),
                name("Plug 5"),
                name("Plug"),
                name("Lamp")
            ],
            ["Plug 2", "PLUG 4", "Lamp", "Plug 5", "Plug 6", "Lamp 2"]
        );
        // One shown from another home is numbered among those shown from it.
        let mut shown = info("Plug");
        shown.network = Some("link".into());
        let mut taken = Names::default();
        let mut name = || m.default_name("p_home", crate::homes::MODULE, &shown, "plug", &mut taken);
        assert_eq!([name(), name()], ["Plug", "Plug 2"]);
    }

    /// A device's text, as the list of devices, its topic and a change
    /// carry it: every field it can have, in this order.
    #[test]
    fn a_devices_text_has_every_field_in_its_order() {
        let mut m = model();
        gadget(&mut m, "plug", None, Some("p_hall"));
        let plain = r#"{"id":"d_plug","home":"p_home","name":"plug","kind":"other","module":"smlight","module_device":"plug","availability":"online","hidden":false,"added":"1970-01-01T00:00:00.000Z","parts":[{"id":"main","capabilities":[],"kind":"other"}],"place":"p_hall"}"#;
        assert_eq!(
            serde_json::to_string(&Shown(&m.devices["d_plug"])).unwrap(),
            plain
        );
        let d = m.devices.get_mut("d_plug").unwrap();
        d.info = serde_json::from_value(json!({
            "device": "plug", "maker": "Maker", "model": "Mo\"del", "model_id": "M1",
            "identifiers": [{ "scheme": "mac", "value": "aa" }], "availability": "offline",
            "versions": { "software": "1.2" }, "network": "zb", "service": true, "suggested_room": "Hall",
            "description": "acme.plug", "joined_at": 1000, "left_at": 2000, "reconnect": "needed",
            "firmware": { "installed": "1.2" },
            "firmware_required": { "version": "1.3" },
            "parts": [
                { "part": "a", "label": "Left", "kind": "light", "capabilities": [
                    { "capability": "color_temperature", "values": [], "features": ["x"],
                      "limits": { "kelvin": { "min": 2200.0, "max": 6500.0 } } },
                    { "capability": "energy_meter", "values": ["net"] },
                    { "capability": "unknown_here" }
                ] },
                { "part": "b", "capabilities": [] }
            ],
        }))
        .unwrap();
        d.place = None;
        d.icon = Some("plug".into());
        d.person = Some("u_amy".into());
        d.part_of = Some("d_hub".into());
        d.kind_declared_by = Some("person".into());
        d.helper = Some(json!({ "type": "toggle" }));
        d.last_events.insert("a".into(), json!({ "event": "pressed" }));
        d.parts.insert(
            "b".into(),
            PartOverride {
                name: Some("Right".into()),
                estimate: Some(Estimate {
                    watts: 5.0,
                    off_watts: None,
                    constant: false,
                }),
                ..PartOverride::default()
            },
        );
        d.waiting = Some(Box::new(Waiting {
            since: 0,
            why: "restored".into(),
        }));
        let hardware = d.hardware();
        d.replacements.push(Replacement {
            at: 0,
            before: hardware.clone(),
            after: hardware,
        });
        let text = serde_json::to_string(&Shown(d)).unwrap();
        assert_eq!(text, FULL);
        assert_eq!(text, d.json().to_string());
    }

    #[test]
    fn a_radio_is_where_its_gateway_is() {
        let mut m = model();
        gadget(&mut m, "slzb", None, None);
        gadget(&mut m, "slzb_r1", Some("slzb"), None);
        gadget(&mut m, "slzb_r2", Some("slzb"), Some("p_hall"));
        gadget(&mut m, "lone_r1", Some("gone"), Some("p_floor"));
        let mut moved = m.parts_follow();
        moved.sort();
        // The gateway takes the room its radio was given, and its other radio follows.
        assert_eq!(moved, vec!["d_slzb", "d_slzb_r1", "d_slzb_r2"]);
        assert_eq!(m.devices["d_slzb"].place.as_deref(), Some("p_hall"));
        assert_eq!(m.devices["d_slzb_r1"].place.as_deref(), Some("p_hall"));
        assert_eq!(m.devices["d_slzb_r1"].part_of.as_deref(), Some("d_slzb"));
        assert_eq!(m.devices["d_slzb"].json()["part_of"], Json::Null);
        assert_eq!(m.devices["d_slzb_r2"].json()["part_of"], "d_slzb");
        // One whose device is not here keeps its own place.
        assert_eq!(m.devices["d_lone_r1"].part_of, None);
        assert_eq!(m.devices["d_lone_r1"].place.as_deref(), Some("p_floor"));
        assert!(m.parts_follow().is_empty());
        // The gateway moves: its radios go with it; one put elsewhere comes back.
        m.devices.get_mut("d_slzb").unwrap().place = Some("p_floor".into());
        m.devices.get_mut("d_slzb_r1").unwrap().place = Some("p_home".into());
        let mut moved = m.parts_follow();
        moved.sort();
        assert_eq!(moved, vec!["d_slzb_r1", "d_slzb_r2"]);
        assert!(
            m.devices
                .values()
                .filter(|d| d.part_of.is_some())
                .all(|d| d.place.as_deref() == Some("p_floor"))
        );
        // Its room taken away, theirs goes too, and none is given back.
        m.devices.get_mut("d_slzb").unwrap().place = None;
        m.parts_follow();
        assert!(
            m.devices
                .values()
                .filter(|d| d.part_of.is_some())
                .all(|d| d.place.is_none())
        );
        assert!(m.parts_follow().is_empty());
    }

    #[test]
    fn places_and_rights() {
        let m = model();
        assert_eq!(m.place_chain("p_hall"), vec!["p_hall", "p_floor", "p_home"]);
        assert!(m.place_contains("p_home", "p_hall"));
        assert!(!m.place_contains("p_hall", "p_home"));
        let mut r = Rights::default();
        r.places.insert("p_floor".into(), Right::Control);
        assert_eq!(m.right_for_place(&r, "p_hall"), Right::Control);
        assert_eq!(m.right_for_place(&r, "p_home"), Right::None);
        let sorted: Vec<&str> = m.places_sorted().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(sorted, vec!["p_home", "p_floor", "p_hall"]);
        assert!(r.within(&Rights::administrator(), &m));
        assert!(!Rights::administrator().within(&r, &m));
    }
}
