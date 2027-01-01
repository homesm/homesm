//! The protobuf wire format, written by hand, for the messages of ESPHome's
//! native API that this module uses (`docs/modules/esphome.md`): varints,
//! length-delimited fields and 32-bit floats. Message and field numbers
//! follow ESPHome's `api.proto`. Fields this module does not know are
//! skipped, as protobuf requires.

use serde::{Deserialize, Serialize};

/// Message type numbers.
pub mod id {
    pub const HELLO_REQUEST: u32 = 1;
    pub const HELLO_RESPONSE: u32 = 2;
    pub const CONNECT_REQUEST: u32 = 3;
    pub const CONNECT_RESPONSE: u32 = 4;
    pub const DISCONNECT_REQUEST: u32 = 5;
    pub const DISCONNECT_RESPONSE: u32 = 6;
    pub const PING_REQUEST: u32 = 7;
    pub const PING_RESPONSE: u32 = 8;
    pub const DEVICE_INFO_REQUEST: u32 = 9;
    pub const DEVICE_INFO_RESPONSE: u32 = 10;
    pub const LIST_ENTITIES_REQUEST: u32 = 11;
    pub const LIST_BINARY_SENSOR: u32 = 12;
    pub const LIST_COVER: u32 = 13;
    pub const LIST_FAN: u32 = 14;
    pub const LIST_LIGHT: u32 = 15;
    pub const LIST_SENSOR: u32 = 16;
    pub const LIST_SWITCH: u32 = 17;
    pub const LIST_DONE: u32 = 19;
    pub const SUBSCRIBE_STATES_REQUEST: u32 = 20;
    pub const BINARY_SENSOR_STATE: u32 = 21;
    pub const COVER_STATE: u32 = 22;
    pub const FAN_STATE: u32 = 23;
    pub const LIGHT_STATE: u32 = 24;
    pub const SENSOR_STATE: u32 = 25;
    pub const SWITCH_STATE: u32 = 26;
    pub const COVER_COMMAND: u32 = 30;
    pub const FAN_COMMAND: u32 = 31;
    pub const LIGHT_COMMAND: u32 = 32;
    pub const SWITCH_COMMAND: u32 = 33;
    pub const GET_TIME_REQUEST: u32 = 36;
    pub const GET_TIME_RESPONSE: u32 = 37;
    /// A user-defined action (`api: actions:`), and running one.
    pub const LIST_SERVICE: u32 = 41;
    pub const EXECUTE_SERVICE: u32 = 42;
    pub const LIST_CLIMATE: u32 = 46;
    pub const CLIMATE_STATE: u32 = 47;
    pub const CLIMATE_COMMAND: u32 = 48;
    pub const LIST_SIREN: u32 = 55;
    pub const SIREN_STATE: u32 = 56;
    pub const SIREN_COMMAND: u32 = 57;
    pub const LIST_LOCK: u32 = 58;
    pub const LOCK_STATE: u32 = 59;
    pub const LOCK_COMMAND: u32 = 60;
    pub const LIST_BUTTON: u32 = 61;
    pub const BUTTON_COMMAND: u32 = 62;
    pub const LIST_MEDIA_PLAYER: u32 = 63;
    pub const MEDIA_PLAYER_STATE: u32 = 64;
    pub const MEDIA_PLAYER_COMMAND: u32 = 65;
    /// The Bluetooth proxy (`bluetooth.rs`): advertisements, raw or taken
    /// apart, and the scanner's state and mode.
    pub const SUBSCRIBE_BLUETOOTH_ADVERTISEMENTS: u32 = 66;
    pub const BLUETOOTH_ADVERTISEMENT: u32 = 67;
    pub const UNSUBSCRIBE_BLUETOOTH_ADVERTISEMENTS: u32 = 87;
    pub const BLUETOOTH_RAW_ADVERTISEMENTS: u32 = 93;
    pub const LIST_ALARM_PANEL: u32 = 94;
    pub const ALARM_PANEL_STATE: u32 = 95;
    pub const ALARM_PANEL_COMMAND: u32 = 96;
    pub const LIST_EVENT: u32 = 107;
    pub const EVENT: u32 = 108;
    pub const LIST_VALVE: u32 = 109;
    pub const VALVE_STATE: u32 = 110;
    pub const VALVE_COMMAND: u32 = 111;
    pub const BLUETOOTH_SCANNER_STATE: u32 = 126;
    pub const BLUETOOTH_SCANNER_SET_MODE: u32 = 127;
}

/// The API version this module speaks in its `HelloRequest`.
pub const API_MAJOR: u32 = 1;
pub const API_MINOR: u32 = 10;

/// Effects kept per light, event types per event entity, and the length of
/// a kept name, at most.
pub const MAX_EFFECTS: usize = 200;
pub const MAX_EVENT_TYPES: usize = 16;
pub const MAX_NAME: usize = 120;
/// Actions kept per device, and arguments per action, at most.
pub const MAX_SERVICES: usize = 32;
pub const MAX_SERVICE_ARGS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    Overlong,
    WireType(u8),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Truncated => write!(f, "a message ends early"),
            DecodeError::Overlong => write!(f, "a number is longer than ten bytes"),
            DecodeError::WireType(t) => write!(f, "unknown wire type {t}"),
        }
    }
}

// ---------------------------------------------------------------- the wire

