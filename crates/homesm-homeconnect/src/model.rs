//! What an appliance is in HomeSM: its kind and parts from what Home
//! Connect said it is ([`Known`]), its values from what it reports (status,
//! settings, the program's options), and the alerts among its events. Home
//! Connect's keys are its own (`BSH.Common.Status.OperationState`); an
//! enumeration's value is a key too, of which the last part is read
//! (`BSH.Common.EnumType.OperationState.Run`).

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability};
use serde_json::Value as Json;

use crate::store::Known;

pub const OPERATION_STATE: &str = "BSH.Common.Status.OperationState";
pub const DOOR_STATE: &str = "BSH.Common.Status.DoorState";
pub const REMOTE_START: &str = "BSH.Common.Status.RemoteControlStartAllowed";
pub const POWER: &str = "BSH.Common.Setting.PowerState";
pub const SELECTED: &str = "BSH.Common.Root.SelectedProgram";
pub const ACTIVE: &str = "BSH.Common.Root.ActiveProgram";
pub const REMAINING: &str = "BSH.Common.Option.RemainingProgramTime";
pub const PROGRESS: &str = "BSH.Common.Option.ProgramProgress";
pub const CAVITY: &str = "Cooking.Oven.Status.CurrentCavityTemperature";
pub const FRIDGE_DOOR: &str = "Refrigeration.Common.Status.Door.Refrigerator";
pub const FREEZER_DOOR: &str = "Refrigeration.Common.Status.Door.Freezer";
pub const SUPER_COOL: &str = "Refrigeration.FridgeFreezer.Setting.SuperModeRefrigerator";
pub const SUPER_FREEZE: &str = "Refrigeration.FridgeFreezer.Setting.SuperModeFreezer";
pub const LIGHTING: &str = "Cooking.Common.Setting.Lighting";
pub const BRIGHTNESS: &str = "Cooking.Common.Setting.LightingBrightness";
pub const PAUSE: &str = "BSH.Common.Command.PauseProgram";
pub const RESUME: &str = "BSH.Common.Command.ResumeProgram";
pub const FINISHED: &str = "BSH.Common.Event.ProgramFinished";
pub const PRESENT: &str = "BSH.Common.EnumType.EventPresentState.Present";

/// The parts besides `main`, with the key each reads and its label.
const DOORS: &[(&str, &str, &str)] = &[
    ("door", DOOR_STATE, "Door"),
    ("fridge_door", FRIDGE_DOOR, "Fridge door"),
    ("freezer_door", FREEZER_DOOR, "Freezer door"),
];
const SWITCHES: &[(&str, &str, &str)] = &[
    ("super_cool", SUPER_COOL, "Super cooling"),
    ("super_freeze", SUPER_FREEZE, "Super freezing"),
];

