//! A fake ESPHome device for the tests: the device's side of the native
//! API, plain or encrypted (the responder of the Noise handshake, with a
//! known key), with an API password on request. It lists a switch, a light,
//! binary sensors, sensors, buttons and an event entity, answers commands
//! as ESPHome does (a switch sends no state when nothing changed; a light
//! always answers with its target state), and can push changes, stop and
//! start again on the same port.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::sync::{Arc, Mutex};

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

use crate::conn::{self, Conn};
use crate::noise::Responder;
use crate::proto::{Reader, Writer, id};

pub type Msg = (u32, Vec<u8>);

/// What the fake is.
#[derive(Debug, Clone)]
pub struct Setup {
    pub name: String,
    pub friendly: String,
    pub mac: String,
    pub key: Option<[u8; 32]>,
    /// An older ESPHome: it answers `Connect` (with its API password, or
    /// none) and closes the connection when the entities are asked for
    /// before it. A current one has no `Connect` and ignores the message.
    pub legacy: bool,
    pub password: Option<String>,
    /// List responses, as the device sends them.
    pub entities: Vec<Msg>,
}

/// Entity keys of the fake.
pub mod key {
    pub const RELAY: u32 = 1;
    pub const LAMP: u32 = 2;
    pub const MOTION: u32 = 3;
    pub const DOOR: u32 = 4;
    pub const TEMPERATURE: u32 = 5;
    pub const HUMIDITY: u32 = 6;
    pub const POWER: u32 = 7;
    pub const ENERGY: u32 = 8;
    pub const VOLTAGE: u32 = 9;
    pub const SIGNAL: u32 = 10;
    pub const IDENTIFY: u32 = 11;
    pub const RESTART: u32 = 12;
    pub const BUTTON: u32 = 13;
    pub const STATUS_LED: u32 = 14;
    pub const BLIND: u32 = 20;
    pub const HEAT_PUMP: u32 = 21;
    pub const LOCK: u32 = 22;
    pub const SAFE: u32 = 23;
    pub const FAN: u32 = 24;
    pub const VALVE: u32 = 25;
    pub const SIREN: u32 = 26;
    pub const ALARM: u32 = 27;
    pub const SPEAKER: u32 = 28;
    pub const CO2: u32 = 30;
    pub const PM25: u32 = 31;
    pub const TVOC: u32 = 32;
    pub const PRESSURE: u32 = 33;
    pub const AQI: u32 = 34;
    pub const VOC_MASS: u32 = 35;
    pub const SMOKE: u32 = 36;
    pub const CO: u32 = 37;
    pub const GAS: u32 = 38;
    /// The LD2450's presence, and the sensors of the people it follows.
    pub const RADAR_PRESENCE: u32 = 100;
    /// Person `n` (1 to 3): `what` 0 for X, 1 for Y, 2 for speed.
    pub const fn radar(n: u32, what: u32) -> u32 {
        100 + 10 * n + what
    }
}

/// The alarm panel's code.
pub const ALARM_CODE: &str = "1234";

/// The key the encrypted fake uses, as a person would paste it.
pub const KEY_BASE64: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";