/// Reads a varint at `*pos`.
pub fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, DecodeError> {
    let mut v: u64 = 0;
    for i in 0..10 {
        let b = *buf.get(*pos).ok_or(DecodeError::Truncated)?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(DecodeError::Overlong)
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// One field's value as it is on the wire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wire<'a> {
    Varint(u64),
    I64(u64),
    Len(&'a [u8]),
    I32(u32),
}

impl<'a> Wire<'a> {
    pub fn u64(self) -> u64 {
        match self {
            Wire::Varint(v) | Wire::I64(v) => v,
            Wire::I32(v) => u64::from(v),
            Wire::Len(_) => 0,
        }
    }
    pub fn u32(self) -> u32 {
        self.u64() as u32
    }
    /// An `int32`: negative numbers are sign-extended to ten bytes.
    pub fn i32(self) -> i32 {
        self.u64() as i64 as i32
    }
    pub fn bool(self) -> bool {
        self.u64() != 0
    }
    pub fn f32(self) -> f32 {
        match self {
            Wire::I32(bits) => f32::from_bits(bits),
            _ => 0.0,
        }
    }
    pub fn bytes(self) -> &'a [u8] {
        match self {
            Wire::Len(b) => b,
            _ => &[],
        }
    }
    pub fn string(self) -> String {
        let s = String::from_utf8_lossy(self.bytes());
        truncate(&s, MAX_NAME)
    }
    /// The values of a repeated number field: one per field, or packed.
    pub fn each_u32(self, out: &mut Vec<u32>, max: usize) -> Result<(), DecodeError> {
        match self {
            Wire::Len(b) => {
                let mut pos = 0;
                while pos < b.len() {
                    let v = read_varint(b, &mut pos)?;
                    if out.len() < max {
                        out.push(v as u32);
                    }
                }
            }
            other => {
                if out.len() < max {
                    out.push(other.u32());
                }
            }
        }
        Ok(())
    }
}

/// At most `max` bytes of `s`, cut at a character boundary.
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Walks the fields of a message.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// The next field number and value, or `None` at the end.
    pub fn next_field(&mut self) -> Result<Option<(u32, Wire<'a>)>, DecodeError> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let tag = read_varint(self.buf, &mut self.pos)?;
        let field = (tag >> 3) as u32;
        let wire = match (tag & 7) as u8 {
            0 => Wire::Varint(read_varint(self.buf, &mut self.pos)?),
            1 => {
                let b = self
                    .buf
                    .get(self.pos..self.pos + 8)
                    .ok_or(DecodeError::Truncated)?;
                self.pos += 8;
                let mut a = [0u8; 8];
                a.copy_from_slice(b);
                Wire::I64(u64::from_le_bytes(a))
            }
            2 => {
                let len = read_varint(self.buf, &mut self.pos)? as usize;
                let end = self.pos.checked_add(len).ok_or(DecodeError::Truncated)?;
                let b = self.buf.get(self.pos..end).ok_or(DecodeError::Truncated)?;
                self.pos = end;
                Wire::Len(b)
            }
            5 => {
                let b = self
                    .buf
                    .get(self.pos..self.pos + 4)
                    .ok_or(DecodeError::Truncated)?;
                self.pos += 4;
                Wire::I32(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }
            other => return Err(DecodeError::WireType(other)),
        };
        Ok(Some((field, wire)))
    }
}

/// Builds a message field by field. Values equal to protobuf's defaults are
/// left out, as proto3 encoders do.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Writer::default()
    }
    fn tag(&mut self, field: u32, wire: u8) {
        put_varint(&mut self.buf, (u64::from(field) << 3) | u64::from(wire));
    }
    pub fn uint(mut self, field: u32, v: u64) -> Self {
        if v != 0 {
            self.tag(field, 0);
            put_varint(&mut self.buf, v);
        }
        self
    }
    #[cfg(any(test, feature = "fake"))]
    pub fn int(self, field: u32, v: i32) -> Self {
        self.uint(field, v as i64 as u64)
    }
    pub fn bool(self, field: u32, v: bool) -> Self {
        self.uint(field, u64::from(v))
    }
    pub fn fixed32(mut self, field: u32, v: u32) -> Self {
        if v != 0 {
            self.tag(field, 5);
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
        self
    }
    pub fn float(mut self, field: u32, v: f32) -> Self {
        if v != 0.0 {
            self.tag(field, 5);
            self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        self
    }
    pub fn bytes(mut self, field: u32, v: &[u8]) -> Self {
        if !v.is_empty() {
            self.tag(field, 2);
            put_varint(&mut self.buf, v.len() as u64);
            self.buf.extend_from_slice(v);
        }
        self
    }
    /// A repeated number, one field per element, zeros included: as
    /// ESPHome writes repeated enums.
    #[cfg(any(test, feature = "fake"))]
    pub fn repeated(mut self, field: u32, values: &[u64]) -> Self {
        for v in values {
            self.tag(field, 0);
            put_varint(&mut self.buf, *v);
        }
        self
    }
    pub fn string(self, field: u32, v: &str) -> Self {
        self.bytes(field, v.as_bytes())
    }
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

// ---------------------------------------------------------------- what the module sends

pub fn hello_request(client_info: &str) -> Vec<u8> {
    Writer::new()
        .string(1, client_info)
        .uint(2, u64::from(API_MAJOR))
        .uint(3, u64::from(API_MINOR))
        .finish()
}

pub fn connect_request(password: &str) -> Vec<u8> {
    Writer::new().string(1, password).finish()
}

pub fn switch_command(key: u32, device_id: u32, on: bool) -> Vec<u8> {
    Writer::new()
        .fixed32(1, key)
        .bool(2, on)
        .uint(3, u64::from(device_id))
        .finish()
}

pub fn button_command(key: u32, device_id: u32) -> Vec<u8> {
    Writer::new()
        .fixed32(1, key)
        .uint(2, u64::from(device_id))
        .finish()
}

pub fn get_time_response(epoch_seconds: u32) -> Vec<u8> {
    Writer::new().fixed32(1, epoch_seconds).finish()
}

/// A `LightCommandRequest`: each field that is set goes out with its
/// `has_` flag.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightCommand {
    pub key: u32,
    pub device_id: u32,
    pub state: Option<bool>,
    /// 0 to 1.
    pub brightness: Option<f32>,
    pub color_brightness: Option<f32>,
    /// 0 to 1 each.
    pub rgb: Option<(f32, f32, f32)>,
    /// Mireds.
    pub color_temperature: Option<f32>,
    pub transition_ms: Option<u32>,
    pub effect: Option<String>,
}

impl LightCommand {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new().fixed32(1, self.key);
        if let Some(s) = self.state {
            w = w.bool(2, true).bool(3, s);
        }
        if let Some(b) = self.brightness {
            w = w.bool(4, true).float(5, b);
        }
        if let Some((r, g, b)) = self.rgb {
            w = w.bool(6, true).float(7, r).float(8, g).float(9, b);
        }
        if let Some(ct) = self.color_temperature {
            w = w.bool(12, true).float(13, ct);
        }
        if let Some(t) = self.transition_ms {
            w = w.bool(14, true).uint(15, u64::from(t));
        }
        if let Some(e) = &self.effect {
            w = w.bool(18, true).string(19, e);
        }
        if let Some(cb) = self.color_brightness {
            w = w.bool(20, true).float(21, cb);
        }
        w.uint(28, u64::from(self.device_id)).finish()
    }
}

/// An `ExecuteServiceRequest` that runs an action with text arguments, one
/// `ExecuteServiceArgument` (its `string_`, field 4) per argument in the
/// order the action lists them.
pub fn execute_service(key: u32, texts: &[&str]) -> Vec<u8> {
    let mut w = Writer::new().fixed32(1, key);
    for t in texts {
        // An empty text is still an argument: its message is empty.
        let arg = Writer::new().string(4, t).finish();
        w.tag(2, 2);
        put_varint(&mut w.buf, arg.len() as u64);
        w.buf.extend_from_slice(&arg);
    }
    w.finish()
}

// ---------------------------------------------------------------- what the device sends

/// ESPHome's `ServiceArgType` for a text.
pub const SERVICE_ARG_STRING: u32 = 3;

/// A user-defined action as `ListEntitiesServicesResponse` describes it:
/// its name, key and arguments (name and `ServiceArgType`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub key: u32,
    pub args: Vec<(String, u32)>,
}

impl Service {
    pub fn decode(buf: &[u8]) -> Result<Self, DecodeError> {
        let mut s = Service::default();
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => s.name = v.string(),
                2 => s.key = v.u32(),
                3 if s.args.len() < MAX_SERVICE_ARGS => {
                    let (mut name, mut kind) = (String::new(), 0);
                    let mut a = Reader::new(v.bytes());
                    while let Some((f, v)) = a.next_field()? {
                        match f {
                            1 => name = v.string(),
                            2 => kind = v.u32(),
                            _ => {}
                        }
                    }
                    s.args.push((name, kind));
                }
                _ => {}
            }
        }
        Ok(s)
    }

    /// Whether it takes exactly these text arguments, by name.
    pub fn takes_texts(&self, names: &[&str]) -> bool {
        self.args.len() == names.len()
            && self
                .args
                .iter()
                .zip(names)
                .all(|((n, k), want)| n == want && *k == SERVICE_ARG_STRING)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HelloResponse {
    pub major: u32,
    pub minor: u32,
    pub server_info: String,
    pub name: String,
}

impl HelloResponse {
    pub fn decode(buf: &[u8]) -> Result<Self, DecodeError> {
        let mut m = HelloResponse::default();
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => m.major = v.u32(),
                2 => m.minor = v.u32(),
                3 => m.server_info = v.string(),
                4 => m.name = v.string(),
                _ => {}
            }
        }
        Ok(m)
    }
}

/// `ConnectResponse`: whether the API password was refused.
pub fn connect_response_invalid(buf: &[u8]) -> Result<bool, DecodeError> {
    let mut r = Reader::new(buf);
    let mut invalid = false;
    while let Some((f, v)) = r.next_field()? {
        if f == 1 {
            invalid = v.bool();
        }
    }
    Ok(invalid)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceInfo {
    pub uses_password: bool,
    pub name: String,
    pub mac_address: String,
    pub esphome_version: String,
    pub model: String,
    pub project_name: String,
    pub project_version: String,
    pub manufacturer: String,
    pub friendly_name: String,
    pub suggested_area: String,
    /// What its Bluetooth proxy can (`bluetooth::feature`); 0 without one.
    pub bluetooth_proxy_features: u32,
    /// The version an older Bluetooth proxy gave instead.
    pub legacy_bluetooth_proxy_version: u32,
}

impl DeviceInfo {
    pub fn decode(buf: &[u8]) -> Result<Self, DecodeError> {
        let mut m = DeviceInfo::default();
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            match f {
                1 => m.uses_password = v.bool(),
                2 => m.name = v.string(),
                3 => m.mac_address = v.string(),
                4 => m.esphome_version = v.string(),
                6 => m.model = v.string(),
                8 => m.project_name = v.string(),
                9 => m.project_version = v.string(),
                11 => m.legacy_bluetooth_proxy_version = v.u32(),
                12 => m.manufacturer = v.string(),
                13 => m.friendly_name = v.string(),
                15 => m.bluetooth_proxy_features = v.u32(),
                16 => m.suggested_area = v.string(),
                _ => {}
            }
        }
        Ok(m)
    }

    /// Whether it is a Bluetooth proxy that passes advertisements on.
    pub fn bluetooth_proxy(&self) -> bool {
        self.bluetooth_proxy_features & crate::bluetooth::feature::PASSIVE_SCAN != 0
            || self.legacy_bluetooth_proxy_version > 0
    }
}

/// The kinds of entity this module reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    BinarySensor,
    Light,
    Sensor,
    Switch,
    Button,
    Event,
    Cover,
    Fan,
    Climate,
    Lock,
    Valve,
    Siren,
    AlarmPanel,
    MediaPlayer,
}