/// The appliance's events that need someone, with what they say. Only
/// `Present` counts: `Off` and `Confirmed` say an alert has ended.
const ALERTS: &[(&str, &str)] = &[
    ("BSH.Common.Event.ProgramAborted", "Program cancelled"),
    ("BSH.Common.Event.AlarmClockElapsed", "Timer elapsed"),
    ("Cooking.Oven.Event.PreheatFinished", "Preheated"),
    ("Cooking.Oven.Event.RegularPreheatFinished", "Preheated"),
    ("LaundryCare.Dryer.Event.DryingProcessFinished", "Drying finished"),
    ("Dishcare.Dishwasher.Event.SaltNearlyEmpty", "Salt nearly empty"),
    ("Dishcare.Dishwasher.Event.SaltLack", "Out of salt"),
    (
        "Dishcare.Dishwasher.Event.RinseAidNearlyEmpty",
        "Rinse aid nearly empty",
    ),
    ("Dishcare.Dishwasher.Event.RinseAidLack", "Out of rinse aid"),
    (
        "Dishcare.Dishwasher.Event.ProgramBlockedSaltLack",
        "Out of salt: the program cannot start",
    ),
    (
        "Dishcare.Dishwasher.Event.MachineCareReminder",
        "Time for machine care",
    ),
    (
        "Dishcare.Dishwasher.Event.SmartFilterCleaningReminder",
        "Clean the filter",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.BeanContainerEmpty",
        "Bean container empty",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.WaterTankEmpty",
        "Water tank empty",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DripTrayFull",
        "Drip tray full",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.KeepMilkTankCool",
        "Keep the milk tank cool",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DeviceShouldBeDescaled",
        "Descale the machine",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DeviceDescalingOverdue",
        "Descaling overdue",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DeviceShouldBeCleaned",
        "Clean the machine",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DeviceCleaningOverdue",
        "Cleaning overdue",
    ),
    (
        "ConsumerProducts.CoffeeMaker.Event.DeviceShouldBeCalcNCleaned",
        "Descale and clean the machine",
    ),
    (
        "Refrigeration.FridgeFreezer.Event.DoorAlarmFreezer",
        "Freezer door open",
    ),
    (
        "Refrigeration.FridgeFreezer.Event.DoorAlarmRefrigerator",
        "Fridge door open",
    ),
    (
        "Refrigeration.FridgeFreezer.Event.TemperatureAlarmFreezer",
        "Freezer too warm",
    ),
    (
        "LaundryCare.Washer.Event.IDos1FillLevelPoor",
        "i-Dos 1 nearly empty",
    ),
    (
        "LaundryCare.Washer.Event.IDos2FillLevelPoor",
        "i-Dos 2 nearly empty",
    ),
    (
        "Cooking.Common.Event.Hood.GreaseFilterMaxSaturationNearlyReached",
        "Grease filter nearly full",
    ),
    (
        "Cooking.Common.Event.Hood.GreaseFilterMaxSaturationReached",
        "Clean the grease filter",
    ),
];

/// What an event key says when it needs someone.
pub fn alert(key: &str) -> Option<&'static str> {
    ALERTS.iter().find(|(k, _)| *k == key).map(|(_, t)| *t)
}

/// HomeSM's kind for Home Connect's type of appliance.
pub fn kind(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "Dishwasher" => "dishwasher",
        "Washer" | "WasherDryer" => "washer",
        "Dryer" => "dryer",
        "Oven" | "Microwave" => "oven",
        "CoffeeMaker" => "coffee_maker",
        "FridgeFreezer" | "Refrigerator" | "Freezer" | "WineCooler" => "fridge",
        "Hood" => "hood",
        "Hob" | "Cooktop" => "cooktop",
        _ => return None,
    })
}

/// Whether this type runs programs.
pub fn has_programs(ty: &str) -> bool {
    matches!(
        ty,
        "Dishwasher"
            | "Washer"
            | "WasherDryer"
            | "Dryer"
            | "Oven"
            | "Microwave"
            | "CoffeeMaker"
            | "Hood"
            | "WarmingDrawer"
            | "CookProcessor"
    )
}

/// The last part of an enumeration's key: `Run` of
/// `BSH.Common.EnumType.OperationState.Run`.
pub fn tail(v: &Json) -> Option<&str> {
    v.as_str().map(|s| s.rsplit('.').next().unwrap_or(s))
}

/// A value an appliance reported, with its unit where it gave one.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub value: Json,
    pub unit: Option<String>,
    /// When it was heard, in milliseconds since 1970.
    pub at: i64,
}

/// What an appliance reports now: its status, settings and options by key.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub items: BTreeMap<String, Item>,
    pub connected: bool,
}

impl Live {
    pub fn get(&self, key: &str) -> Option<&Json> {
        self.items.get(key).map(|i| &i.value).filter(|v| !v.is_null())
    }
    pub fn set(&mut self, key: &str, value: Json, unit: Option<String>, at: i64) {
        self.items.insert(key.to_owned(), Item { value, unit, at });
    }
    fn tail(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(tail)
    }
}