fn entities() -> Vec<Msg> {
    let sensor = |obj: &str, key: u32, name: &str, class: &str, unit: &str, cat: u64| {
        (
            id::LIST_SENSOR,
            Writer::new()
                .string(1, obj)
                .fixed32(2, key)
                .string(3, name)
                .string(6, unit)
                .int(7, 1)
                .string(9, class)
                // State class: the energy drawn only grows
                // (`total_increasing`); the rest are measurements.
                .uint(10, if class == "energy" { 2 } else { 1 })
                .uint(13, cat)
                .finish(),
        )
    };
    let binary = |obj: &str, key: u32, name: &str, class: &str| {
        (
            id::LIST_BINARY_SENSOR,
            Writer::new()
                .string(1, obj)
                .fixed32(2, key)
                .string(3, name)
                .string(5, class)
                .finish(),
        )
    };
    let button = |obj: &str, key: u32, name: &str, class: &str, cat: u64| {
        (
            id::LIST_BUTTON,
            Writer::new()
                .string(1, obj)
                .fixed32(2, key)
                .string(3, name)
                .uint(7, cat)
                .string(8, class)
                .finish(),
        )
    };
    vec![
        binary("motion", key::MOTION, "Motion", "motion"),
        binary("front_door", key::DOOR, "Front door", "door"),
        (
            id::LIST_LIGHT,
            Writer::new()
                .string(1, "lamp")
                .fixed32(2, key::LAMP)
                .string(3, "Lamp")
                .float(9, 153.0)
                .float(10, 500.0)
                .string(11, "None")
                .string(11, "Rainbow")
                .string(11, "Candle")
                .uint(12, 11)
                .uint(12, 35)
                .finish(),
        ),
        sensor(
            "temperature",
            key::TEMPERATURE,
            "Temperature",
            "temperature",
            "°F",
            0,
        ),
        sensor("humidity", key::HUMIDITY, "Humidity", "humidity", "%", 0),
        sensor("power", key::POWER, "Power", "power", "W", 0),
        sensor("energy", key::ENERGY, "Energy", "energy", "kWh", 0),
        sensor("voltage", key::VOLTAGE, "Voltage", "voltage", "V", 0),
        sensor(
            "wifi_signal",
            key::SIGNAL,
            "WiFi signal",
            "signal_strength",
            "dBm",
            2,
        ),
        (
            id::LIST_SWITCH,
            Writer::new()
                .string(1, "relay")
                .fixed32(2, key::RELAY)
                .string(3, "Relay")
                .string(9, "outlet")
                .finish(),
        ),
        (
            id::LIST_SWITCH,
            Writer::new()
                .string(1, "status_led")
                .fixed32(2, key::STATUS_LED)
                .string(3, "Status LED")
                .uint(8, 1)
                .finish(),
        ),
        button("identify", key::IDENTIFY, "Identify", "identify", 1),
        button("restart", key::RESTART, "Restart", "restart", 1),
        (
            id::LIST_EVENT,
            Writer::new()
                .string(1, "button")
                .fixed32(2, key::BUTTON)
                .string(3, "Button")
                .string(8, "button")
                .string(9, "single")
                .string(9, "double")
                .string(9, "long")
                .finish(),
        ),
        sensor("co2", key::CO2, "CO2", "carbon_dioxide", "ppm", 0),
        sensor("pm25", key::PM25, "PM2.5", "pm25", "µg/m³", 0),
        sensor(
            "tvoc",
            key::TVOC,
            "TVOC",
            "volatile_organic_compounds_parts",
            "ppb",
            0,
        ),
        sensor(
            "pressure",
            key::PRESSURE,
            "Pressure",
            "atmospheric_pressure",
            "inHg",
            0,
        ),
        sensor("aqi", key::AQI, "AQI", "aqi", "", 0),
        sensor(
            "voc_mass",
            key::VOC_MASS,
            "VOC",
            "volatile_organic_compounds",
            "µg/m³",
            0,
        ),
        binary("smoke", key::SMOKE, "Smoke", "smoke"),
        binary("co", key::CO, "Carbon monoxide", "carbon_monoxide"),
        binary("gas", key::GAS, "Gas", "gas"),
        (
            id::LIST_COVER,
            Writer::new()
                .string(1, "blind")
                .fixed32(2, key::BLIND)
                .string(3, "Blind")
                .bool(6, true)
                .bool(7, true)
                .string(8, "blind")
                .bool(12, true)
                .finish(),
        ),
        (
            id::LIST_CLIMATE,
            Writer::new()
                .string(1, "heat_pump")
                .fixed32(2, key::HEAT_PUMP)
                .string(3, "Heat pump")
                .bool(5, true)
                .repeated(7, &[0, 3, 2, 1, 4, 5])
                .float(8, 16.0)
                .float(9, 30.0)
                .float(10, 0.5)
                .bool(12, true)
                .repeated(13, &[2, 3, 4, 5])
                .string(15, "Night")
                .bool(22, true)
                .finish(),
        ),
        (
            id::LIST_LOCK,
            Writer::new()
                .string(1, "front_lock")
                .fixed32(2, key::LOCK)
                .string(3, "Front door lock")
                .finish(),
        ),
        (
            id::LIST_LOCK,
            Writer::new()
                .string(1, "safe")
                .fixed32(2, key::SAFE)
                .string(3, "Safe")
                .bool(10, true)
                .string(11, "number")
                .finish(),
        ),
        (
            id::LIST_FAN,
            Writer::new()
                .string(1, "ceiling_fan")
                .fixed32(2, key::FAN)
                .string(3, "Ceiling fan")
                .bool(5, true)
                .bool(6, true)
                .int(8, 3)
                .string(12, "Breeze")
                .finish(),
        ),
        (
            id::LIST_VALVE,
            Writer::new()
                .string(1, "water_valve")
                .fixed32(2, key::VALVE)
                .string(3, "Water valve")
                .string(8, "water")
                .finish(),
        ),
        (
            id::LIST_SIREN,
            Writer::new()
                .string(1, "siren")
                .fixed32(2, key::SIREN)
                .string(3, "Siren")
                .bool(8, true)
                .finish(),
        ),
        (
            id::LIST_ALARM_PANEL,
            Writer::new()
                .string(1, "alarm")
                .fixed32(2, key::ALARM)
                .string(3, "Alarm")
                .uint(8, 7)
                .bool(9, true)
                .finish(),
        ),
        (
            id::LIST_MEDIA_PLAYER,
            Writer::new()
                .string(1, "speaker")
                .fixed32(2, key::SPEAKER)
                .string(3, "Speaker")
                .bool(8, true)
                .finish(),
        ),
        // A kind this module does not read.
        (
            18,
            Writer::new()
                .string(1, "uptime_text")
                .fixed32(2, 99)
                .string(3, "Uptime")
                .finish(),
        ),
    ]
}