/// ESPHome's entity categories.
pub const CATEGORY_NONE: u32 = 0;
#[cfg(test)]
pub const CATEGORY_CONFIG: u32 = 1;
#[cfg(test)]
pub const CATEGORY_DIAGNOSTIC: u32 = 2;

/// What an entity says it supports, by the names the module's file keeps.
pub mod supports {
    pub const POSITION: &str = "position";
    pub const TILT: &str = "tilt";
    pub const STOP: &str = "stop";
    pub const SPEED: &str = "speed";
    pub const PAUSE: &str = "pause";
    /// A lock or an alarm panel that wants a code (to disarm).
    pub const CODE: &str = "code";
    pub const CODE_TO_ARM: &str = "code_to_arm";
    pub const DURATION: &str = "duration";
    pub const CURRENT_TEMPERATURE: &str = "current_temperature";
    pub const CURRENT_HUMIDITY: &str = "current_humidity";
    pub const TWO_POINT: &str = "two_point";
    pub const ACTION: &str = "action";
}

/// The numbers of ESPHome's climate enums.
pub mod climate {
    pub const OFF: u32 = 0;
    pub const HEAT_COOL: u32 = 1;
    pub const COOL: u32 = 2;
    pub const HEAT: u32 = 3;
    pub const FAN_ONLY: u32 = 4;
    pub const DRY: u32 = 5;
    pub const AUTO: u32 = 6;
    /// `ClimateFanMode`, by number: the names the module reports.
    pub const FAN_MODES: [&str; 10] = [
        "on", "off", "auto", "low", "medium", "high", "middle", "focus", "diffuse", "quiet",
    ];
    pub const FAN_OFF: u32 = 1;
    pub const FAN_LOW: u32 = 3;
    pub const FAN_MEDIUM: u32 = 4;
    pub const FAN_HIGH: u32 = 5;
    pub const FAN_MIDDLE: u32 = 6;
    /// `ClimateAction`.
    pub const ACTION_OFF: u32 = 0;
    pub const ACTION_COOLING: u32 = 2;
    pub const ACTION_HEATING: u32 = 3;
    pub const ACTION_IDLE: u32 = 4;
    pub const ACTION_DRYING: u32 = 5;
    pub const ACTION_FAN: u32 = 6;
    pub const ACTION_DEFROSTING: u32 = 7;
}

/// `LockState` and `LockCommand`.
pub mod lock {
    pub const LOCKED: u32 = 1;
    pub const UNLOCKED: u32 = 2;
    pub const JAMMED: u32 = 3;
    /// Opened (the latch drawn back): unlocked.
    pub const OPEN: u32 = 7;
    pub const UNLOCK: u32 = 0;
    pub const LOCK: u32 = 1;
}

/// `AlarmControlPanelState`, `AlarmControlPanelStateCommand`, and the
/// supported-feature bits.
pub mod alarm {
    pub const DISARMED: u32 = 0;
    pub const ARMED_HOME: u32 = 1;
    pub const ARMED_AWAY: u32 = 2;
    pub const ARMED_NIGHT: u32 = 3;
    pub const ARMED_VACATION: u32 = 4;
    pub const ARMED_CUSTOM_BYPASS: u32 = 5;
    pub const PENDING: u32 = 6;
    pub const ARMING: u32 = 7;
    pub const TRIGGERED: u32 = 9;
    pub const DISARM: u32 = 0;
    pub const ARM_AWAY: u32 = 1;
    pub const ARM_HOME: u32 = 2;
    pub const ARM_NIGHT: u32 = 3;
    pub const FEATURE_HOME: u32 = 1;
    pub const FEATURE_AWAY: u32 = 2;
    pub const FEATURE_NIGHT: u32 = 4;
}

/// `MediaPlayerState` and `MediaPlayerCommand`.
pub mod media {
    pub const IDLE: u32 = 1;
    pub const PLAYING: u32 = 2;
    pub const PAUSED: u32 = 3;
    pub const ANNOUNCING: u32 = 4;
    pub const OFF: u32 = 5;
    pub const ON: u32 = 6;
    pub const PLAY: u32 = 0;
    pub const PAUSE: u32 = 1;
    pub const STOP: u32 = 2;
    pub const MUTE: u32 = 3;
    pub const UNMUTE: u32 = 4;
}

/// An entity as a `ListEntities…Response` describes it, kept in the
/// module's file so that a device is described the same while it cannot
/// be reached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub kind: EntityKind,
    pub key: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub device_id: u32,
    pub object_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_class: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// A sensor's icon (`mdi:alpha-x-box-outline`): it tells an LD2450's
    /// targets apart, whose names are the person's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub category: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    /// A light's supported colour modes (ESPHome's `ColorMode` numbers).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color_modes: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub min_mireds: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub max_mireds: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_types: Vec<String>,
    /// What the entity supports, by name ([`supports`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<String>,
    /// A climate's modes and fan modes (ESPHome's numbers).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fan_modes: Vec<u32>,
    /// A fan's preset modes, a climate's own fan modes, a siren's tones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// A climate's target temperatures as it shows them (°C), and their step.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub min: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub max: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub step: f32,
    /// A fan's number of speeds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub speed_count: u32,
    /// An alarm panel's supported features (ESPHome's bits).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub features: u32,
    /// A sensor's state class ([`state_class`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub state_class: u32,
    /// A sensor's last reset type from before ESPHome 2021.9
    /// ([`state_class::LAST_RESET_AUTO`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_reset: u32,
}

