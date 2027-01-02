//! The kinds a home needs on (docs/contracts/api.md, "The power hunt" and
//! "Calibration by switching"; architecture.md, "Energy"): one list, which
//! the power hunt never offers as a card (hunt.rs) and a calibration never
//! switches (calibrate.rs), of the device or of its part.

use crate::model::DeviceRec;

/// The kinds a home needs on, of a device or of its part; its meters too.
pub const NEVER: [&str; 25] = [
    "fridge",
    "router",
    "access_point",
    "network_switch",
    "nas",
    "ups",
    "alarm",
    "siren",
    "smoke_sensor",
    "leak_sensor",
    "lock",
    "camera",
    "doorbell",
    "heat_pump",
    "water_heater",
    "thermostat",
    "radiator_valve",
    "valve",
    "power_meter",
    "grid_meter",
    "home_meter",
    "home_battery",
    "solar_inverter",
    "ev_charger",
    "computer",
];

/// Whether `d`'s part `part` is of a kind the home needs on: the device's
/// kind or the part's.
pub fn needed_on(d: &DeviceRec, part: &str) -> bool {
    [d.kind.as_str(), d.part_kind(part).as_str()]
        .iter()
        .any(|k| NEVER.contains(k))
}