/// An LD2450's entities: its presence, then X, Y and speed of each of the
/// three people it follows ([`key::radar`]), with the icons ESPHome's
/// `ld2450` gives them.
fn radar_entities() -> Vec<Msg> {
    let mut out = vec![(
        id::LIST_BINARY_SENSOR,
        Writer::new()
            .string(1, "presence")
            .fixed32(2, key::RADAR_PRESENCE)
            .string(3, "Presence")
            .string(5, "occupancy")
            .finish(),
    )];
    for n in 1..=3 {
        for (what, i, unit, class, icon) in [
            ("x", 0, "mm", "distance", "mdi:alpha-x-box-outline"),
            ("y", 1, "mm", "distance", "mdi:alpha-y-box-outline"),
            ("speed", 2, "mm/s", "speed", "mdi:speedometer-slow"),
        ] {
            out.push((
                id::LIST_SENSOR,
                Writer::new()
                    .string(1, &format!("target-{n}_{what}"))
                    .fixed32(2, key::radar(n, i))
                    .string(3, &format!("Target-{n} {}", what.to_uppercase()))
                    .string(5, icon)
                    .string(6, unit)
                    .string(9, class)
                    .finish(),
            ));
        }
    }
    out
}

impl Setup {
    /// An ESP32 with an LD2450 radar and nothing else.
    pub fn ld2450() -> Setup {
        Setup {
            name: "living-radar".into(),
            friendly: "Living room radar".into(),
            mac: "AA:BB:CC:00:00:03".into(),
            key: None,
            legacy: false,
            password: None,
            entities: radar_entities(),
        }
    }

    pub fn plain() -> Setup {
        Setup {
            name: "test-node".into(),
            friendly: "Test node".into(),
            mac: "AA:BB:CC:00:00:01".into(),
            key: None,
            legacy: false,
            password: None,
            entities: entities(),
        }
    }
    pub fn encrypted() -> Setup {
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = i as u8 + 1;
        }
        Setup {
            name: "test-node-enc".into(),
            friendly: "Test node".into(),
            mac: "AA:BB:CC:00:00:02".into(),
            key: Some(k),
            legacy: false,
            password: None,
            entities: entities(),
        }
    }
}