/// `operational_state`'s `state` from the operation state and the power:
/// an appliance switched off or to standby is off unless a program runs.
pub fn op_state(live: &Live) -> &'static str {
    let off = matches!(live.tail(POWER), Some("Off" | "Standby"));
    match live.tail(OPERATION_STATE) {
        Some("Inactive") => "off",
        Some("Ready" | "Finished") if off => "off",
        Some("Ready") => "idle",
        Some("DelayedStart") => "delayed",
        Some("Run" | "Aborting") => "running",
        Some("Pause") => "paused",
        Some("ActionRequired") => "action_required",
        Some("Finished") => "finished",
        Some("Error") => "error",
        _ if off => "off",
        _ => "idle",
    }
}

/// A program's name by its key: the one Home Connect gave, or the key's
/// last part.
pub fn program_name(known: &Known, key: &str) -> String {
    known
        .programs
        .iter()
        .find(|p| p.key == key)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| key.rsplit('.').next().unwrap_or(key).to_owned())
}

/// A program's key by the name a command gives, in any case.
pub fn program_key(known: &Known, name: &str) -> Option<String> {
    let n = name.trim();
    known
        .programs
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(n) || p.key == n)
        .map(|p| p.key.clone())
}

fn programs_of(known: &Known) -> bool {
    has_programs(&known.kind) || !known.programs.is_empty()
}

/// The device's parts.
pub fn parts(known: &Known) -> Vec<Part> {
    let mut main = Vec::new();
    if programs_of(known) {
        let mut features = vec!["remote_start", "stop"];
        if known.commands.iter().any(|c| c == PAUSE) {
            features.push("pause");
        }
        let mut names: Vec<String> = Vec::new();
        for p in &known.programs {
            if !names.contains(&p.name) {
                names.push(p.name.clone());
            }
        }
        let mut cap = PartCapability::new("operational_state")
            .with_features(&features)
            .with_values(&["program", "ends_at", "progress", "remote_start"]);
        if !names.is_empty() {
            cap = cap.with_limit("program", Limits::new().options(names));
        }
        main.push(cap);
    }
    if known.settings.iter().any(|s| s == POWER) {
        main.push(PartCapability::new("onoff"));
    }
    if known.status.iter().any(|s| s == CAVITY) {
        main.push(PartCapability::new("temperature_measurement"));
    }
    let mut parts = Vec::new();
    if !main.is_empty() {
        parts.push(Part::new("main", main));
    }
    for (part, key, label) in DOORS {
        if known.status.iter().any(|s| s == key) {
            parts.push(Part::new(*part, vec![PartCapability::new("contact")]).label(label.to_string()));
        }
    }
    for (part, key, label) in SWITCHES {
        if known.settings.iter().any(|s| s == key) {
            parts.push(Part::new(*part, vec![PartCapability::new("onoff")]).label(label.to_string()));
        }
    }
    if known.settings.iter().any(|s| s == LIGHTING) {
        let mut caps = vec![PartCapability::new("onoff")];
        if known.settings.iter().any(|s| s == BRIGHTNESS) {
            caps.push(PartCapability::new("level").with_limit("level", Limits::range(10.0, 100.0)));
        }
        parts.push(
            Part::new("light", caps)
                .kind("light".to_owned())
                .label("Light".to_owned()),
        );
    }
    parts
}

/// The device as the core sees it; none for an appliance this module can
/// show nothing of.
pub fn device(known: &Known, availability: Availability, suggested_name: Option<String>) -> Option<Device> {
    let parts = parts(known);
    if parts.is_empty() {
        return None;
    }
    let d = Device::new(
        known.id.clone(),
        vec![Identifier::new("vendor", format!("homeconnect:{}", known.id))],
        availability,
        parts,
    )
    .maker((!known.brand.is_empty()).then(|| known.brand.clone()))
    .model((!known.vib.is_empty()).then(|| known.vib.clone()))
    .model_id((!known.enumber.is_empty()).then(|| known.enumber.clone()))
    .kind(kind(&known.kind).map(str::to_owned))
    .suggested_name(suggested_name);
    Some(d)
}