/// ESPHome's `SensorStateClass` and `SensorLastResetType`.
pub mod state_class {
    pub const MEASUREMENT: u32 = 1;
    pub const TOTAL_INCREASING: u32 = 2;
    /// A total that may also go down.
    pub const TOTAL: u32 = 3;
    /// A total that starts again (a day's count).
    pub const LAST_RESET_AUTO: u32 = 2;
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

/// Where a field of a list response goes.
#[derive(Debug, Clone, Copy)]
enum Slot {
    Object,
    Key,
    Name,
    DeviceClass,
    Unit,
    Icon,
    Disabled,
    Category,
    DeviceId,
    Supports(&'static str),
    Effects,
    ColorModes,
    MinMireds,
    MaxMireds,
    LegacyBrightness,
    LegacyRgb,
    LegacyCt,
    EventTypes,
    Modes,
    FanModes,
    Options,
    Min,
    Max,
    Step,
    SpeedCount,
    Features,
    StateClass,
    LastReset,
}

/// The field numbers of each `ListEntities…Response`.
fn slot(kind: EntityKind, field: u32) -> Option<Slot> {
    use EntityKind as K;
    use Slot as S;
    use supports as can;
    Some(match (kind, field) {
        (_, 1) => S::Object,
        (_, 2) => S::Key,
        (_, 3) => S::Name,
        (K::BinarySensor, 5) => S::DeviceClass,
        (K::BinarySensor, 7) => S::Disabled,
        (K::BinarySensor, 9) => S::Category,
        (K::BinarySensor, 10) => S::DeviceId,
        (K::Light, 5) => S::LegacyBrightness,
        (K::Light, 6) => S::LegacyRgb,
        (K::Light, 8) => S::LegacyCt,
        (K::Light, 9) => S::MinMireds,
        (K::Light, 10) => S::MaxMireds,
        (K::Light, 11) => S::Effects,
        (K::Light, 12) => S::ColorModes,
        (K::Light, 13) => S::Disabled,
        (K::Light, 15) => S::Category,
        (K::Light, 16) => S::DeviceId,
        (K::Sensor, 5) => S::Icon,
        (K::Sensor, 6) => S::Unit,
        (K::Sensor, 9) => S::DeviceClass,
        (K::Sensor, 10) => S::StateClass,
        (K::Sensor, 11) => S::LastReset,
        (K::Sensor, 12) => S::Disabled,
        (K::Sensor, 13) => S::Category,
        (K::Sensor, 14) => S::DeviceId,
        (K::Switch, 7) => S::Disabled,
        (K::Switch, 8) => S::Category,
        (K::Switch, 9) => S::DeviceClass,
        (K::Switch, 10) => S::DeviceId,
        (K::Button, 6) => S::Disabled,
        (K::Button, 7) => S::Category,
        (K::Button, 8) => S::DeviceClass,
        (K::Button, 9) => S::DeviceId,
        (K::Event, 6) => S::Disabled,
        (K::Event, 7) => S::Category,
        (K::Event, 8) => S::DeviceClass,
        (K::Event, 9) => S::EventTypes,
        (K::Event, 10) => S::DeviceId,
        (K::Cover, 6) => S::Supports(can::POSITION),
        (K::Cover, 7) => S::Supports(can::TILT),
        (K::Cover, 8) => S::DeviceClass,
        (K::Cover, 9) => S::Disabled,
        (K::Cover, 11) => S::Category,
        (K::Cover, 12) => S::Supports(can::STOP),
        (K::Cover, 13) => S::DeviceId,
        (K::Fan, 6) => S::Supports(can::SPEED),
        (K::Fan, 8) => S::SpeedCount,
        (K::Fan, 9) => S::Disabled,
        (K::Fan, 11) => S::Category,
        (K::Fan, 12) => S::Options,
        (K::Fan, 13) => S::DeviceId,
        (K::Climate, 5) => S::Supports(can::CURRENT_TEMPERATURE),
        (K::Climate, 6) => S::Supports(can::TWO_POINT),
        (K::Climate, 7) => S::Modes,
        (K::Climate, 8) => S::Min,
        (K::Climate, 9) => S::Max,
        (K::Climate, 10) => S::Step,
        (K::Climate, 12) => S::Supports(can::ACTION),
        (K::Climate, 13) => S::FanModes,
        (K::Climate, 15) => S::Options,
        (K::Climate, 18) => S::Disabled,
        (K::Climate, 20) => S::Category,
        (K::Climate, 22) => S::Supports(can::CURRENT_HUMIDITY),
        (K::Climate, 26) => S::DeviceId,
        (K::Lock, 6) => S::Disabled,
        (K::Lock, 7) => S::Category,
        (K::Lock, 10) => S::Supports(can::CODE),
        (K::Lock, 12) => S::DeviceId,
        (K::Valve, 6) => S::Disabled,
        (K::Valve, 7) => S::Category,
        (K::Valve, 8) => S::DeviceClass,
        (K::Valve, 10) => S::Supports(can::POSITION),
        (K::Valve, 11) => S::Supports(can::STOP),
        (K::Valve, 12) => S::DeviceId,
        (K::Siren, 6) => S::Disabled,
        (K::Siren, 7) => S::Options,
        (K::Siren, 8) => S::Supports(can::DURATION),
        (K::Siren, 10) => S::Category,
        (K::Siren, 11) => S::DeviceId,
        (K::AlarmPanel, 6) => S::Disabled,
        (K::AlarmPanel, 7) => S::Category,
        (K::AlarmPanel, 8) => S::Features,
        (K::AlarmPanel, 9) => S::Supports(can::CODE),
        (K::AlarmPanel, 10) => S::Supports(can::CODE_TO_ARM),
        (K::AlarmPanel, 11) => S::DeviceId,
        (K::MediaPlayer, 6) => S::Disabled,
        (K::MediaPlayer, 7) => S::Category,
        (K::MediaPlayer, 8) => S::Supports(can::PAUSE),
        (K::MediaPlayer, 10) => S::DeviceId,
        _ => return None,
    })
}

/// Modes, fan modes and options kept per entity, at most.
const MAX_MODES: usize = 16;
const MAX_OPTIONS: usize = 32;

impl Entity {
    pub fn empty(kind: EntityKind) -> Entity {
        Entity {
            kind,
            key: 0,
            device_id: 0,
            object_id: String::new(),
            name: String::new(),
            device_class: String::new(),
            unit: String::new(),
            icon: String::new(),
            category: 0,
            disabled: false,
            color_modes: Vec::new(),
            min_mireds: 0.0,
            max_mireds: 0.0,
            effects: Vec::new(),
            event_types: Vec::new(),
            supports: Vec::new(),
            modes: Vec::new(),
            fan_modes: Vec::new(),
            options: Vec::new(),
            min: 0.0,
            max: 0.0,
            step: 0.0,
            speed_count: 0,
            features: 0,
            state_class: 0,
            last_reset: 0,
        }
    }

    pub fn supports(&self, what: &str) -> bool {
        self.supports.iter().any(|s| s == what)
    }

