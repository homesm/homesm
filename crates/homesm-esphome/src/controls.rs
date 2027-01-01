//! The entities that do more than switch or measure: covers, climates,
//! locks, fans, valves, sirens, alarm panels and media players. Each becomes
//! a part with its catalogue capabilities, its states become readings, and
//! commands become the device's own requests (`docs/modules/esphome.md`,
//! "Mapping").

use homesm_base::Data;
use homesm_protocol::{CommandParams, Limits, PartCapability, RpcError, code};

use crate::map::{ClimateRole, Context, Mapped, Plan, Role, Values, arg_err, number, tidy, wide};
use crate::proto::{
    self, ClimateCommand, ClimateState, Entity, EntityKind, FanCommand, StateValue, alarm, climate, id, lock,
    media, supports as can,
};

/// The catalogue's range of set temperatures, °C.
const SETPOINT_MIN: f64 = 4.0;
const SETPOINT_MAX: f64 = 35.0;

/// 0–1 as a whole percentage.
fn pct(x: f32) -> f64 {
    (wide(x) * 100.0).round().clamp(0.0, 100.0)
}

/// A climate mode in the catalogue's words. Both of ESPHome's automatic
/// modes (keeping between two temperatures, and the device's own) are
/// `auto`.
fn mode_name(m: u32) -> Option<&'static str> {
    Some(match m {
        climate::OFF => "off",
        climate::HEAT => "heat",
        climate::COOL => "cool",
        climate::HEAT_COOL | climate::AUTO => "auto",
        climate::FAN_ONLY => "fan_only",
        climate::DRY => "dry",
        _ => return None,
    })
}

/// ESPHome's mode for a catalogue mode, among those the device has.
fn mode_number(name: &str, modes: &[u32]) -> Option<u32> {
    let want: &[u32] = match name {
        "off" => &[climate::OFF],
        "heat" => &[climate::HEAT],
        "cool" => &[climate::COOL],
        "auto" => &[climate::HEAT_COOL, climate::AUTO],
        "fan_only" => &[climate::FAN_ONLY],
        "dry" => &[climate::DRY],
        _ => return None,
    };
    want.iter().find(|m| modes.contains(m)).copied()
}

fn fan_mode_name(n: u32) -> Option<&'static str> {
    climate::FAN_MODES.get(n as usize).copied()
}

/// The climate's fan modes that are speeds, slowest first: two or more, or
/// none.
fn levels(fan_modes: &[u32]) -> Vec<u32> {
    let mut l: Vec<u32> = Vec::new();
    for m in [
        climate::FAN_LOW,
        climate::FAN_MEDIUM,
        climate::FAN_MIDDLE,
        climate::FAN_HIGH,
    ] {
        // Medium and middle are the same step.
        if fan_modes.contains(&m) && !(m == climate::FAN_MIDDLE && l.contains(&climate::FAN_MEDIUM)) {
            l.push(m);
        }
    }
    if l.len() < 2 { Vec::new() } else { l }
}

fn level_speed(i: usize, n: usize) -> f64 {
    ((i + 1) as f64 * 100.0 / n as f64).round()
}