/// What the fake's entities show.
#[derive(Debug, Clone)]
pub struct State {
    pub relay: bool,
    pub lamp_on: bool,
    pub brightness: f32,
    pub rgb: (f32, f32, f32),
    pub color_brightness: f32,
    pub mireds: f32,
    pub effect: String,
    pub motion: bool,
    pub door: bool,
    pub temperature_f: f32,
    pub humidity: f32,
    pub power: f32,
    pub energy_kwh: f32,
    pub voltage: f32,
    pub signal: f32,
    /// The blind: 0 closed to 1 open.
    pub blind: f32,
    pub tilt: f32,
    pub climate_mode: u32,
    pub target: f32,
    pub fan_mode: u32,
    pub custom_fan_mode: String,
    pub locked: bool,
    pub fan_on: bool,
    pub fan_level: i32,
    pub fan_preset: String,
    pub valve: f32,
    pub siren: bool,
    pub alarm: u32,
    pub media: u32,
    pub volume: f32,
    pub muted: bool,
    /// A Bluetooth proxy: what it can (`bluetooth::feature`; 0 for none),
    /// whether it scans actively now, and by its own configuration.
    pub proxy_features: u32,
    pub scan_active: bool,
    pub scan_configured_active: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            relay: false,
            lamp_on: true,
            brightness: 0.5,
            rgb: (1.0, 1.0, 1.0),
            color_brightness: 1.0,
            mireds: 370.0,
            effect: "None".into(),
            motion: false,
            door: false,
            temperature_f: 71.6,
            humidity: 45.5,
            power: 12.5,
            energy_kwh: 1.234,
            voltage: 230.1,
            signal: -61.0,
            blind: 0.0,
            tilt: 0.0,
            climate_mode: 3,
            target: 21.0,
            fan_mode: 2,
            custom_fan_mode: String::new(),
            locked: true,
            fan_on: false,
            fan_level: 0,
            fan_preset: String::new(),
            valve: 0.0,
            siren: false,
            alarm: 0,
            media: 1,
            volume: 0.5,
            muted: false,
            proxy_features: 0,
            scan_active: true,
            scan_configured_active: true,
        }
    }
}

pub fn switch_state(key: u32, on: bool) -> Msg {
    (
        id::SWITCH_STATE,
        Writer::new().fixed32(1, key).bool(2, on).finish(),
    )
}

pub fn binary_state(key: u32, on: bool) -> Msg {
    (
        id::BINARY_SENSOR_STATE,
        Writer::new().fixed32(1, key).bool(2, on).finish(),
    )
}

/// A sensor with no state: ESPHome's unknown.
pub fn sensor_unknown(key: u32) -> Msg {
    (
        id::SENSOR_STATE,
        Writer::new().fixed32(1, key).bool(3, true).finish(),
    )
}

pub fn sensor_state(key: u32, v: f32) -> Msg {
    (
        id::SENSOR_STATE,
        Writer::new().fixed32(1, key).float(2, v).finish(),
    )
}

pub fn alarm_state(state: u32) -> Msg {
    (
        id::ALARM_PANEL_STATE,
        Writer::new()
            .fixed32(1, key::ALARM)
            .uint(2, u64::from(state))
            .finish(),
    )
}

fn cover_state(position: f32, tilt: f32, operation: u64) -> Msg {
    (
        id::COVER_STATE,
        Writer::new()
            .fixed32(1, key::BLIND)
            .float(3, position)
            .float(4, tilt)
            .uint(5, operation)
            .finish(),
    )
}

fn valve_state(position: f32, operation: u64) -> Msg {
    (
        id::VALVE_STATE,
        Writer::new()
            .fixed32(1, key::VALVE)
            .float(2, position)
            .uint(3, operation)
            .finish(),
    )
}

/// The fields of a message by number (the last of each).
fn fields(buf: &[u8]) -> std::collections::HashMap<u32, crate::proto::Wire<'_>> {
    let mut f = std::collections::HashMap::new();
    let mut r = Reader::new(buf);
    while let Ok(Some((n, v))) = r.next_field() {
        f.insert(n, v);
    }
    f
}

pub fn event(key: u32, t: &str) -> Msg {
    (id::EVENT, Writer::new().fixed32(1, key).string(2, t).finish())
}

impl State {
    fn lamp(&self) -> Msg {
        let mode = if self.rgb == (1.0, 1.0, 1.0) { 11 } else { 35 };
        (
            id::LIGHT_STATE,
            Writer::new()
                .fixed32(1, key::LAMP)
                .bool(2, self.lamp_on)
                .float(3, self.brightness)
                .float(4, self.rgb.0)
                .float(5, self.rgb.1)
                .float(6, self.rgb.2)
                .float(8, self.mireds)
                .string(9, &self.effect)
                .float(10, self.color_brightness)
                .uint(11, mode)
                .finish(),
        )
    }

    fn climate(&self) -> Msg {
        let action = match self.climate_mode {
            3 => 3,
            2 => 2,
            0 => 0,
            _ => 4,
        };
        (
            id::CLIMATE_STATE,
            Writer::new()
                .fixed32(1, key::HEAT_PUMP)
                .uint(2, u64::from(self.climate_mode))
                .float(3, 20.5)
                .float(4, self.target)
                .uint(8, action)
                .uint(9, u64::from(self.fan_mode))
                .string(11, &self.custom_fan_mode)
                .float(14, 40.0)
                .finish(),
        )
    }