    /// Reads a `ListEntities…Response` of a kind this module knows; `None`
    /// for other kinds.
    pub fn decode(msg_type: u32, buf: &[u8]) -> Result<Option<Entity>, DecodeError> {
        let kind = match msg_type {
            id::LIST_BINARY_SENSOR => EntityKind::BinarySensor,
            id::LIST_LIGHT => EntityKind::Light,
            id::LIST_SENSOR => EntityKind::Sensor,
            id::LIST_SWITCH => EntityKind::Switch,
            id::LIST_BUTTON => EntityKind::Button,
            id::LIST_EVENT => EntityKind::Event,
            id::LIST_COVER => EntityKind::Cover,
            id::LIST_FAN => EntityKind::Fan,
            id::LIST_CLIMATE => EntityKind::Climate,
            id::LIST_LOCK => EntityKind::Lock,
            id::LIST_VALVE => EntityKind::Valve,
            id::LIST_SIREN => EntityKind::Siren,
            id::LIST_ALARM_PANEL => EntityKind::AlarmPanel,
            id::LIST_MEDIA_PLAYER => EntityKind::MediaPlayer,
            _ => return Ok(None),
        };
        let mut e = Entity::empty(kind);
        // Lights from before colour modes say what they can do in flags.
        let (mut legacy_brightness, mut legacy_rgb, mut legacy_ct) = (false, false, false);
        let mut r = Reader::new(buf);
        while let Some((f, v)) = r.next_field()? {
            let Some(s) = slot(kind, f) else {
                continue;
            };
            match s {
                Slot::Object => e.object_id = v.string(),
                Slot::Key => e.key = v.u32(),
                Slot::Name => e.name = v.string(),
                Slot::DeviceClass => e.device_class = v.string(),
                Slot::Unit => e.unit = v.string(),
                Slot::Icon => e.icon = truncate(&v.string(), 64),
                Slot::Disabled => e.disabled = v.bool(),
                Slot::Category => e.category = v.u32(),
                Slot::DeviceId => e.device_id = v.u32(),
                Slot::Supports(what) => {
                    if v.bool() && !e.supports(what) {
                        e.supports.push(what.to_owned());
                    }
                }
                Slot::Effects if e.effects.len() < MAX_EFFECTS => e.effects.push(truncate(&v.string(), 60)),
                Slot::EventTypes if e.event_types.len() < MAX_EVENT_TYPES => {
                    e.event_types.push(truncate(&v.string(), 60))
                }
                Slot::Options if e.options.len() < MAX_OPTIONS => e.options.push(truncate(&v.string(), 60)),
                Slot::Effects | Slot::EventTypes | Slot::Options => {}
                Slot::ColorModes => v.each_u32(&mut e.color_modes, MAX_MODES)?,
                Slot::Modes => v.each_u32(&mut e.modes, MAX_MODES)?,
                Slot::FanModes => v.each_u32(&mut e.fan_modes, MAX_MODES)?,
                Slot::MinMireds => e.min_mireds = v.f32(),
                Slot::MaxMireds => e.max_mireds = v.f32(),
                Slot::LegacyBrightness => legacy_brightness = v.bool(),
                Slot::LegacyRgb => legacy_rgb = v.bool(),
                Slot::LegacyCt => legacy_ct = v.bool(),
                Slot::Min => e.min = v.f32(),
                Slot::Max => e.max = v.f32(),
                Slot::Step => e.step = v.f32(),
                Slot::SpeedCount => e.speed_count = v.i32().clamp(0, 1000) as u32,
                Slot::Features => e.features = v.u32(),
                Slot::StateClass => e.state_class = v.u32(),
                Slot::LastReset => e.last_reset = v.u32(),
            }
        }
        if kind == EntityKind::Light && e.color_modes.is_empty() {
            let mut mode = color::ON_OFF;
            if legacy_brightness {
                mode |= color::BRIGHTNESS;
            }
            if legacy_rgb {
                mode |= color::RGB | color::BRIGHTNESS;
            }
            if legacy_ct {
                mode |= color::COLOR_TEMPERATURE | color::BRIGHTNESS;
            }
            e.color_modes.push(mode);
        }
        Ok(Some(e))
    }
}

/// The capability bits inside ESPHome's `ColorMode` numbers
/// (`COLOR_MODE_RGB` = 35 = on/off, brightness and RGB).
pub mod color {
    pub const ON_OFF: u32 = 1;
    pub const BRIGHTNESS: u32 = 2;
    pub const COLOR_TEMPERATURE: u32 = 8;
    pub const COLD_WARM_WHITE: u32 = 16;
    pub const RGB: u32 = 32;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightState {
    pub on: bool,
    pub brightness: f32,
    pub color_brightness: f32,
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    /// Mireds.
    pub color_temperature: f32,
    pub effect: String,
}

/// A climate's state: modes and actions as ESPHome's numbers, °C.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClimateState {
    pub mode: u32,
    pub current_temperature: f32,
    pub target: f32,
    pub low: f32,
    pub high: f32,
    pub action: u32,
    pub fan_mode: u32,
    pub custom_fan_mode: String,
    pub current_humidity: f32,
}

/// A state message of one entity.
#[derive(Debug, Clone, PartialEq)]
pub enum StateValue {
    /// A binary sensor, a switch or a siren.
    Bool(bool),
    Number(f32),
    Light(Box<LightState>),
    Event(String),
    /// Position and tilt from 0 (closed) to 1 (open); what it is doing:
    /// 0 nothing, 1 opening, 2 closing.
    Cover {
        position: f32,
        tilt: f32,
        operation: u32,
    },
    Valve {
        position: f32,
        operation: u32,
    },
    Fan {
        on: bool,
        speed_level: i32,
        preset: String,
    },
    Climate(Box<ClimateState>),
    /// A lock's or an alarm panel's state, as ESPHome's number.
    Enum(u32),
    Media {
        state: u32,
        volume: f32,
        muted: bool,
    },
    /// The entity has no state yet.
    Missing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub key: u32,
    pub device_id: u32,
    pub value: StateValue,
}

impl State {
    /// Reads a state or event message; `None` for other message types.
    pub fn decode(msg_type: u32, buf: &[u8]) -> Result<Option<State>, DecodeError> {
        let mut key = 0;
        let mut device_id = 0;
        let mut r = Reader::new(buf);
        // Where each kind keeps its device id.
        let device_field = match msg_type {
            id::BINARY_SENSOR_STATE | id::SENSOR_STATE => 4,
            id::SWITCH_STATE | id::SIREN_STATE | id::LOCK_STATE | id::ALARM_PANEL_STATE | id::EVENT => 3,
            id::LIGHT_STATE => 14,
            id::COVER_STATE => 6,
            id::VALVE_STATE => 4,
            id::FAN_STATE => 8,
            id::CLIMATE_STATE => 16,
            id::MEDIA_PLAYER_STATE => 5,
            _ => return Ok(None),
        };
        let mut b = false;
        let mut n = 0.0f32;
        let mut missing = false;
        let mut text = String::new();
        let mut l = LightState::default();
        let mut c = ClimateState::default();
        let (mut position, mut tilt, mut operation, mut number) = (0.0f32, 0.0f32, 0u32, 0u32);
        let mut level = 0i32;
        let mut volume = 0.0f32;
        while let Some((f, v)) = r.next_field()? {
            if f == 1 {
                key = v.u32();
                continue;
            }
            if f == device_field {
                device_id = v.u32();
                continue;
            }
            match (msg_type, f) {
                (id::BINARY_SENSOR_STATE | id::SWITCH_STATE | id::SIREN_STATE, 2) => b = v.bool(),
                (id::SENSOR_STATE, 2) => n = v.f32(),
                (id::BINARY_SENSOR_STATE | id::SENSOR_STATE, 3) => missing = v.bool(),
                (id::LIGHT_STATE, 2) => l.on = v.bool(),
                (id::LIGHT_STATE, 3) => l.brightness = v.f32(),
                (id::LIGHT_STATE, 4) => l.red = v.f32(),
                (id::LIGHT_STATE, 5) => l.green = v.f32(),
                (id::LIGHT_STATE, 6) => l.blue = v.f32(),
                (id::LIGHT_STATE, 8) => l.color_temperature = v.f32(),
                (id::LIGHT_STATE, 9) => l.effect = v.string(),
                (id::LIGHT_STATE, 10) => l.color_brightness = v.f32(),
                (id::EVENT, 2) => text = v.string(),
                (id::COVER_STATE, 3) | (id::VALVE_STATE, 2) => position = v.f32(),
                (id::COVER_STATE, 4) => tilt = v.f32(),
                (id::COVER_STATE, 5) | (id::VALVE_STATE, 3) => operation = v.u32(),
                (id::FAN_STATE, 2) => b = v.bool(),
                (id::FAN_STATE, 6) => level = v.i32(),
                (id::FAN_STATE, 7) => text = v.string(),
                (id::CLIMATE_STATE, 2) => c.mode = v.u32(),
                (id::CLIMATE_STATE, 3) => c.current_temperature = v.f32(),
                (id::CLIMATE_STATE, 4) => c.target = v.f32(),
                (id::CLIMATE_STATE, 5) => c.low = v.f32(),
                (id::CLIMATE_STATE, 6) => c.high = v.f32(),
                (id::CLIMATE_STATE, 8) => c.action = v.u32(),
                (id::CLIMATE_STATE, 9) => c.fan_mode = v.u32(),
                (id::CLIMATE_STATE, 11) => c.custom_fan_mode = v.string(),
                (id::CLIMATE_STATE, 14) => c.current_humidity = v.f32(),
                (id::CLIMATE_STATE, 17) => missing = v.bool(),
                (id::LOCK_STATE | id::ALARM_PANEL_STATE | id::MEDIA_PLAYER_STATE, 2) => number = v.u32(),
                (id::MEDIA_PLAYER_STATE, 3) => volume = v.f32(),
                (id::MEDIA_PLAYER_STATE, 4) => b = v.bool(),
                _ => {}
            }
        }
        let value = match msg_type {
            id::BINARY_SENSOR_STATE | id::SENSOR_STATE | id::CLIMATE_STATE if missing => StateValue::Missing,
            id::SENSOR_STATE if !n.is_finite() => StateValue::Missing,
            id::SENSOR_STATE => StateValue::Number(n),
            id::BINARY_SENSOR_STATE | id::SWITCH_STATE | id::SIREN_STATE => StateValue::Bool(b),
            id::LIGHT_STATE => StateValue::Light(Box::new(l)),
            id::EVENT => StateValue::Event(text),
            id::COVER_STATE => StateValue::Cover {
                position,
                tilt,
                operation,
            },
            id::VALVE_STATE => StateValue::Valve { position, operation },
            id::FAN_STATE => StateValue::Fan {
                on: b,
                speed_level: level,
                preset: text,
            },
            id::CLIMATE_STATE => StateValue::Climate(Box::new(c)),
            id::MEDIA_PLAYER_STATE => StateValue::Media {
                state: number,
                volume,
                muted: b,
            },
            _ => StateValue::Enum(number),
        };
        Ok(Some(State {
            key,
            device_id,
            value,
        }))
    }
}

pub fn cover_command(
    key: u32,
    device_id: u32,
    position: Option<f32>,
    tilt: Option<f32>,
    stop: bool,
) -> Vec<u8> {
    let mut w = Writer::new().fixed32(1, key);
    if let Some(p) = position {
        w = w.bool(4, true).float(5, p);
    }
    if let Some(t) = tilt {
        w = w.bool(6, true).float(7, t);
    }
    w.bool(8, stop).uint(9, u64::from(device_id)).finish()
}

pub fn valve_command(key: u32, device_id: u32, position: Option<f32>) -> Vec<u8> {
    let mut w = Writer::new().fixed32(1, key);
    if let Some(p) = position {
        w = w.bool(2, true).float(3, p);
    }
    w.uint(5, u64::from(device_id)).finish()
}

pub fn lock_command(key: u32, device_id: u32, command: u32) -> Vec<u8> {
    Writer::new()
        .fixed32(1, key)
        .uint(2, u64::from(command))
        .uint(5, u64::from(device_id))
        .finish()
}

pub fn siren_command(key: u32, device_id: u32, on: bool, duration_s: Option<u32>) -> Vec<u8> {
    let mut w = Writer::new().fixed32(1, key).bool(2, true).bool(3, on);
    if let Some(d) = duration_s {
        w = w.bool(6, true).uint(7, u64::from(d));
    }
    w.uint(10, u64::from(device_id)).finish()
}

pub fn alarm_command(key: u32, device_id: u32, command: u32, code: &str) -> Vec<u8> {
    Writer::new()
        .fixed32(1, key)
        .uint(2, u64::from(command))
        .string(3, code)
        .uint(4, u64::from(device_id))
        .finish()
}

pub fn media_command(key: u32, device_id: u32, command: Option<u32>, volume: Option<f32>) -> Vec<u8> {
    let mut w = Writer::new().fixed32(1, key);
    if let Some(c) = command {
        w = w.bool(2, true).uint(3, u64::from(c));
    }
    if let Some(v) = volume {
        w = w.bool(4, true).float(5, v);
    }
    w.uint(10, u64::from(device_id)).finish()
}

/// A `FanCommandRequest`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FanCommand {
    pub key: u32,
    pub device_id: u32,
    pub state: Option<bool>,
    pub speed_level: Option<i32>,
    pub preset: Option<String>,
}

impl FanCommand {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new().fixed32(1, self.key);
        if let Some(s) = self.state {
            w = w.bool(2, true).bool(3, s);
        }
        if let Some(l) = self.speed_level {
            w = w.bool(10, true).uint(11, l as i64 as u64);
        }
        if let Some(p) = &self.preset {
            w = w.bool(12, true).string(13, p);
        }
        w.uint(14, u64::from(self.device_id)).finish()
    }
}