/// The part of a control entity: its role, capabilities and declared kind.
/// `None` for an entity that is not a control, or that this module leaves
/// out (a lock that wants a code).
pub fn part(e: &Entity) -> Option<(Role, Vec<PartCapability>, Option<&'static str>)> {
    Some(match e.kind {
        EntityKind::Cover => {
            let (position, tilt, stop) = (
                e.supports(can::POSITION),
                e.supports(can::TILT),
                e.supports(can::STOP),
            );
            let mut values = vec!["position", "moving"];
            let mut features = Vec::new();
            if position {
                features.push("position");
            }
            if tilt {
                values.push("tilt");
                features.push("tilt");
            }
            let kind = match e.device_class.as_str() {
                "blind" => Some("blind"),
                "curtain" => Some("curtain"),
                "shutter" => Some("shutter"),
                "garage" => Some("garage_door"),
                "gate" => Some("gate"),
                _ => None,
            };
            (
                Role::Cover { position, tilt, stop },
                vec![
                    PartCapability::new("window_covering")
                        .with_values(&values)
                        .with_features(&features),
                ],
                kind,
            )
        }
        EntityKind::Climate => {
            let modes = e.modes.clone();
            let mut names: Vec<String> = Vec::new();
            for n in ["off", "heat", "cool", "auto", "fan_only", "dry"] {
                if mode_number(n, &modes).is_some() {
                    names.push(n.to_owned());
                }
            }
            let (min, max) = (
                f64::from(e.min).max(SETPOINT_MIN),
                f64::from(e.max).min(SETPOINT_MAX),
            );
            let setpoint = Limits::new()
                .min((e.min > 0.0 && min < max).then_some(min))
                .max((e.max > 0.0 && min < max).then_some(max))
                .step((e.step > 0.0).then(|| wide(e.step)));
            let action = e.supports(can::ACTION);
            let mut th = PartCapability::new("thermostat")
                .with_limit("setpoint", setpoint)
                .with_limit("mode", Limits::new().options(names));
            if action {
                th = th.with_values(&["action"]);
            }
            let mut caps = vec![th];
            let current = e.supports(can::CURRENT_TEMPERATURE);
            let humidity = e.supports(can::CURRENT_HUMIDITY);
            if current {
                caps.push(PartCapability::new("temperature_measurement"));
            }
            if humidity {
                caps.push(PartCapability::new("humidity_measurement"));
            }
            let levels = levels(&e.fan_modes);
            if !levels.is_empty() {
                let mut options: Vec<String> = e
                    .fan_modes
                    .iter()
                    .filter_map(|m| fan_mode_name(*m))
                    .map(str::to_owned)
                    .collect();
                options.extend(e.options.iter().cloned());
                caps.push(
                    PartCapability::new("fan")
                        .with_values(&["mode"])
                        .with_limit("mode", Limits::new().options(options)),
                );
            }
            let kind = if modes.contains(&climate::DRY) || modes.contains(&climate::FAN_ONLY) {
                Some("air_conditioner")
            } else if modes
                .iter()
                .any(|m| matches!(*m, climate::HEAT | climate::COOL | climate::HEAT_COOL))
            {
                Some("thermostat")
            } else {
                None
            };
            (
                Role::Climate(Box::new(ClimateRole {
                    current,
                    humidity,
                    two_point: e.supports(can::TWO_POINT),
                    action,
                    modes,
                    fan_modes: e.fan_modes.clone(),
                    custom_fan_modes: e.options.clone(),
                    levels,
                })),
                caps,
                kind,
            )
        }
        // A lock that wants a code is left out: the catalogue's lock takes
        // none.
        EntityKind::Lock if e.supports(can::CODE) => return None,
        EntityKind::Lock => (Role::Lock, vec![PartCapability::new("lock")], Some("lock")),
        EntityKind::Fan => {
            let speeds = match (e.supports(can::SPEED), e.speed_count) {
                (false, _) => 0,
                // ESPHome counts 100 speeds when the fan does not say.
                (true, 0) => 100,
                (true, n) => n,
            };
            let mut caps = vec![PartCapability::new("onoff")];
            if speeds > 0 || !e.options.is_empty() {
                let mut fan = PartCapability::new("fan");
                if !e.options.is_empty() {
                    fan = fan
                        .with_values(&["mode"])
                        .with_limit("mode", Limits::new().options(e.options.clone()));
                }
                caps.push(fan);
            }
            (
                Role::Fan {
                    speeds,
                    presets: e.options.clone(),
                },
                caps,
                Some("fan"),
            )
        }
        EntityKind::Valve => {
            let position = e.supports(can::POSITION);
            let mut c = PartCapability::new("valve");
            if position {
                c = c.with_values(&["level"]);
            }
            (Role::Valve { position }, vec![c], Some("valve"))
        }
        EntityKind::Siren => (
            Role::Siren {
                duration: e.supports(can::DURATION),
            },
            vec![PartCapability::new("siren")],
            Some("siren"),
        ),
        EntityKind::AlarmPanel => (
            Role::Alarm {
                features: e.features,
                code_to_arm: e.supports(can::CODE_TO_ARM),
                code_to_disarm: e.supports(can::CODE),
            },
            vec![PartCapability::new("alarm_panel")],
            Some("alarm"),
        ),
        EntityKind::MediaPlayer => (
            Role::Media {
                pause: e.supports(can::PAUSE),
            },
            vec![
                PartCapability::new("media_playback"),
                PartCapability::new("volume").with_values(&["muted"]),
            ],
            Some("media_player"),
        ),
        _ => return None,
    })
}

/// A climate's set temperature as one number: with two, the one its mode
/// keeps (heat the lower, cool the upper), otherwise their middle.
fn setpoint(c: &ClimateRole, s: &ClimateState) -> Option<f64> {
    let v = if c.two_point {
        match s.mode {
            climate::HEAT => wide(s.low),
            climate::COOL => wide(s.high),
            _ => (wide(s.low) + wide(s.high)) / 2.0,
        }
    } else {
        wide(s.target)
    };
    v.is_finite().then(|| (v * 100.0).round() / 100.0)
}

fn alarm_state(n: u32) -> Option<&'static str> {
    Some(match n {
        alarm::DISARMED => "disarmed",
        alarm::ARMED_HOME => "armed_home",
        // Close relatives: away for longer, home with some zones left out.
        alarm::ARMED_AWAY | alarm::ARMED_VACATION => "armed_away",
        alarm::ARMED_CUSTOM_BYPASS => "armed_home",
        alarm::ARMED_NIGHT => "armed_night",
        alarm::ARMING => "arming",
        alarm::PENDING => "pending",
        alarm::TRIGGERED => "triggered",
        _ => return None,
    })
}

/// Whether an alarm panel's state means it went off.
pub fn triggered(v: &StateValue) -> bool {
    matches!(v, StateValue::Enum(alarm::TRIGGERED))
}

fn moving(operation: u32) -> &'static str {
    match operation {
        1 => "opening",
        2 => "closing",
        _ => "stopped",
    }
}