    fn lock(&self) -> Msg {
        (
            id::LOCK_STATE,
            Writer::new()
                .fixed32(1, key::LOCK)
                .uint(2, if self.locked { 1 } else { 2 })
                .finish(),
        )
    }

    fn fan(&self) -> Msg {
        (
            id::FAN_STATE,
            Writer::new()
                .fixed32(1, key::FAN)
                .bool(2, self.fan_on)
                .int(6, self.fan_level)
                .string(7, &self.fan_preset)
                .finish(),
        )
    }

    fn siren(&self) -> Msg {
        (
            id::SIREN_STATE,
            Writer::new().fixed32(1, key::SIREN).bool(2, self.siren).finish(),
        )
    }

    fn media(&self) -> Msg {
        (
            id::MEDIA_PLAYER_STATE,
            Writer::new()
                .fixed32(1, key::SPEAKER)
                .uint(2, u64::from(self.media))
                .float(3, self.volume)
                .bool(4, self.muted)
                .finish(),
        )
    }

    /// A Bluetooth proxy that reports its scanner: its state (running) and
    /// mode, sent when a client subscribes and when the mode changes.
    pub fn scanner(&self) -> Option<Msg> {
        use crate::bluetooth::{Mode, feature, scanner_message};
        if self.proxy_features & feature::STATE_AND_MODE == 0 {
            return None;
        }
        let m = |active: bool| if active { Mode::Active } else { Mode::Passive };
        Some((
            id::BLUETOOTH_SCANNER_STATE,
            scanner_message(2, m(self.scan_active), m(self.scan_configured_active)),
        ))
    }

    /// Answers a command for one of the controls as ESPHome does: the
    /// states it sends, in order.
    fn control(&mut self, t: u32, buf: &[u8]) -> Vec<Msg> {
        let f = fields(buf);
        let has = |n: u32| f.get(&n).is_some_and(|v| v.bool());
        let num = |n: u32| f.get(&n).map(|v| v.f32()).unwrap_or(0.0);
        let int = |n: u32| f.get(&n).map(|v| v.u32()).unwrap_or(0);
        let text = |n: u32| {
            f.get(&n)
                .map(|v| String::from_utf8_lossy(v.bytes()).into_owned())
                .unwrap_or_default()
        };
        match t {
            id::COVER_COMMAND => {
                let mut out = Vec::new();
                if has(4) {
                    let to = num(5);
                    let way = if to > self.blind { 1 } else { 2 };
                    out.push(cover_state(self.blind, self.tilt, way));
                    self.blind = to;
                }
                if has(6) {
                    self.tilt = num(7);
                }
                out.push(cover_state(self.blind, self.tilt, 0));
                out
            }
            id::VALVE_COMMAND => {
                let mut out = Vec::new();
                if has(2) {
                    let to = num(3);
                    out.push(valve_state(self.valve, if to > self.valve { 1 } else { 2 }));
                    self.valve = to;
                }
                out.push(valve_state(self.valve, 0));
                out
            }
            id::CLIMATE_COMMAND => {
                if has(2) {
                    self.climate_mode = int(3);
                }
                if has(4) {
                    self.target = num(5).clamp(16.0, 30.0);
                }
                if has(12) {
                    self.fan_mode = int(13);
                    self.custom_fan_mode.clear();
                }
                if has(16) {
                    self.custom_fan_mode = text(17);
                }
                vec![self.climate()]
            }
            id::LOCK_COMMAND => {
                self.locked = int(2) == 1;
                vec![self.lock()]
            }
            id::FAN_COMMAND => {
                if has(2) {
                    self.fan_on = has(3);
                }
                if has(10) {
                    self.fan_level = f.get(&11).map(|v| v.i32()).unwrap_or(0);
                }
                if has(12) {
                    self.fan_preset = text(13);
                }
                vec![self.fan()]
            }
            id::SIREN_COMMAND => {
                if has(2) {
                    self.siren = has(3);
                }
                vec![self.siren()]
            }
            id::ALARM_PANEL_COMMAND => {
                // Disarming wants the code; arming does not.
                match int(2) {
                    0 if text(3) == ALARM_CODE => self.alarm = 0,
                    0 => return Vec::new(),
                    1 => self.alarm = 2,
                    2 => self.alarm = 1,
                    3 => self.alarm = 3,
                    _ => {}
                }
                let mut out = Vec::new();
                if self.alarm != 0 {
                    out.push(alarm_state(7));
                }
                out.push(alarm_state(self.alarm));
                out
            }
            id::MEDIA_PLAYER_COMMAND => {
                if has(2) {
                    match int(3) {
                        0 => self.media = 2,
                        1 => self.media = 3,
                        2 => self.media = 1,
                        3 => self.muted = true,
                        4 => self.muted = false,
                        _ => {}
                    }
                }
                if has(4) {
                    self.volume = num(5);
                }
                vec![self.media()]
            }
            _ => Vec::new(),
        }
    }