/// A `ClimateCommandRequest`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClimateCommand {
    pub key: u32,
    pub device_id: u32,
    pub mode: Option<u32>,
    /// °C.
    pub target: Option<f32>,
    pub low: Option<f32>,
    pub high: Option<f32>,
    pub fan_mode: Option<u32>,
    pub custom_fan_mode: Option<String>,
}

impl ClimateCommand {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new().fixed32(1, self.key);
        if let Some(m) = self.mode {
            w = w.bool(2, true).uint(3, u64::from(m));
        }
        if let Some(t) = self.target {
            w = w.bool(4, true).float(5, t);
        }
        if let Some(t) = self.low {
            w = w.bool(6, true).float(7, t);
        }
        if let Some(t) = self.high {
            w = w.bool(8, true).float(9, t);
        }
        if let Some(f) = self.fan_mode {
            w = w.bool(12, true).uint(13, u64::from(f));
        }
        if let Some(f) = &self.custom_fan_mode {
            w = w.bool(16, true).string(17, f);
        }
        w.uint(24, u64::from(self.device_id)).finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn fields(buf: &[u8]) -> Vec<(u32, Wire<'_>)> {
        let mut r = Reader::new(buf);
        let mut out = Vec::new();
        while let Some(f) = r.next_field().unwrap() {
            out.push(f);
        }
        out
    }