/// The readings of a control's state message.
pub fn readings(role: &Role, v: &StateValue) -> Values {
    let mut out: Values = Vec::new();
    match (role, v) {
        (
            Role::Cover { tilt, .. },
            StateValue::Cover {
                position,
                tilt: t,
                operation,
            },
        ) => {
            out.push(("window_covering", "position", Data::Number(pct(*position))));
            if *tilt {
                out.push(("window_covering", "tilt", Data::Number(pct(*t))));
            }
            out.push(("window_covering", "moving", Data::Text(moving(*operation).into())));
        }
        (Role::Valve { position: has }, StateValue::Valve { position, operation }) => {
            let state = match operation {
                1 => "opening",
                2 => "closing",
                _ if *position > 0.0 => "open",
                _ => "closed",
            };
            out.push(("valve", "state", Data::Text(state.into())));
            if *has {
                out.push(("valve", "level", Data::Number(pct(*position))));
            }
        }
        (
            Role::Fan { speeds, presets },
            StateValue::Fan {
                on,
                speed_level,
                preset,
            },
        ) => {
            out.push(("onoff", "on", Data::Bool(*on)));
            if *speeds > 0 {
                let s = (f64::from(*speed_level) * 100.0 / f64::from(*speeds))
                    .round()
                    .clamp(0.0, 100.0);
                out.push(("fan", "speed", Data::Number(s)));
            }
            if !presets.is_empty() {
                let d = if preset.is_empty() {
                    Data::Null
                } else {
                    Data::Text(preset.clone())
                };
                out.push(("fan", "mode", d));
            }
        }
        (Role::Climate(c), StateValue::Climate(s)) => {
            if let Some(t) = setpoint(c, s) {
                out.push(("thermostat", "setpoint", Data::Number(t)));
            }
            if let Some(m) = mode_name(s.mode) {
                out.push(("thermostat", "mode", Data::Text(m.into())));
            }
            if c.action {
                let a = match s.action {
                    climate::ACTION_OFF | climate::ACTION_IDLE => Some("idle"),
                    climate::ACTION_HEATING => Some("heating"),
                    climate::ACTION_COOLING => Some("cooling"),
                    climate::ACTION_FAN => Some("fan"),
                    climate::ACTION_DRYING => Some("drying"),
                    climate::ACTION_DEFROSTING => Some("defrosting"),
                    // An action of a later ESPHome is not guessed at.
                    _ => None,
                };
                if let Some(a) = a {
                    out.push(("thermostat", "action", Data::Text(a.into())));
                }
            }
            if c.current && s.current_temperature.is_finite() {
                out.push((
                    "temperature_measurement",
                    "temperature",
                    Data::Number(tidy(wide(s.current_temperature))),
                ));
            }
            if c.humidity && s.current_humidity.is_finite() {
                out.push((
                    "humidity_measurement",
                    "humidity",
                    Data::Number(tidy(wide(s.current_humidity))),
                ));
            }
            if !c.levels.is_empty() {
                let name = if s.custom_fan_mode.is_empty() {
                    fan_mode_name(s.fan_mode).map(str::to_owned)
                } else {
                    Some(s.custom_fan_mode.clone())
                };
                if s.custom_fan_mode.is_empty() {
                    if s.fan_mode == climate::FAN_OFF {
                        out.push(("fan", "speed", Data::Number(0.0)));
                    } else if let Some(i) = c.levels.iter().position(|l| *l == s.fan_mode) {
                        out.push(("fan", "speed", Data::Number(level_speed(i, c.levels.len()))));
                    }
                }
                if let Some(n) = name {
                    out.push(("fan", "mode", Data::Text(n)));
                }
            }
        }
        (Role::Lock, StateValue::Enum(n)) => {
            let s = match *n {
                lock::LOCKED => Some("locked"),
                lock::UNLOCKED => Some("unlocked"),
                lock::JAMMED => Some("jammed"),
                lock::OPEN => Some("unlocked"),
                // Locking, unlocking and opening are on the way: the last
                // state stands until the lock gets there.
                _ => None,
            };
            if let Some(s) = s {
                out.push(("lock", "state", Data::Text(s.into())));
            }
        }
        (Role::Siren { .. }, StateValue::Bool(b)) => out.push(("siren", "active", Data::Bool(*b))),
        (Role::Alarm { .. }, StateValue::Enum(n)) => {
            if let Some(s) = alarm_state(*n) {
                out.push(("alarm_panel", "state", Data::Text(s.into())));
            }
        }
        (Role::Media { .. }, StateValue::Media { state, volume, muted }) => {
            let s = match *state {
                media::PLAYING | media::ANNOUNCING => Some("playing"),
                media::PAUSED => Some("paused"),
                media::IDLE | media::ON => Some("stopped"),
                media::OFF => Some("off"),
                _ => None,
            };
            if let Some(s) = s {
                out.push(("media_playback", "state", Data::Text(s.into())));
            }
            out.push(("volume", "volume", Data::Number(pct(*volume))));
            out.push(("volume", "muted", Data::Bool(*muted)));
        }
        _ => {}
    }
    out
}

fn text(p: &CommandParams, arg: &str) -> Result<String, RpcError> {
    p.args
        .get(arg)
        .and_then(Data::as_str)
        .map(str::to_owned)
        .ok_or_else(|| arg_err(arg, &format!("{arg} is needed")))
}

fn one(cap: &'static str, value: &'static str, d: Data) -> Vec<Values> {
    vec![vec![(cap, value, d)]]
}

fn either(cap: &'static str, value: &'static str, a: &str, b: &str) -> Vec<Values> {
    vec![
        vec![(cap, value, Data::Text(a.into()))],
        vec![(cap, value, Data::Text(b.into()))],
    ]
}