    fn all(&self) -> Vec<Msg> {
        vec![
            sensor_state(key::CO2, 612.0),
            sensor_state(key::PM25, 8.0),
            sensor_state(key::TVOC, 120.0),
            sensor_state(key::PRESSURE, 29.92),
            sensor_state(key::AQI, 42.0),
            sensor_state(key::VOC_MASS, 300.0),
            binary_state(key::SMOKE, false),
            binary_state(key::CO, false),
            binary_state(key::GAS, false),
            cover_state(self.blind, self.tilt, 0),
            self.climate(),
            self.lock(),
            self.fan(),
            valve_state(self.valve, 0),
            self.siren(),
            alarm_state(self.alarm),
            self.media(),
            binary_state(key::MOTION, self.motion),
            binary_state(key::DOOR, self.door),
            self.lamp(),
            sensor_state(key::TEMPERATURE, self.temperature_f),
            sensor_state(key::HUMIDITY, self.humidity),
            sensor_state(key::POWER, self.power),
            sensor_state(key::ENERGY, self.energy_kwh),
            sensor_state(key::VOLTAGE, self.voltage),
            sensor_state(key::SIGNAL, self.signal),
            switch_state(key::RELAY, self.relay),
            switch_state(key::STATUS_LED, false),
        ]
    }

    /// Applies a `LightCommandRequest` as ESPHome does.
    fn light_command(&mut self, buf: &[u8]) {
        let mut f = std::collections::HashMap::new();
        let mut r = Reader::new(buf);
        while let Some((n, v)) = r.next_field().unwrap() {
            f.insert(n, v);
        }
        let has = |n: u32| f.get(&n).is_some_and(|v| v.bool());
        let num = |n: u32| f.get(&n).map(|v| v.f32()).unwrap_or(0.0);
        if has(2) {
            self.lamp_on = f.get(&3).is_some_and(|v| v.bool());
        }
        if has(4) {
            let b = num(5);
            if b == 0.0 {
                // Brightness 0 turns a light off in ESPHome.
                self.lamp_on = false;
            } else {
                self.brightness = b;
            }
        }
        if has(6) {
            let (r, g, b) = (num(7), num(8), num(9));
            let max = r.max(g).max(b);
            self.rgb = if max > 0.0 {
                (r / max, g / max, b / max)
            } else {
                (1.0, 1.0, 1.0)
            };
        }
        if has(12) {
            self.mireds = num(13).clamp(153.0, 500.0);
        }
        if has(18) {
            self.effect = f
                .get(&19)
                .map(|v| String::from_utf8_lossy(v.bytes()).into_owned())
                .unwrap_or_default();
        }
        if has(20) {
            self.color_brightness = num(21);
        }
    }
}

#[derive(Clone)]
pub struct Shared {
    pub state: Arc<Mutex<State>>,
    pub received: Arc<Mutex<Vec<Msg>>>,
    pub push: broadcast::Sender<Vec<Msg>>,
    pub stop: broadcast::Sender<()>,
}

pub struct Fake {
    pub port: u16,
    pub setup: Setup,
    pub shared: Shared,
    server: tokio::task::JoinHandle<()>,
}

fn field_u32(buf: &[u8], field: u32) -> u32 {
    let mut r = Reader::new(buf);
    while let Ok(Some((n, v))) = r.next_field() {
        if n == field {
            return v.u32();
        }
    }
    0
}

fn field_bool(buf: &[u8], field: u32) -> bool {
    field_u32(buf, field) != 0
}