    #[test]
    fn varints_round_trip() {
        for v in [0u64, 1, 127, 128, 300, 16_383, 16_384, u32::MAX as u64, u64::MAX] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            let mut pos = 0;
            assert_eq!(read_varint(&b, &mut pos).unwrap(), v);
            assert_eq!(pos, b.len());
        }
        let mut b = Vec::new();
        put_varint(&mut b, 300);
        assert_eq!(b, [0xac, 0x02]);
        assert_eq!(read_varint(&[0x80], &mut 0), Err(DecodeError::Truncated));
        assert_eq!(read_varint(&[0xff; 11], &mut 0), Err(DecodeError::Overlong));
    }

    #[test]
    fn negative_int32_is_ten_bytes() {
        let b = Writer::new().int(7, -1).finish();
        assert_eq!(b.len(), 11);
        assert_eq!(fields(&b)[0].1.i32(), -1);
    }

    #[test]
    fn hello_request_bytes() {
        // client_info "homesm", api 1.10, as ESPHome's api.proto encodes it.
        assert_eq!(
            hello_request("homesm"),
            [0x0a, 6, b'h', b'o', b'm', b'e', b's', b'm', 0x10, 1, 0x18, 10]
        );
        assert_eq!(connect_request(""), Vec::<u8>::new());
        assert_eq!(connect_request("pw"), [0x0a, 2, b'p', b'w']);
    }

    #[test]
    fn commands_encode() {
        // Key 0x11223344 as fixed32, state true, no sub-device.
        assert_eq!(
            switch_command(0x1122_3344, 0, true),
            [0x0d, 0x44, 0x33, 0x22, 0x11, 0x10, 1]
        );
        assert_eq!(switch_command(5, 0, false), [0x0d, 5, 0, 0, 0]);
        assert_eq!(button_command(5, 3), [0x0d, 5, 0, 0, 0, 0x10, 3]);
        assert_eq!(get_time_response(1), [0x0d, 1, 0, 0, 0]);
        let l = LightCommand {
            key: 7,
            device_id: 0,
            state: Some(true),
            brightness: Some(0.5),
            color_brightness: Some(1.0),
            rgb: Some((1.0, 0.0, 0.5)),
            color_temperature: Some(370.0),
            transition_ms: Some(1000),
            effect: Some("Rainbow".into()),
        };
        let b = l.encode();
        let f = fields(&b);
        let get = |n: u32| f.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
        assert_eq!(get(1).unwrap().u32(), 7);
        assert!(get(2).unwrap().bool() && get(3).unwrap().bool());
        assert!(get(4).unwrap().bool());
        assert_eq!(get(5).unwrap().f32(), 0.5);
        assert!(get(6).unwrap().bool());
        assert_eq!(get(7).unwrap().f32(), 1.0);
        assert_eq!(get(8), None, "a zero channel is the default and left out");
        assert_eq!(get(9).unwrap().f32(), 0.5);
        assert!(get(12).unwrap().bool());
        assert_eq!(get(13).unwrap().f32(), 370.0);
        assert!(get(14).unwrap().bool());
        assert_eq!(get(15).unwrap().u32(), 1000);
        assert!(get(18).unwrap().bool());
        assert_eq!(get(19).unwrap().bytes(), b"Rainbow");
        assert!(get(20).unwrap().bool());
        assert_eq!(get(21).unwrap().f32(), 1.0);
        // Turning off: has_state, and state false is the default.
        let off = LightCommand {
            key: 7,
            state: Some(false),
            ..Default::default()
        };
        assert_eq!(off.encode(), [0x0d, 7, 0, 0, 0, 0x10, 1]);
    }

    #[test]
    fn hello_and_device_info_decode() {
        let b = Writer::new()
            .uint(1, 1)
            .uint(2, 12)
            .string(3, "kitchen-plug (esphome v2025.10.3)")
            .string(4, "kitchen-plug")
            .finish();
        let h = HelloResponse::decode(&b).unwrap();
        assert_eq!((h.major, h.minor), (1, 12));
        assert_eq!(h.name, "kitchen-plug");
        let b = Writer::new()
            .bool(1, true)
            .string(2, "kitchen-plug")
            .string(3, "AA:BB:CC:DD:EE:FF")
            .string(4, "2025.10.3")
            .string(5, "Oct 1 2025, 10:00:00")
            .string(6, "esp32dev")
            .bool(7, false)
            .string(8, "athom.smart-plug-v2")
            .string(9, "1.2")
            .uint(10, 80)
            .string(12, "Espressif")
            .string(13, "Kitchen plug")
            .string(16, "Kitchen")
            .bool(19, true)
            .finish();
        let d = DeviceInfo::decode(&b).unwrap();
        assert!(d.uses_password);
        assert_eq!(d.mac_address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(d.esphome_version, "2025.10.3");
        assert_eq!(d.model, "esp32dev");
        assert_eq!(d.project_name, "athom.smart-plug-v2");
        assert_eq!(d.manufacturer, "Espressif");
        assert_eq!(d.friendly_name, "Kitchen plug");
        assert_eq!(d.suggested_area, "Kitchen");
        assert!(connect_response_invalid(&Writer::new().bool(1, true).finish()).unwrap());
        assert!(!connect_response_invalid(&[]).unwrap());
    }

    #[test]
    fn entities_decode() {
        let b = Writer::new()
            .string(1, "motion")
            .fixed32(2, 0xdead_beef)
            .string(3, "Motion")
            .string(4, "kitchenmotion")
            .string(5, "motion")
            .bool(7, false)
            .uint(9, 0)
            .finish();
        let e = Entity::decode(id::LIST_BINARY_SENSOR, &b).unwrap().unwrap();
        assert_eq!(e.kind, EntityKind::BinarySensor);
        assert_eq!(e.key, 0xdead_beef);
        assert_eq!(e.device_class, "motion");
        let b = Writer::new()
            .string(1, "temperature")
            .fixed32(2, 2)
            .string(3, "Temperature")
            .string(5, "mdi:thermometer")
            .string(6, "°C")
            .int(7, 1)
            .string(9, "temperature")
            .uint(10, 1)
            .uint(13, 2)
            .uint(14, 9)
            .finish();
        let e = Entity::decode(id::LIST_SENSOR, &b).unwrap().unwrap();
        assert_eq!(e.unit, "°C");
        assert_eq!(e.icon, "mdi:thermometer");
        assert_eq!(e.device_class, "temperature");
        assert_eq!(e.category, CATEGORY_DIAGNOSTIC);
        assert_eq!(e.device_id, 9);
        let b = Writer::new()
            .string(1, "relay")
            .fixed32(2, 3)
            .string(3, "Relay")
            .bool(6, true)
            .uint(8, 1)
            .string(9, "outlet")
            .finish();
        let e = Entity::decode(id::LIST_SWITCH, &b).unwrap().unwrap();
        assert_eq!(e.device_class, "outlet");
        assert_eq!(e.category, CATEGORY_CONFIG);
        let b = Writer::new()
            .string(1, "identify")
            .fixed32(2, 4)
            .string(8, "identify")
            .bool(6, true)
            .finish();
        let e = Entity::decode(id::LIST_BUTTON, &b).unwrap().unwrap();
        assert_eq!(e.device_class, "identify");
        assert!(e.disabled);
        let b = Writer::new()
            .string(1, "button")
            .fixed32(2, 5)
            .string(8, "button")
            .string(9, "single")
            .string(9, "double")
            .string(9, "long")
            .finish();
        let e = Entity::decode(id::LIST_EVENT, &b).unwrap().unwrap();
        assert_eq!(e.event_types, ["single", "double", "long"]);
        assert_eq!(Entity::decode(id::LIST_DONE, &[]).unwrap(), None);
    }

    #[test]
    fn lights_decode_with_modes_packed_or_not() {
        // One field per mode, as ESPHome writes them.
        let b = Writer::new()
            .string(1, "lamp")
            .fixed32(2, 9)
            .string(3, "Lamp")
            .float(9, 153.0)
            .float(10, 500.0)
            .string(11, "None")
            .string(11, "Rainbow")
            .uint(12, 11)
            .uint(12, 35)
            .finish();
        let e = Entity::decode(id::LIST_LIGHT, &b).unwrap().unwrap();
        assert_eq!(e.color_modes, [11, 35]);
        assert_eq!((e.min_mireds, e.max_mireds), (153.0, 500.0));
        assert_eq!(e.effects, ["None", "Rainbow"]);
        // Packed, as other protobuf encoders write them.
        let mut packed = Vec::new();
        put_varint(&mut packed, 3);
        put_varint(&mut packed, 47);
        let b = Writer::new().fixed32(2, 9).bytes(12, &packed).finish();
        let e = Entity::decode(id::LIST_LIGHT, &b).unwrap().unwrap();
        assert_eq!(e.color_modes, [3, 47]);
        // A light from before colour modes.
        let b = Writer::new().fixed32(2, 9).bool(5, true).bool(6, true).finish();
        let e = Entity::decode(id::LIST_LIGHT, &b).unwrap().unwrap();
        assert_eq!(e.color_modes, [color::ON_OFF | color::BRIGHTNESS | color::RGB]);
    }

    #[test]
    fn states_decode() {
        let b = Writer::new().fixed32(1, 1).bool(2, true).finish();
        let s = State::decode(id::BINARY_SENSOR_STATE, &b).unwrap().unwrap();
        assert_eq!(s.value, StateValue::Bool(true));
        let b = Writer::new().fixed32(1, 1).bool(3, true).finish();
        let s = State::decode(id::BINARY_SENSOR_STATE, &b).unwrap().unwrap();
        assert_eq!(s.value, StateValue::Missing);
        let b = Writer::new().fixed32(1, 2).float(2, 21.5).uint(4, 3).finish();
        let s = State::decode(id::SENSOR_STATE, &b).unwrap().unwrap();
        assert_eq!((s.key, s.device_id, s.value), (2, 3, StateValue::Number(21.5)));
        let b = Writer::new().fixed32(1, 2).float(2, f32::NAN).finish();
        let s = State::decode(id::SENSOR_STATE, &b).unwrap().unwrap();
        assert_eq!(s.value, StateValue::Missing);
        let b = Writer::new().fixed32(1, 3).bool(2, true).finish();
        let s = State::decode(id::SWITCH_STATE, &b).unwrap().unwrap();
        assert_eq!(s.value, StateValue::Bool(true));
        let b = Writer::new()
            .fixed32(1, 9)
            .bool(2, true)
            .float(3, 0.25)
            .float(4, 1.0)
            .float(6, 0.5)
            .float(8, 370.0)
            .string(9, "Rainbow")
            .float(10, 1.0)
            .uint(11, 35)
            .finish();
        let s = State::decode(id::LIGHT_STATE, &b).unwrap().unwrap();
        let StateValue::Light(l) = s.value else {
            panic!("a light state")
        };
        assert!(l.on);
        assert_eq!((l.brightness, l.red, l.green, l.blue), (0.25, 1.0, 0.0, 0.5));
        assert_eq!(l.color_temperature, 370.0);
        assert_eq!(l.effect, "Rainbow");
        let b = Writer::new().fixed32(1, 5).string(2, "double").finish();
        let s = State::decode(id::EVENT, &b).unwrap().unwrap();
        assert_eq!(s.value, StateValue::Event("double".into()));
        assert_eq!(State::decode(id::PING_REQUEST, &[]).unwrap(), None);
    }

    #[test]
    fn unknown_fields_are_skipped_and_bad_ones_refused() {
        let mut b = Writer::new()
            .fixed32(1, 3)
            .string(50, "future")
            .bool(2, true)
            .finish();
        // A fixed64 field (wire type 1) from a later version.
        b.extend([0x99, 0x03, 1, 2, 3, 4, 5, 6, 7, 8]);
        let s = State::decode(id::SWITCH_STATE, &b).unwrap().unwrap();
        assert_eq!((s.key, s.value), (3, StateValue::Bool(true)));
        assert_eq!(
            State::decode(id::SWITCH_STATE, &[0x0d, 1, 2]),
            Err(DecodeError::Truncated)
        );
        assert_eq!(
            State::decode(id::SWITCH_STATE, &[0x0b]),
            Err(DecodeError::WireType(3))
        );
        assert_eq!(
            HelloResponse::decode(&[0x1a, 0x05, b'a']),
            Err(DecodeError::Truncated)
        );
    }

    #[test]
    fn control_commands_encode() {
        let k = [0x0d, 5, 0, 0, 0];
        let with = |rest: &[u8]| [&k[..], rest].concat();
        assert_eq!(lock_command(5, 0, lock::LOCK), with(&[0x10, 1]));
        assert_eq!(lock_command(5, 0, lock::UNLOCK), with(&[]));
        assert_eq!(
            alarm_command(5, 0, alarm::DISARM, "1234"),
            with(&[0x1a, 4, b'1', b'2', b'3', b'4'])
        );
        assert_eq!(
            alarm_command(5, 2, alarm::ARM_HOME, ""),
            with(&[0x10, 2, 0x20, 2])
        );
        assert_eq!(
            valve_command(5, 0, Some(1.0)),
            with(&[0x10, 1, 0x1d, 0, 0, 0x80, 0x3f])
        );
        assert_eq!(cover_command(5, 0, None, None, true), with(&[0x40, 1]));
        assert_eq!(
            cover_command(5, 0, Some(1.0), Some(0.5), false),
            with(&[0x20, 1, 0x2d, 0, 0, 0x80, 0x3f, 0x30, 1, 0x3d, 0, 0, 0, 0x3f])
        );
        assert_eq!(media_command(5, 0, Some(media::PLAY), None), with(&[0x10, 1]));
        assert_eq!(
            media_command(5, 0, None, Some(0.5)),
            with(&[0x20, 1, 0x2d, 0, 0, 0, 0x3f])
        );
        assert_eq!(
            siren_command(5, 0, true, Some(10)),
            with(&[0x10, 1, 0x18, 1, 0x30, 1, 0x38, 10])
        );
        let f = FanCommand {
            key: 5,
            state: Some(true),
            speed_level: Some(2),
            ..Default::default()
        };
        assert_eq!(f.encode(), with(&[0x10, 1, 0x18, 1, 0x50, 1, 0x58, 2]));
        let f = FanCommand {
            key: 5,
            preset: Some("Breeze".into()),
            ..Default::default()
        };
        assert_eq!(
            f.encode(),
            with(&[0x60, 1, 0x6a, 6, b'B', b'r', b'e', b'e', b'z', b'e'])
        );
        let c = ClimateCommand {
            key: 5,
            mode: Some(climate::HEAT),
            target: Some(21.5),
            ..Default::default()
        };
        assert_eq!(
            c.encode(),
            with(&[0x10, 1, 0x18, 3, 0x20, 1, 0x2d, 0, 0, 0xac, 0x41])
        );
        let c = ClimateCommand {
            key: 5,
            low: Some(20.0),
            high: Some(24.0),
            fan_mode: Some(climate::FAN_HIGH),
            custom_fan_mode: Some("Night".into()),
            device_id: 1,
            ..Default::default()
        };
        let got = c.encode();
        let f = fields(&got);
        let get = |n: u32| f.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
        assert!(get(6).unwrap().bool() && get(8).unwrap().bool());
        assert_eq!((get(7).unwrap().f32(), get(9).unwrap().f32()), (20.0, 24.0));
        assert_eq!(get(13).unwrap().u32(), climate::FAN_HIGH);
        assert_eq!(get(17).unwrap().bytes(), b"Night");
        assert_eq!(get(24).unwrap().u32(), 1);
    }

    #[test]
    fn control_entities_decode() {
        let b = Writer::new()
            .string(1, "blind")
            .fixed32(2, 7)
            .bool(6, true)
            .bool(7, false)
            .string(8, "shutter")
            .uint(11, 0)
            .bool(12, true)
            .uint(13, 4)
            .finish();
        let e = Entity::decode(id::LIST_COVER, &b).unwrap().unwrap();
        assert_eq!(e.kind, EntityKind::Cover);
        assert_eq!(e.supports, ["position", "stop"]);
        assert_eq!((e.device_class.as_str(), e.device_id), ("shutter", 4));
        let mut modes = Vec::new();
        put_varint(&mut modes, 0);
        put_varint(&mut modes, 3);
        let b = Writer::new()
            .fixed32(2, 8)
            .bool(5, true)
            .bool(6, true)
            .bytes(7, &modes)
            .float(8, 7.0)
            .float(9, 35.0)
            .float(10, 0.5)
            .bool(12, true)
            .uint(13, 3)
            .uint(13, 5)
            .string(15, "Turbo")
            .bool(22, true)
            .uint(26, 2)
            .finish();
        let e = Entity::decode(id::LIST_CLIMATE, &b).unwrap().unwrap();
        assert_eq!(e.modes, [0, 3], "packed");
        assert_eq!(e.fan_modes, [3, 5], "one field each");
        assert_eq!((e.min, e.max, e.step), (7.0, 35.0, 0.5));
        assert_eq!(e.options, ["Turbo"]);
        assert!(e.supports(supports::TWO_POINT) && e.supports(supports::CURRENT_HUMIDITY));
        assert_eq!(e.device_id, 2);
        let b = Writer::new().fixed32(2, 9).bool(10, true).uint(12, 3).finish();
        let e = Entity::decode(id::LIST_LOCK, &b).unwrap().unwrap();
        assert!(e.supports(supports::CODE));
        assert_eq!(e.device_id, 3);
        let b = Writer::new()
            .fixed32(2, 10)
            .bool(6, true)
            .int(8, 6)
            .string(12, "Breeze")
            .string(12, "Sleep")
            .finish();
        let e = Entity::decode(id::LIST_FAN, &b).unwrap().unwrap();
        assert_eq!((e.speed_count, e.options.len()), (6, 2));
        let b = Writer::new()
            .fixed32(2, 11)
            .string(8, "gas")
            .bool(10, true)
            .finish();
        let e = Entity::decode(id::LIST_VALVE, &b).unwrap().unwrap();
        assert!(e.supports(supports::POSITION));
        let b = Writer::new()
            .fixed32(2, 12)
            .string(7, "fire")
            .bool(8, true)
            .finish();
        let e = Entity::decode(id::LIST_SIREN, &b).unwrap().unwrap();
        assert_eq!(e.options, ["fire"]);
        assert!(e.supports(supports::DURATION));
        let b = Writer::new()
            .fixed32(2, 13)
            .uint(8, 3)
            .bool(9, true)
            .bool(10, true)
            .finish();
        let e = Entity::decode(id::LIST_ALARM_PANEL, &b).unwrap().unwrap();
        assert_eq!(e.features, 3);
        assert!(e.supports(supports::CODE) && e.supports(supports::CODE_TO_ARM));
        let b = Writer::new().fixed32(2, 14).bool(8, true).uint(10, 1).finish();
        let e = Entity::decode(id::LIST_MEDIA_PLAYER, &b).unwrap().unwrap();
        assert!(e.supports(supports::PAUSE));
        assert_eq!(e.device_id, 1);
    }

    #[test]
    fn control_states_decode() {
        let s = |t: u32, b: Vec<u8>| State::decode(t, &b).unwrap().unwrap();
        let st = s(
            id::COVER_STATE,
            Writer::new()
                .fixed32(1, 7)
                .uint(2, 1)
                .float(3, 0.25)
                .float(4, 0.5)
                .uint(5, 2)
                .uint(6, 4)
                .finish(),
        );
        assert_eq!((st.key, st.device_id), (7, 4));
        assert_eq!(
            st.value,
            StateValue::Cover {
                position: 0.25,
                tilt: 0.5,
                operation: 2
            }
        );
        let st = s(
            id::VALVE_STATE,
            Writer::new()
                .fixed32(1, 8)
                .float(2, 1.0)
                .uint(3, 1)
                .uint(4, 2)
                .finish(),
        );
        assert_eq!(st.device_id, 2);
        assert_eq!(
            st.value,
            StateValue::Valve {
                position: 1.0,
                operation: 1
            }
        );
        let st = s(
            id::FAN_STATE,
            Writer::new()
                .fixed32(1, 9)
                .bool(2, true)
                .bool(3, true)
                .int(6, 2)
                .string(7, "Breeze")
                .uint(8, 1)
                .finish(),
        );
        assert_eq!(st.device_id, 1);
        assert_eq!(
            st.value,
            StateValue::Fan {
                on: true,
                speed_level: 2,
                preset: "Breeze".into()
            }
        );
        let st = s(
            id::CLIMATE_STATE,
            Writer::new()
                .fixed32(1, 10)
                .uint(2, 3)
                .float(3, 20.5)
                .float(4, 21.0)
                .float(5, 19.0)
                .float(6, 24.0)
                .uint(8, 3)
                .uint(9, 4)
                .string(11, "Night")
                .float(14, 41.0)
                .uint(16, 5)
                .finish(),
        );
        assert_eq!(st.device_id, 5);
        let StateValue::Climate(c) = st.value else {
            panic!("a climate state")
        };
        assert_eq!((c.mode, c.current_temperature, c.target), (3, 20.5, 21.0));
        assert_eq!((c.low, c.high, c.action, c.fan_mode), (19.0, 24.0, 3, 4));
        assert_eq!((c.custom_fan_mode.as_str(), c.current_humidity), ("Night", 41.0));
        let st = s(
            id::CLIMATE_STATE,
            Writer::new().fixed32(1, 10).uint(2, 3).bool(17, true).finish(),
        );
        assert_eq!(st.value, StateValue::Missing);
        let st = s(
            id::LOCK_STATE,
            Writer::new().fixed32(1, 11).uint(2, 1).uint(3, 6).finish(),
        );
        assert_eq!((st.value, st.device_id), (StateValue::Enum(1), 6));
        let st = s(
            id::ALARM_PANEL_STATE,
            Writer::new().fixed32(1, 12).uint(2, 9).finish(),
        );
        assert_eq!(st.value, StateValue::Enum(9));
        let st = s(
            id::SIREN_STATE,
            Writer::new().fixed32(1, 13).bool(2, true).finish(),
        );
        assert_eq!(st.value, StateValue::Bool(true));
        let st = s(
            id::MEDIA_PLAYER_STATE,
            Writer::new()
                .fixed32(1, 14)
                .uint(2, 2)
                .float(3, 0.5)
                .bool(4, true)
                .uint(5, 3)
                .finish(),
        );
        assert_eq!(st.device_id, 3);
        assert_eq!(
            st.value,
            StateValue::Media {
                state: 2,
                volume: 0.5,
                muted: true
            }
        );
    }

    #[test]
    fn actions_are_listed_and_run() {
        let arg = |name: &str, kind: u64| Writer::new().string(1, name).uint(2, kind).finish();
        let listed = Writer::new()
            .string(1, "play_rtttl")
            .fixed32(2, 0x0102_0304)
            .bytes(3, &arg("song_str", 3))
            .finish();
        let s = Service::decode(&listed).unwrap();
        assert_eq!(s.name, "play_rtttl");
        assert_eq!(s.key, 0x0102_0304);
        assert_eq!(s.args, vec![("song_str".to_owned(), SERVICE_ARG_STRING)]);
        assert!(s.takes_texts(&["song_str"]));
        assert!(!s.takes_texts(&["song"]) && !s.takes_texts(&[]));
        assert!(
            !Service::decode(&Writer::new().bytes(3, &arg("n", 1)).finish())
                .unwrap()
                .takes_texts(&["n"])
        );

        // fixed32 key, then one argument message holding string_ (field 4).
        assert_eq!(
            execute_service(0x0102_0304, &["a:d=4:c"]),
            [
                0x0d, 4, 3, 2, 1, 0x12, 9, 0x22, 7, b'a', b':', b'd', b'=', b'4', b':', b'c'
            ]
        );
        assert_eq!(execute_service(5, &[""]), [0x0d, 5, 0, 0, 0, 0x12, 0]);
    }
}