/// One value of a part.
pub type Value = (&'static str, &'static str, &'static str, Data);

fn temperature(item: &Item) -> Option<f64> {
    let v = item.value.as_f64()?;
    Some(match item.unit.as_deref() {
        Some("°F") | Some("F") => (v - 32.0) * 5.0 / 9.0,
        _ => v,
    })
}

/// Every value of the appliance now.
pub fn values(known: &Known, live: &Live) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    if programs_of(known) {
        let state = op_state(live);
        out.push(("main", "operational_state", "state", Data::Text(state.into())));
        let running = matches!(state, "running" | "paused" | "delayed");
        let program = live
            .get(ACTIVE)
            .and_then(Json::as_str)
            .filter(|_| running)
            .or_else(|| live.get(SELECTED).and_then(Json::as_str))
            .map(|k| Data::Text(program_name(known, k)))
            .unwrap_or(Data::Null);
        out.push(("main", "operational_state", "program", program));
        let ends = live
            .items
            .get(REMAINING)
            .filter(|_| running)
            .and_then(|i| Some(i.at.saturating_add(i.value.as_i64()?.saturating_mul(1000))))
            .map(|ms| Data::Text(homesm_base::time::format_rfc3339(ms / 1000 * 1000)))
            .unwrap_or(Data::Null);
        out.push(("main", "operational_state", "ends_at", ends));
        let progress = live
            .get(PROGRESS)
            .filter(|_| running)
            .and_then(Json::as_f64)
            .map_or(Data::Null, |p| Data::Number(p.clamp(0.0, 100.0)));
        out.push(("main", "operational_state", "progress", progress));
        if let Some(b) = live.get(REMOTE_START).and_then(Json::as_bool) {
            out.push(("main", "operational_state", "remote_start", Data::Bool(b)));
        }
    }
    if known.settings.iter().any(|s| s == POWER)
        && let Some(p) = live.tail(POWER)
    {
        out.push(("main", "onoff", "on", Data::Bool(p == "On")));
    }
    if let Some(t) = live.items.get(CAVITY).and_then(temperature) {
        out.push((
            "main",
            "temperature_measurement",
            "temperature",
            Data::Number((t * 10.0).round() / 10.0),
        ));
    }
    for (part, key, _) in DOORS {
        if let Some(t) = live.tail(key) {
            out.push((part, "contact", "open", Data::Bool(t == "Open")));
        }
    }
    for (part, key, _) in SWITCHES {
        if let Some(b) = live.get(key).and_then(Json::as_bool) {
            out.push((part, "onoff", "on", Data::Bool(b)));
        }
    }
    if let Some(b) = live.get(LIGHTING).and_then(Json::as_bool) {
        out.push(("light", "onoff", "on", Data::Bool(b)));
    }
    if let Some(l) = live.get(BRIGHTNESS).and_then(Json::as_f64) {
        out.push(("light", "level", "level", Data::Number(l.clamp(0.0, 100.0))));
    }
    out
}