/// Turns a checked command for a control into the request for the device.
pub fn plan(m: &Mapped, p: &CommandParams, ctx: &Context) -> Result<Plan, RpcError> {
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} {} is not supported by this device", p.capability, p.command),
        )
    };
    let (key, dev) = (m.key, m.device_id);
    let cmd = (p.capability.as_str(), p.command.as_str());
    let (msg_type, body, expect) = match &m.role {
        Role::Cover { position, tilt, stop } => {
            let c = |pos: Option<f32>, t: Option<f32>, s: bool| proto::cover_command(key, dev, pos, t, s);
            match cmd.1 {
                "open" => (
                    id::COVER_COMMAND,
                    c(Some(1.0), None, false),
                    vec![
                        vec![("window_covering", "position", Data::Number(100.0))],
                        vec![("window_covering", "moving", Data::Text("opening".into()))],
                    ],
                ),
                "close" => (
                    id::COVER_COMMAND,
                    c(Some(0.0), None, false),
                    vec![
                        vec![("window_covering", "position", Data::Number(0.0))],
                        vec![("window_covering", "moving", Data::Text("closing".into()))],
                    ],
                ),
                "stop" if *stop => (
                    id::COVER_COMMAND,
                    c(None, None, true),
                    one("window_covering", "moving", Data::Text("stopped".into())),
                ),
                "set_position" if *position => {
                    let want = number(p, "position")?.clamp(0.0, 100.0).round();
                    let mut expect = one("window_covering", "position", Data::Number(want));
                    if let Some(StateValue::Cover { position: now, .. }) = ctx.state {
                        let now = pct(*now);
                        let way = if want > now + 1.0 {
                            Some("opening")
                        } else if want < now - 1.0 {
                            Some("closing")
                        } else {
                            None
                        };
                        if let Some(w) = way {
                            expect.push(vec![("window_covering", "moving", Data::Text(w.into()))]);
                        }
                    }
                    (
                        id::COVER_COMMAND,
                        c(Some((want / 100.0) as f32), None, false),
                        expect,
                    )
                }
                "set_tilt" if *tilt => {
                    let want = number(p, "tilt")?.clamp(0.0, 100.0).round();
                    (
                        id::COVER_COMMAND,
                        c(None, Some((want / 100.0) as f32), false),
                        one("window_covering", "tilt", Data::Number(want)),
                    )
                }
                _ => return Err(unsupported()),
            }
        }
        Role::Valve { position } => match cmd.1 {
            "open" => (
                id::VALVE_COMMAND,
                proto::valve_command(key, dev, Some(1.0)),
                either("valve", "state", "open", "opening"),
            ),
            "close" => (
                id::VALVE_COMMAND,
                proto::valve_command(key, dev, Some(0.0)),
                either("valve", "state", "closed", "closing"),
            ),
            "set_level" if *position => {
                let want = number(p, "level")?.clamp(0.0, 100.0).round();
                (
                    id::VALVE_COMMAND,
                    proto::valve_command(key, dev, Some((want / 100.0) as f32)),
                    one("valve", "level", Data::Number(want)),
                )
            }
            _ => return Err(unsupported()),
        },
        Role::Lock => {
            let (command, state) = match cmd.1 {
                "lock" => (lock::LOCK, "locked"),
                "unlock" => (lock::UNLOCK, "unlocked"),
                _ => return Err(unsupported()),
            };
            (
                id::LOCK_COMMAND,
                proto::lock_command(key, dev, command),
                one("lock", "state", Data::Text(state.into())),
            )
        }
        Role::Fan { speeds, presets } => {
            let mut f = FanCommand {
                key,
                device_id: dev,
                ..Default::default()
            };
            let expect = match cmd {
                ("onoff", c) => {
                    let state = match c {
                        "turn_on" => true,
                        "turn_off" => false,
                        "toggle" => !ctx.on.unwrap_or(false),
                        _ => return Err(unsupported()),
                    };
                    f.state = Some(state);
                    one("onoff", "on", Data::Bool(state))
                }
                ("fan", "set_speed") if *speeds > 0 => {
                    let want = number(p, "speed")?.clamp(0.0, 100.0);
                    if want <= 0.0 {
                        f.state = Some(false);
                        one("onoff", "on", Data::Bool(false))
                    } else {
                        let n = f64::from(*speeds);
                        let level = (want * n / 100.0).round().clamp(1.0, n);
                        f.state = Some(true);
                        f.speed_level = Some(level as i32);
                        vec![vec![
                            ("onoff", "on", Data::Bool(true)),
                            ("fan", "speed", Data::Number((level * 100.0 / n).round())),
                        ]]
                    }
                }
                ("fan", "set_mode") if !presets.is_empty() => {
                    let mode = text(p, "mode")?;
                    if !presets.contains(&mode) {
                        return Err(arg_err(
                            "mode",
                            &format!("mode {mode:?} is not one of this fan's"),
                        ));
                    }
                    f.state = Some(true);
                    f.preset = Some(mode.clone());
                    one("fan", "mode", Data::Text(mode))
                }
                _ => return Err(unsupported()),
            };
            (id::FAN_COMMAND, f.encode(), expect)
        }
        Role::Climate(c) => {
            let mut cc = ClimateCommand {
                key,
                device_id: dev,
                ..Default::default()
            };
            let expect = match cmd {
                ("thermostat", "set_setpoint") => {
                    let want = number(p, "setpoint")?;
                    if c.two_point {
                        let (mode, low, high) = match ctx.state {
                            Some(StateValue::Climate(s)) => (s.mode, wide(s.low), wide(s.high)),
                            _ => (climate::HEAT_COOL, want - 1.0, want + 1.0),
                        };
                        match mode {
                            climate::HEAT => cc.low = Some(want as f32),
                            climate::COOL => cc.high = Some(want as f32),
                            _ => {
                                // Both move, keeping the band between them.
                                let gap = if high > low { high - low } else { 2.0 };
                                cc.low = Some((want - gap / 2.0) as f32);
                                cc.high = Some((want + gap / 2.0) as f32);
                            }
                        }
                    } else {
                        cc.target = Some(want as f32);
                    }
                    one(
                        "thermostat",
                        "setpoint",
                        Data::Number((want * 100.0).round() / 100.0),
                    )
                }
                ("thermostat", "set_mode") => {
                    let name = text(p, "mode")?;
                    cc.mode = Some(
                        mode_number(&name, &c.modes)
                            .ok_or_else(|| arg_err("mode", &format!("this device has no mode {name}")))?,
                    );
                    one("thermostat", "mode", Data::Text(name))
                }
                ("fan", "set_speed") if !c.levels.is_empty() => {
                    let want = number(p, "speed")?.clamp(0.0, 100.0);
                    if want <= 0.0 && c.fan_modes.contains(&climate::FAN_OFF) {
                        cc.fan_mode = Some(climate::FAN_OFF);
                        one("fan", "speed", Data::Number(0.0))
                    } else {
                        let n = c.levels.len();
                        let i = ((want * n as f64 / 100.0).round() as usize).clamp(1, n) - 1;
                        cc.fan_mode = Some(c.levels[i]);
                        one("fan", "speed", Data::Number(level_speed(i, n)))
                    }
                }
                ("fan", "set_mode") if !c.levels.is_empty() => {
                    let name = text(p, "mode")?;
                    match climate::FAN_MODES.iter().position(|m| *m == name) {
                        Some(n) if c.fan_modes.contains(&(n as u32)) => cc.fan_mode = Some(n as u32),
                        _ if c.custom_fan_modes.contains(&name) => cc.custom_fan_mode = Some(name.clone()),
                        _ => return Err(arg_err("mode", &format!("this device has no fan mode {name}"))),
                    }
                    one("fan", "mode", Data::Text(name))
                }
                _ => return Err(unsupported()),
            };
            (id::CLIMATE_COMMAND, cc.encode(), expect)
        }
        Role::Siren { duration } => match cmd.1 {
            "start" => {
                let secs = match p.args.get("duration").and_then(Data::as_str) {
                    Some(d) if *duration => {
                        let ms = homesm_base::time::parse_duration(d)
                            .ok_or_else(|| arg_err("duration", "duration is a duration such as PT30S"))?;
                        Some(((ms + 999) / 1000).clamp(1, 1800) as u32)
                    }
                    _ => None,
                };
                (
                    id::SIREN_COMMAND,
                    proto::siren_command(key, dev, true, secs),
                    one("siren", "active", Data::Bool(true)),
                )
            }
            "stop" => (
                id::SIREN_COMMAND,
                proto::siren_command(key, dev, false, None),
                one("siren", "active", Data::Bool(false)),
            ),
            _ => return Err(unsupported()),
        },
        Role::Alarm {
            features,
            code_to_arm,
            code_to_disarm,
        } => {
            let needs_code = || {
                RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the alarm panel wants its code, and none was given when the device was added",
                )
            };
            match cmd.1 {
                "arm" => {
                    let mode = text(p, "mode")?;
                    let (command, feature) = match mode.as_str() {
                        "armed_home" => (alarm::ARM_HOME, alarm::FEATURE_HOME),
                        "armed_away" => (alarm::ARM_AWAY, alarm::FEATURE_AWAY),
                        "armed_night" => (alarm::ARM_NIGHT, alarm::FEATURE_NIGHT),
                        _ => return Err(arg_err("mode", "mode is armed_home, armed_away or armed_night")),
                    };
                    if *features != 0 && features & feature == 0 {
                        return Err(arg_err("mode", &format!("this alarm panel has no {mode}")));
                    }
                    let code = match (code_to_arm, ctx.code) {
                        (true, None) => return Err(needs_code()),
                        (true, Some(c)) => c,
                        (false, _) => "",
                    };
                    let mut expect = one("alarm_panel", "state", Data::Text(mode));
                    // An exit delay first: the panel arming is its answer.
                    expect.push(vec![("alarm_panel", "state", Data::Text("arming".into()))]);
                    expect.push(vec![("alarm_panel", "state", Data::Text("pending".into()))]);
                    (
                        id::ALARM_PANEL_COMMAND,
                        proto::alarm_command(key, dev, command, code),
                        expect,
                    )
                }
                "disarm" => {
                    let code = match (code_to_disarm, ctx.code) {
                        (true, None) => return Err(needs_code()),
                        (_, Some(c)) => c,
                        (false, None) => "",
                    };
                    (
                        id::ALARM_PANEL_COMMAND,
                        proto::alarm_command(key, dev, alarm::DISARM, code),
                        one("alarm_panel", "state", Data::Text("disarmed".into())),
                    )
                }
                _ => return Err(unsupported()),
            }
        }
        Role::Media { pause } => match cmd {
            ("media_playback", c) => {
                let (command, state) = match c {
                    "play" => (media::PLAY, "playing"),
                    "pause" if *pause => (media::PAUSE, "paused"),
                    "stop" => (media::STOP, "stopped"),
                    _ => return Err(unsupported()),
                };
                (
                    id::MEDIA_PLAYER_COMMAND,
                    proto::media_command(key, dev, Some(command), None),
                    one("media_playback", "state", Data::Text(state.into())),
                )
            }
            ("volume", "set_volume") => {
                let want = number(p, "volume")?.clamp(0.0, 100.0).round();
                (
                    id::MEDIA_PLAYER_COMMAND,
                    proto::media_command(key, dev, None, Some((want / 100.0) as f32)),
                    one("volume", "volume", Data::Number(want)),
                )
            }
            ("volume", "mute") => {
                let muted = p
                    .args
                    .get("muted")
                    .and_then(Data::as_bool)
                    .ok_or_else(|| arg_err("muted", "muted is true or false"))?;
                let command = if muted { media::MUTE } else { media::UNMUTE };
                (
                    id::MEDIA_PLAYER_COMMAND,
                    proto::media_command(key, dev, Some(command), None),
                    one("volume", "muted", Data::Bool(muted)),
                )
            }
            _ => return Err(unsupported()),
        },
        _ => return Err(unsupported()),
    };
    Ok(Plan {
        msg_type,
        body,
        expect,
    })
}

