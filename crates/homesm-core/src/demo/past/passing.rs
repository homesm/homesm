//! The states a device is in only on its way to another, or for as long as
//! something sounds: how long each takes, and what comes after it. A past
//! that knew nothing of them would leave an alarm arming for hours.

use homesm_base::Data;

/// A state that passes.
#[derive(Debug)]
pub struct Passing {
    /// The capability and its value.
    pub of: (&'static str, &'static str),
    /// The state: one of its options, or `true`.
    pub is: &'static str,
    /// For how long, in seconds.
    pub seconds: i64,
    /// What may come after it. The first where the day says nothing.
    pub then: &'static [&'static str],
}

const fn passing(
    of: (&'static str, &'static str),
    is: &'static str,
    seconds: i64,
    then: &'static [&'static str],
) -> Passing {
    Passing {
        of,
        is,
        seconds,
        then,
    }
}

const OFF: &[&str] = &["false"];
const ALARM: (&str, &str) = ("alarm_panel", "state");
const VALVE: (&str, &str) = ("valve", "state");
const COVERING: (&str, &str) = ("window_covering", "moving");
const THERMOSTAT: (&str, &str) = ("thermostat", "action");

/// Every state that passes. The times are those of the simulated devices
/// where they have them: 30 s to leave the house, 20 s for a blind, 30 s to
/// the dock, 3 minutes of a siren.
pub const ALL: &[Passing] = &[
    passing(ALARM, "arming", 30, &["armed_away", "armed_home", "armed_night"]),
    passing(ALARM, "pending", 30, &["disarmed", "triggered"]),
    passing(("alarm", "state"), "ringing", 180, &["off", "snoozed"]),
    passing(("camera", "motion"), "true", 20, OFF),
    passing(("camera", "person"), "true", 20, OFF),
    passing(("camera", "vehicle"), "true", 20, OFF),
    passing(("camera", "animal"), "true", 20, OFF),
    passing(("siren", "active"), "true", 180, OFF),
    passing(("speed_test", "running"), "true", 25, OFF),
    passing(COVERING, "opening", 20, &["stopped"]),
    passing(COVERING, "closing", 20, &["stopped"]),
    passing(VALVE, "opening", 10, &["open"]),
    passing(VALVE, "closing", 10, &["closed"]),
    passing(("vacuum", "state"), "returning", 30, &["docked"]),
    passing(THERMOSTAT, "preheating", 120, &["heating", "idle"]),
    passing(THERMOSTAT, "defrosting", 480, &["heating", "idle"]),
    passing(
        ("ev_charger", "state"),
        "preparing",
        20,
        &["charging", "suspended_by_car"],
    ),
    passing(("ev_charger", "state"), "finishing", 20, &["available"]),
    passing(("internet_connection", "state"), "connecting", 15, &["connected"]),
    passing(
        ("internet_connection", "state"),
        "disconnecting",
        5,
        &["disconnected"],
    ),
    passing(("internet_line", "state"), "starting", 60, &["up"]),
    passing(("program", "state"), "starting", 5, &["running"]),
    passing(("program", "state"), "stopping", 5, &["stopped"]),
];

impl Passing {
    /// What comes after it.
    pub fn after(&self, is: &Data) -> bool {
        self.then.iter().any(|s| same(s, is))
    }

    /// What comes after it where the day says nothing.
    pub fn usual(&self) -> Data {
        data(self.then.first().copied().unwrap_or_default())
    }

    pub fn ms(&self) -> i64 {
        self.seconds * homesm_base::time::SECOND
    }
}

fn data(s: &str) -> Data {
    match s {
        "true" => Data::Bool(true),
        "false" => Data::Bool(false),
        other => Data::Text(other.to_owned()),
    }
}

fn same(s: &str, is: &Data) -> bool {
    match is {
        Data::Bool(b) => s == if *b { "true" } else { "false" },
        other => other.as_str() == Some(s),
    }
}