/// The setting a part's on/off is, and its value for on and off.
pub fn switch_setting(known: &Known, part: &str, on: bool) -> Option<(&'static str, Json)> {
    match part {
        "main" => {
            let off = known.power_off.as_deref().unwrap_or("Off");
            let v = if on { "On" } else { off };
            Some((POWER, Json::String(format!("BSH.Common.EnumType.PowerState.{v}"))))
        }
        "super_cool" => Some((SUPER_COOL, Json::Bool(on))),
        "super_freeze" => Some((SUPER_FREEZE, Json::Bool(on))),
        "light" => Some((LIGHTING, Json::Bool(on))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::store::Program;
    use serde_json::json;

    fn dishwasher() -> Known {
        Known {
            id: "BOSCH-SMV68TX06E-68A40E5B2F1D".into(),
            kind: "Dishwasher".into(),
            brand: "Bosch".into(),
            vib: "SMV68TX06E".into(),
            enumber: "SMV68TX06E/74".into(),
            programs: vec![
                Program {
                    key: "Dishcare.Dishwasher.Program.Eco50".into(),
                    name: "Eco 50°".into(),
                },
                Program {
                    key: "Dishcare.Dishwasher.Program.Auto2".into(),
                    name: "Auto 45-65°".into(),
                },
            ],
            commands: vec![PAUSE.into(), RESUME.into()],
            settings: vec![POWER.into()],
            status: vec![OPERATION_STATE.into(), DOOR_STATE.into(), REMOTE_START.into()],
            power_off: Some("Off".into()),
            read_at: 0,
        }
    }

    fn get<'a>(v: &'a [Value], part: &str, value: &str) -> Option<&'a Data> {
        v.iter().find(|x| x.0 == part && x.2 == value).map(|x| &x.3)
    }

    #[test]
    fn a_dishwasher_has_a_program_a_door_and_power() {
        let d = device(&dishwasher(), Availability::Online, Some("Dishwasher".into())).unwrap();
        assert_eq!(d.kind.as_deref(), Some("dishwasher"));
        assert_eq!(d.maker.as_deref(), Some("Bosch"));
        let v = serde_json::to_value(&d).unwrap();
        let main = &v["parts"][0];
        assert_eq!(main["part"], "main");
        let op = &main["capabilities"][0];
        assert_eq!(op["capability"], "operational_state");
        assert_eq!(op["features"], json!(["remote_start", "stop", "pause"]));
        assert_eq!(
            op["limits"]["program"]["options"],
            json!(["Eco 50°", "Auto 45-65°"])
        );
        assert_eq!(main["capabilities"][1]["capability"], "onoff");
        assert_eq!(v["parts"][1]["part"], "door");
        assert_eq!(
            v["identifiers"][0]["value"],
            "homeconnect:BOSCH-SMV68TX06E-68A40E5B2F1D"
        );
    }

    #[test]
    fn states_programs_and_the_time_left() {
        let k = dishwasher();
        let mut l = Live::default();
        assert_eq!(op_state(&l), "idle");
        l.set(POWER, json!("BSH.Common.EnumType.PowerState.Off"), None, 0);
        assert_eq!(op_state(&l), "off");
        l.set(
            OPERATION_STATE,
            json!("BSH.Common.EnumType.OperationState.Ready"),
            None,
            0,
        );
        assert_eq!(op_state(&l), "off", "switched off wins over ready");
        l.set(POWER, json!("BSH.Common.EnumType.PowerState.On"), None, 0);
        for (hc, ours) in [
            ("Inactive", "off"),
            ("Ready", "idle"),
            ("DelayedStart", "delayed"),
            ("Run", "running"),
            ("Pause", "paused"),
            ("ActionRequired", "action_required"),
            ("Finished", "finished"),
            ("Error", "error"),
            ("Aborting", "running"),
        ] {
            l.set(
                OPERATION_STATE,
                json!(format!("BSH.Common.EnumType.OperationState.{hc}")),
                None,
                0,
            );
            assert_eq!(op_state(&l), ours, "{hc}");
        }
        l.set(
            OPERATION_STATE,
            json!("BSH.Common.EnumType.OperationState.Run"),
            None,
            0,
        );
        l.set(SELECTED, json!("Dishcare.Dishwasher.Program.Auto2"), None, 0);
        l.set(ACTIVE, json!("Dishcare.Dishwasher.Program.Eco50"), None, 0);
        l.set(REMAINING, json!(3600), Some("seconds".into()), 1_800_000_000_000);
        l.set(PROGRESS, json!(42), Some("%".into()), 0);
        l.set(DOOR_STATE, json!("BSH.Common.EnumType.DoorState.Locked"), None, 0);
        l.set(REMOTE_START, json!(false), None, 0);
        let v = values(&k, &l);
        assert_eq!(get(&v, "main", "program"), Some(&Data::Text("Eco 50°".into())));
        assert_eq!(
            get(&v, "main", "ends_at"),
            Some(&Data::Text("2027-01-15T09:00:00.000Z".into()))
        );
        assert_eq!(get(&v, "main", "progress"), Some(&Data::Number(42.0)));
        assert_eq!(get(&v, "main", "remote_start"), Some(&Data::Bool(false)));
        assert_eq!(get(&v, "door", "open"), Some(&Data::Bool(false)));
        assert_eq!(get(&v, "main", "on"), Some(&Data::Bool(true)));
        // Not running: the selected program, no end and no progress.
        l.set(
            OPERATION_STATE,
            json!("BSH.Common.EnumType.OperationState.Ready"),
            None,
            0,
        );
        let v = values(&k, &l);
        assert_eq!(
            get(&v, "main", "program"),
            Some(&Data::Text("Auto 45-65°".into()))
        );
        assert_eq!(get(&v, "main", "ends_at"), Some(&Data::Null));
        assert_eq!(get(&v, "main", "progress"), Some(&Data::Null));
        assert_eq!(
            program_key(&k, "eco 50°").as_deref(),
            Some("Dishcare.Dishwasher.Program.Eco50")
        );
        assert_eq!(program_key(&k, "Quick"), None);
        assert_eq!(program_name(&k, "Dishcare.Dishwasher.Program.Quick45"), "Quick45");
    }

    #[test]
    fn an_oven_fridge_and_hood() {
        let oven = Known {
            kind: "Oven".into(),
            settings: vec![POWER.into()],
            status: vec![CAVITY.into(), DOOR_STATE.into()],
            power_off: Some("Standby".into()),
            ..dishwasher()
        };
        let mut l = Live::default();
        l.set(CAVITY, json!(392), Some("°F".into()), 0);
        assert_eq!(
            get(&values(&oven, &l), "main", "temperature"),
            Some(&Data::Number(200.0))
        );
        assert_eq!(
            switch_setting(&oven, "main", false),
            Some((POWER, json!("BSH.Common.EnumType.PowerState.Standby")))
        );
        let fridge = Known {
            kind: "FridgeFreezer".into(),
            programs: vec![],
            commands: vec![],
            settings: vec![SUPER_COOL.into(), SUPER_FREEZE.into()],
            status: vec![FRIDGE_DOOR.into(), FREEZER_DOOR.into()],
            ..dishwasher()
        };
        let p: Vec<String> = parts(&fridge).iter().map(|p| p.part.clone()).collect();
        assert_eq!(p, ["fridge_door", "freezer_door", "super_cool", "super_freeze"]);
        let hood = Known {
            kind: "Hood".into(),
            programs: vec![],
            settings: vec![LIGHTING.into(), BRIGHTNESS.into()],
            status: vec![],
            ..dishwasher()
        };
        let p = parts(&hood);
        assert_eq!(p.last().unwrap().part, "light");
        assert_eq!(kind("Hood"), Some("hood"));
        assert_eq!(kind("CleaningRobot"), None);
        let robot = Known {
            kind: "CleaningRobot".into(),
            programs: vec![],
            settings: vec![],
            status: vec![],
            ..dishwasher()
        };
        assert!(device(&robot, Availability::Online, None).is_none());
        assert_eq!(
            alert("Dishcare.Dishwasher.Event.RinseAidNearlyEmpty"),
            Some("Rinse aid nearly empty")
        );
        assert_eq!(alert(FINISHED), None);
    }
}