/// Whether an entity wants a code that the person enters at set-up: an
/// alarm panel that asks for one to arm or disarm.
pub fn wants_code(entities: &[Entity]) -> bool {
    entities.iter().any(|e| {
        e.kind == EntityKind::AlarmPanel
            && !e.disabled
            && (e.supports(can::CODE) || e.supports(can::CODE_TO_ARM))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::fake::key;
    use crate::map::tests::{cmd, fake_profile};
    use crate::map::{Layout, layout, readings as read};
    use homesm_protocol::Part;
    use serde_json::json;

    fn part<'a>(l: &'a Layout, id: &str) -> &'a Part {
        l.parts.iter().find(|p| p.part == id).unwrap()
    }

    fn caps(p: &Part) -> Vec<&str> {
        p.capabilities.iter().map(|c| c.capability.as_str()).collect()
    }

    fn ctx() -> Context<'static> {
        Context::default()
    }

    #[test]
    fn controls_are_laid_out() {
        let l = layout(&fake_profile());
        let blind = part(&l, "blind");
        assert_eq!(blind.kind.as_deref(), Some("blind"));
        assert_eq!(blind.capabilities[0].values, ["position", "moving", "tilt"]);
        assert_eq!(blind.capabilities[0].features, ["position", "tilt"]);
        let hp = part(&l, "heat_pump");
        assert_eq!(hp.kind.as_deref(), Some("air_conditioner"), "it dries and fans");
        assert_eq!(
            caps(hp),
            [
                "thermostat",
                "temperature_measurement",
                "humidity_measurement",
                "fan"
            ]
        );
        let th = &hp.capabilities[0];
        let sp = &th.limits["setpoint"];
        assert_eq!((sp.min, sp.max, sp.step), (Some(16.0), Some(30.0), Some(0.5)));
        assert_eq!(
            th.limits["mode"].options.as_deref().unwrap(),
            ["off", "heat", "cool", "auto", "fan_only", "dry"]
        );
        assert_eq!(th.values, ["action"]);
        assert_eq!(
            hp.capabilities[3].limits["mode"].options.as_deref().unwrap(),
            ["auto", "low", "medium", "high", "Night"]
        );
        assert_eq!(part(&l, "front_lock").kind.as_deref(), Some("lock"));
        let fan = part(&l, "ceiling_fan");
        assert_eq!(caps(fan), ["onoff", "fan"]);
        assert_eq!(
            fan.capabilities[1].limits["mode"].options.as_deref().unwrap(),
            ["Breeze"]
        );
        assert_eq!(
            part(&l, "water_valve").capabilities[0].values,
            Vec::<String>::new()
        );
        assert_eq!(caps(part(&l, "siren")), ["siren"]);
        assert_eq!(part(&l, "alarm").kind.as_deref(), Some("alarm"));
        let sp = part(&l, "speaker");
        assert_eq!(caps(sp), ["media_playback", "volume"]);
        assert_eq!(sp.kind.as_deref(), Some("media_player"));
        assert!(wants_code(&fake_profile().entities));
    }

    #[test]
    fn control_states_become_readings() {
        let l = layout(&fake_profile());
        let r = |k: u32, v: StateValue| read(l.entity(k, 0).unwrap(), &v);
        assert_eq!(
            r(
                key::BLIND,
                StateValue::Cover {
                    position: 0.25,
                    tilt: 0.5,
                    operation: 1
                }
            ),
            [
                ("window_covering", "position", Data::Number(25.0)),
                ("window_covering", "tilt", Data::Number(50.0)),
                ("window_covering", "moving", Data::Text("opening".into())),
            ]
        );
        let valve = |position, operation| r(key::VALVE, StateValue::Valve { position, operation });
        assert_eq!(valve(0.0, 0), [("valve", "state", Data::Text("closed".into()))]);
        assert_eq!(valve(1.0, 0), [("valve", "state", Data::Text("open".into()))]);
        assert_eq!(valve(0.0, 1), [("valve", "state", Data::Text("opening".into()))]);
        assert_eq!(
            r(
                key::FAN,
                StateValue::Fan {
                    on: true,
                    speed_level: 2,
                    preset: String::new()
                }
            ),
            [
                ("onoff", "on", Data::Bool(true)),
                ("fan", "speed", Data::Number(67.0)),
                ("fan", "mode", Data::Null),
            ]
        );
        let cs = ClimateState {
            mode: climate::HEAT,
            current_temperature: 20.5,
            target: 21.5,
            action: climate::ACTION_HEATING,
            fan_mode: climate::FAN_MEDIUM,
            current_humidity: 40.0,
            ..Default::default()
        };
        assert_eq!(
            r(key::HEAT_PUMP, StateValue::Climate(Box::new(cs.clone()))),
            [
                ("thermostat", "setpoint", Data::Number(21.5)),
                ("thermostat", "mode", Data::Text("heat".into())),
                ("thermostat", "action", Data::Text("heating".into())),
                ("temperature_measurement", "temperature", Data::Number(20.5)),
                ("humidity_measurement", "humidity", Data::Number(40.0)),
                ("fan", "speed", Data::Number(67.0)),
                ("fan", "mode", Data::Text("medium".into())),
            ]
        );
        // With two set temperatures: the one the mode keeps, or the middle.
        let mut two = l.entity(key::HEAT_PUMP, 0).unwrap().clone();
        if let Role::Climate(c) = &mut two.role {
            c.two_point = true;
        }
        let mut s2 = ClimateState {
            mode: climate::HEAT_COOL,
            low: 20.0,
            high: 24.0,
            ..cs
        };
        assert_eq!(
            read(&two, &StateValue::Climate(Box::new(s2.clone())))[0],
            ("thermostat", "setpoint", Data::Number(22.0))
        );
        s2.mode = climate::COOL;
        assert_eq!(
            read(&two, &StateValue::Climate(Box::new(s2)))[0],
            ("thermostat", "setpoint", Data::Number(24.0))
        );
        assert_eq!(
            r(key::LOCK, StateValue::Enum(lock::LOCKED)),
            [("lock", "state", Data::Text("locked".into()))]
        );
        assert_eq!(r(key::LOCK, StateValue::Enum(4)), Vec::new(), "locking");
        assert_eq!(
            r(key::LOCK, StateValue::Enum(lock::OPEN)),
            [("lock", "state", Data::Text("unlocked".into()))]
        );
        assert_eq!(r(key::ALARM, StateValue::Enum(8)), Vec::new(), "disarming");
        let defrost = ClimateState {
            mode: climate::HEAT,
            action: climate::ACTION_DEFROSTING,
            ..Default::default()
        };
        assert!(
            r(key::HEAT_PUMP, StateValue::Climate(Box::new(defrost))).contains(&(
                "thermostat",
                "action",
                Data::Text("defrosting".into())
            )),
            "defrosting"
        );
        let later = ClimateState {
            mode: climate::HEAT,
            action: 8,
            ..Default::default()
        };
        assert!(
            r(key::HEAT_PUMP, StateValue::Climate(Box::new(later)))
                .iter()
                .all(|(_, v, _)| *v != "action"),
            "an action ESPHome may add later"
        );
        assert_eq!(
            r(key::ALARM, StateValue::Enum(alarm::ARMED_VACATION)),
            [("alarm_panel", "state", Data::Text("armed_away".into()))]
        );
        assert!(triggered(&StateValue::Enum(alarm::TRIGGERED)));
        assert_eq!(
            r(
                key::SPEAKER,
                StateValue::Media {
                    state: media::PLAYING,
                    volume: 0.5,
                    muted: false
                }
            ),
            [
                ("media_playback", "state", Data::Text("playing".into())),
                ("volume", "volume", Data::Number(50.0)),
                ("volume", "muted", Data::Bool(false)),
            ]
        );
    }

    fn planned(
        l: &Layout,
        part: &str,
        cap: &str,
        command: &str,
        args: serde_json::Value,
        c: &Context,
    ) -> Result<Plan, RpcError> {
        plan(l.target(part, cap).unwrap(), &cmd(part, cap, command, args), c)
    }

    #[test]
    fn control_commands_are_planned() {
        let l = layout(&fake_profile());

        let shut = StateValue::Cover {
            position: 0.0,
            tilt: 0.0,
            operation: 0,
        };
        let c = Context {
            state: Some(&shut),
            ..Default::default()
        };
        let p = planned(
            &l,
            "blind",
            "window_covering",
            "set_position",
            json!({"position": 40}),
            &c,
        )
        .unwrap();
        assert_eq!(
            p.body,
            proto::cover_command(key::BLIND, 0, Some(0.4), None, false)
        );
        assert_eq!(
            p.expect,
            [
                vec![("window_covering", "position", Data::Number(40.0))],
                vec![("window_covering", "moving", Data::Text("opening".into()))],
            ]
        );
        let p = planned(&l, "blind", "window_covering", "stop", json!({}), &ctx()).unwrap();
        assert_eq!(p.body, proto::cover_command(key::BLIND, 0, None, None, true));
        let p = planned(
            &l,
            "heat_pump",
            "thermostat",
            "set_setpoint",
            json!({"setpoint": 22.5}),
            &ctx(),
        )
        .unwrap();
        let want = ClimateCommand {
            key: key::HEAT_PUMP,
            target: Some(22.5),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode());
        let p = planned(
            &l,
            "heat_pump",
            "thermostat",
            "set_mode",
            json!({"mode": "auto"}),
            &ctx(),
        )
        .unwrap();
        let want = ClimateCommand {
            key: key::HEAT_PUMP,
            mode: Some(climate::HEAT_COOL),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode(), "keeping between two temperatures");
        let p = planned(&l, "heat_pump", "fan", "set_speed", json!({"speed": 100}), &ctx()).unwrap();
        assert_eq!(p.expect, [vec![("fan", "speed", Data::Number(100.0))]]);
        let p = planned(
            &l,
            "heat_pump",
            "fan",
            "set_mode",
            json!({"mode": "Night"}),
            &ctx(),
        )
        .unwrap();
        let want = ClimateCommand {
            key: key::HEAT_PUMP,
            custom_fan_mode: Some("Night".into()),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode());
        assert_eq!(
            planned(
                &l,
                "heat_pump",
                "fan",
                "set_mode",
                json!({"mode": "quiet"}),
                &ctx()
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
        // Two set temperatures move together, keeping their band.
        let mut two = l.target("heat_pump", "thermostat").unwrap().clone();
        if let Role::Climate(c) = &mut two.role {
            c.two_point = true;
        }
        let band = StateValue::Climate(Box::new(ClimateState {
            mode: climate::HEAT_COOL,
            low: 20.0,
            high: 24.0,
            ..Default::default()
        }));
        let c = Context {
            state: Some(&band),
            ..Default::default()
        };
        let p = plan(
            &two,
            &cmd("heat_pump", "thermostat", "set_setpoint", json!({"setpoint": 23})),
            &c,
        )
        .unwrap();
        let want = ClimateCommand {
            key: key::HEAT_PUMP,
            low: Some(21.0),
            high: Some(25.0),
            ..Default::default()
        };
        assert_eq!(p.body, want.encode());
        let p = planned(&l, "front_lock", "lock", "unlock", json!({}), &ctx()).unwrap();
        assert_eq!(p.body, proto::lock_command(key::LOCK, 0, lock::UNLOCK));
        assert_eq!(p.expect, [vec![("lock", "state", Data::Text("unlocked".into()))]]);
        let p = planned(
            &l,
            "ceiling_fan",
            "fan",
            "set_speed",
            json!({"speed": 50}),
            &ctx(),
        )
        .unwrap();
        assert_eq!(
            p.expect[0][1],
            ("fan", "speed", Data::Number(67.0)),
            "the nearer of 3 speeds"
        );
        let p = planned(&l, "ceiling_fan", "fan", "set_speed", json!({"speed": 0}), &ctx()).unwrap();
        assert_eq!(p.expect, [vec![("onoff", "on", Data::Bool(false))]]);
        assert_eq!(
            planned(
                &l,
                "ceiling_fan",
                "fan",
                "set_mode",
                json!({"mode": "Gale"}),
                &ctx()
            )
            .unwrap_err()
            .code,
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            planned(
                &l,
                "water_valve",
                "valve",
                "set_level",
                json!({"level": 30}),
                &ctx()
            )
            .unwrap_err()
            .code,
            code::UNSUPPORTED_COMMAND,
            "a valve without a position"
        );
        let p = planned(
            &l,
            "siren",
            "siren",
            "start",
            json!({"duration": "PT9.5S"}),
            &ctx(),
        )
        .unwrap();
        assert_eq!(p.body, proto::siren_command(key::SIREN, 0, true, Some(10)));
        let p = planned(
            &l,
            "alarm",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_home"}),
            &ctx(),
        )
        .unwrap();
        assert_eq!(p.body, proto::alarm_command(key::ALARM, 0, alarm::ARM_HOME, ""));
        assert_eq!(p.expect.len(), 3, "armed, arming or pending");
        assert_eq!(
            planned(&l, "alarm", "alarm_panel", "disarm", json!({}), &ctx())
                .unwrap_err()
                .code,
            code::UNSUPPORTED_COMMAND,
            "no code was given"
        );
        let c = Context {
            code: Some("1234"),
            ..Default::default()
        };
        let p = planned(&l, "alarm", "alarm_panel", "disarm", json!({}), &c).unwrap();
        assert_eq!(p.body, proto::alarm_command(key::ALARM, 0, alarm::DISARM, "1234"));
        let p = planned(&l, "speaker", "media_playback", "pause", json!({}), &ctx()).unwrap();
        assert_eq!(
            p.body,
            proto::media_command(key::SPEAKER, 0, Some(media::PAUSE), None)
        );
        assert!(planned(&l, "speaker", "media_playback", "next", json!({}), &ctx()).is_err());
        let p = planned(
            &l,
            "speaker",
            "volume",
            "set_volume",
            json!({"volume": 30}),
            &ctx(),
        )
        .unwrap();
        assert_eq!(p.body, proto::media_command(key::SPEAKER, 0, None, Some(0.3)));
        let p = planned(&l, "speaker", "volume", "mute", json!({"muted": true}), &ctx()).unwrap();
        assert_eq!(p.expect, [vec![("volume", "muted", Data::Bool(true))]]);
    }
}