/// The state of a value, when it is one that passes.
pub fn of(capability: &str, value: &str, is: &Data) -> Option<&'static Passing> {
    ALL.iter().find(|p| p.of == (capability, value) && same(p.is, is))
}

#[cfg(test)]
mod tests {
    use homesm_base::catalogue::{Catalogue, ValueType};

    use super::*;

    /// States whose names sound as if they passed, which last as long as the
    /// day, or what the device works on, has them.
    const LASTING: &[&str] = &[
        "alarm_panel.state triggered",
        "data_export.state waiting",
        "data_export.state writing",
        "energy_storage.state charging",
        "energy_storage.state discharging",
        "ev_charger.state charging",
        "media_playback.state playing",
        "operational_state.state finished",
        "operational_state.state running",
        "printer.state printing",
        "program.state running",
        "storage_health.state repairing",
        "thermostat.action cooling",
        "thermostat.action drying",
        "thermostat.action heating",
        "timer.state running",
        "vacuum.state cleaning",
        "vehicle.charging charging",
    ];
    /// On and off that last until something changes them.
    const SWITCHES: &[&str] = &[
        "alarm.skip_next",
        "battery.low",
        "carbon_monoxide.detected",
        "contact.open",
        "ev_charger.plugged",
        "flag.on",
        "home_energy.always_on_estimated",
        "network_access.allowed",
        "network_radio.in_use",
        "occupancy.occupied",
        "onoff.on",
        "operational_state.remote_start",
        "presence.present",
        "rain_radar.rain",
        "reachability.reachable",
        "smoke.detected",
        "target_position.present",
        "ups.replace_battery",
        "vehicle.climate",
        "vehicle.doors_open",
        "vehicle.locked",
        "vehicle.windows_open",
        "volume.muted",
        "water_leak.leak",
        "weather.daylight",
        "workday.today",
        "workday.tomorrow",
    ];

    /// Every state of the catalogue that passes stands in the table: a new
    /// one of a capability is either there or said to last.
    #[test]
    fn the_catalogue_has_no_other_state_that_passes() {
        let sounds = |s: &str| s.ends_with("ing") || ["pending", "finished", "triggered"].contains(&s);
        let mut unknown = Vec::new();
        let mut seen = Vec::new();
        for c in &Catalogue::get().capabilities {
            for v in &c.values {
                let name = format!("{}.{}", c.id, v.id);
                let states: Vec<&str> = match v.kind {
                    ValueType::Boolean => vec!["true"],
                    _ => v.options.iter().map(String::as_str).collect(),
                };
                for s in states {
                    let known = of(&c.id, &v.id, &data(s)).is_some();
                    let full = format!("{name} {s}");
                    let lasts = LASTING.contains(&full.as_str())
                        || (s == "true" && SWITCHES.contains(&name.as_str()));
                    assert!(!(known && lasts), "{full} both passes and lasts");
                    if known || lasts {
                        seen.push(if s == "true" { name.clone() } else { full });
                    } else if s == "true" || sounds(s) {
                        unknown.push(full);
                    }
                }
            }
        }
        assert!(
            unknown.is_empty(),
            "do these pass (the table ALL) or last (LASTING, SWITCHES)? {unknown:?}"
        );
        let listed = ALL.iter().map(|p| match p.is {
            "true" => format!("{}.{}", p.of.0, p.of.1),
            is => format!("{}.{} {is}", p.of.0, p.of.1),
        });
        let listed = listed.chain(LASTING.iter().chain(SWITCHES).map(|s| (*s).to_owned()));
        let gone: Vec<String> = listed.filter(|l| !seen.contains(l)).collect();
        assert!(gone.is_empty(), "the catalogue has no such states: {gone:?}");
        for p in ALL {
            let v = Catalogue::get().capability(p.of.0).and_then(|c| c.value(p.of.1));
            for s in p.then.iter().filter(|s| **s != "false") {
                assert!(v.is_some_and(|v| v.options.iter().any(|o| o == s)), "{p:?}");
            }
        }
    }
}