fn field_string(buf: &[u8], field: u32) -> String {
    let mut r = Reader::new(buf);
    while let Ok(Some((n, v))) = r.next_field() {
        if n == field {
            return String::from_utf8_lossy(v.bytes()).into_owned();
        }
    }
    String::new()
}

/// The device's side of the encrypted handshake. `None` when the client
/// failed it (the refusal is sent).
async fn handshake(c: &mut Conn, setup: &Setup, psk: &[u8; 32]) -> Option<()> {
    let hello = match c.read_noise_frame().await {
        Ok(h) => h,
        Err(conn::Error::NotEncrypted) => {
            let mut out = Vec::new();
            conn::noise_frame(&mut out, &[&[1], b"Bad indicator byte"]).ok()?;
            let _ = c.write(&out).await;
            return None;
        }
        Err(_) => return None,
    };
    let mut prologue = b"NoiseAPIInit".to_vec();
    prologue.extend_from_slice(&(hello.len() as u16).to_be_bytes());
    prologue.extend_from_slice(&hello);
    let mut out = Vec::new();
    let mut server_hello = vec![1u8];
    server_hello.extend(setup.name.as_bytes());
    server_hello.push(0);
    server_hello.extend(setup.mac.as_bytes());
    server_hello.push(0);
    conn::noise_frame(&mut out, &[&server_hello]).ok()?;
    c.write(&out).await.ok()?;
    let msg = c.read_noise_frame().await.ok()?;
    let mut r = Responder::new(crate::noise::HASH, psk, &prologue, [0x42; 32]);
    let refuse = |why: &str| {
        let mut out = Vec::new();
        let _ = conn::noise_frame(&mut out, &[&[1], why.as_bytes()]);
        out
    };
    if msg.first() != Some(&0) {
        let _ = c.write(&refuse("Bad handshake error byte")).await;
        return None;
    }
    if r.read_message(&msg[1..]).is_err() {
        let _ = c.write(&refuse("Handshake MAC failure")).await;
        return None;
    }
    let (m2, t) = r.write_message(&[]).ok()?;
    let mut out = Vec::new();
    conn::noise_frame(&mut out, &[&[0], &m2]).ok()?;
    c.write(&out).await.ok()?;
    c.set_transport(t);
    Some(())
}

async fn send(c: &mut Conn, msgs: &[Msg]) -> bool {
    let refs: Vec<(u32, &[u8])> = msgs.iter().map(|(t, d)| (*t, d.as_slice())).collect();
    c.send(&refs).await.is_ok()
}

async fn serve(stream: TcpStream, setup: Setup, shared: Shared) {
    let mut push = shared.push.subscribe();
    let mut stop = shared.stop.subscribe();
    let mut c = Conn::accepted(stream);
    if let Some(psk) = setup.key
        && handshake(&mut c, &setup, &psk).await.is_none()
    {
        return;
    }
    let mut authed = !setup.legacy;
    loop {
        tokio::select! {
            m = c.read() => {
                let (t, data) = match m {
                    Ok(m) => m,
                    Err(conn::Error::NeedsKey) => {
                        let _ = c.write(b"\x00Bad indicator byte").await;
                        return;
                    }
                    Err(_) => return,
                };
                shared.received.lock().unwrap().push((t, data.clone()));
                let answer: Vec<Msg> = match t {
                    id::HELLO_REQUEST => vec![(
                        id::HELLO_RESPONSE,
                        Writer::new()
                            .uint(1, 1)
                            .uint(2, 10)
                            .string(3, &format!("{} (esphome v2025.10.3)", setup.name))
                            .string(4, &setup.name)
                            .finish(),
                    )],
                    id::CONNECT_REQUEST if !setup.legacy => Vec::new(),
                    id::CONNECT_REQUEST => {
                        let invalid = setup
                            .password
                            .as_ref()
                            .is_some_and(|p| *p != field_string(&data, 1));
                        authed = !invalid;
                        vec![(id::CONNECT_RESPONSE, Writer::new().bool(1, invalid).finish())]
                    }
                    id::DEVICE_INFO_REQUEST => vec![(
                        id::DEVICE_INFO_RESPONSE,
                        Writer::new()
                            .bool(1, setup.password.is_some())
                            .string(2, &setup.name)
                            .string(3, &setup.mac)
                            .string(4, "2025.10.3")
                            .string(6, "esp32dev")
                            .string(12, "Espressif")
                            .string(13, &setup.friendly)
                            .uint(15, u64::from(shared.state.lock().unwrap().proxy_features))
                            .string(16, "Kitchen")
                            .finish(),
                    )],
                    id::LIST_ENTITIES_REQUEST => {
                        if !authed {
                            return;
                        }
                        let mut v = setup.entities.clone();
                        v.push((id::LIST_DONE, Vec::new()));
                        v
                    }
                    id::SUBSCRIBE_STATES_REQUEST => shared.state.lock().unwrap().all(),
                    id::SWITCH_COMMAND => {
                        let key = field_u32(&data, 1);
                        let on = field_bool(&data, 2);
                        let mut s = shared.state.lock().unwrap();
                        if key == key::RELAY && s.relay != on {
                            s.relay = on;
                            vec![switch_state(key, on)]
                        } else {
                            Vec::new()
                        }
                    }
                    id::COVER_COMMAND
                    | id::VALVE_COMMAND
                    | id::CLIMATE_COMMAND
                    | id::LOCK_COMMAND
                    | id::FAN_COMMAND
                    | id::SIREN_COMMAND
                    | id::ALARM_PANEL_COMMAND
                    | id::MEDIA_PLAYER_COMMAND => shared.state.lock().unwrap().control(t, &data),
                    id::LIGHT_COMMAND => {
                        let mut s = shared.state.lock().unwrap();
                        s.light_command(&data);
                        vec![s.lamp()]
                    }
                    id::SUBSCRIBE_BLUETOOTH_ADVERTISEMENTS | id::UNSUBSCRIBE_BLUETOOTH_ADVERTISEMENTS => {
                        shared.state.lock().unwrap().scanner().into_iter().collect()
                    }
                    id::BLUETOOTH_SCANNER_SET_MODE => {
                        let mut s = shared.state.lock().unwrap();
                        s.scan_active = field_u32(&data, 1) == 1;
                        s.scanner().into_iter().collect()
                    }
                    id::PING_REQUEST => vec![(id::PING_RESPONSE, Vec::new())],
                    id::DISCONNECT_REQUEST => {
                        let _ = send(&mut c, &[(id::DISCONNECT_RESPONSE, Vec::new())]).await;
                        return;
                    }
                    _ => Vec::new(),
                };
                if !answer.is_empty() && !send(&mut c, &answer).await {
                    return;
                }
            }
            p = push.recv() => {
                if let Ok(msgs) = p
                    && !send(&mut c, &msgs).await
                {
                    return;
                }
            }
            _ = stop.recv() => return,
        }
    }
}

impl Fake {
    pub async fn start(setup: Setup) -> Fake {
        Fake::start_on(setup, 0, None).await
    }

    /// Starts on `port` (0 for any), with the state of an earlier run.
    pub async fn start_on(setup: Setup, port: u16, shared: Option<Shared>) -> Fake {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = shared.unwrap_or_else(|| Shared {
            state: Arc::new(Mutex::new(State::default())),
            received: Arc::new(Mutex::new(Vec::new())),
            push: broadcast::channel(16).0,
            stop: broadcast::channel(4).0,
        });
        let (s, st) = (shared.clone(), setup.clone());
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(serve(stream, st.clone(), s.clone()));
            }
        });
        Fake {
            port,
            setup,
            shared,
            server,
        }
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn received(&self) -> Vec<Msg> {
        self.shared.received.lock().unwrap().clone()
    }

    /// The last message of a type the fake received.
    pub fn last(&self, msg_type: u32) -> Option<Vec<u8>> {
        self.received()
            .into_iter()
            .rev()
            .find(|(t, _)| *t == msg_type)
            .map(|(_, d)| d)
    }

    pub fn state(&self) -> State {
        self.shared.state.lock().unwrap().clone()
    }

    /// Something changes on the device: its state, then the messages that
    /// report it.
    pub fn change(&self, f: impl FnOnce(&mut State) -> Vec<Msg>) {
        let msgs = f(&mut self.shared.state.lock().unwrap());
        let _ = self.shared.push.send(msgs);
    }

    /// The device loses power: it stops listening and every connection
    /// ends.
    pub fn stop(self) -> (Setup, u16, Shared) {
        self.server.abort();
        let _ = self.shared.stop.send(());
        (self.setup, self.port, self.shared)
    }
}
