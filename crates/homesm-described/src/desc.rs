//! Device descriptions (`contracts/schemas/device-description.schema.json`,
//! `docs/contracts/device-descriptions.md`) as Rust types, read with
//! unknown fields refused, then checked against the catalogue and compiled
//! into the bindings this module runs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::catalogue::{ArgDef, Capability, Catalogue, CommandDef, ValueDef, ValueType};
use serde::Deserialize;
use serde_json::Value;

use crate::convert::{self, MapEntry, Transform};
use crate::limits;
use crate::pattern::Pattern;

/// The descriptions built into the module: the HTTP, MQTT and Modbus
/// examples of the contract. The Zigbee ones belong to the Zigbee module.
const BUILT_IN: &[(&str, &str)] = &[
    (
        "tasmota-plug-http.device.yaml",
        include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml"),
    ),
    (
        "tasmota-sensor-mqtt.device.yaml",
        include_str!("../../../contracts/examples/device-descriptions/tasmota-sensor-mqtt.device.yaml"),
    ),
    (
        "eastron-sdm120.device.yaml",
        include_str!("../../../contracts/examples/device-descriptions/eastron-sdm120.device.yaml"),
    ),
];

// ---------------------------------------------------------------- the format

/// A number at a place that takes one with a fraction, written as the rule
/// of how a value is written takes it (`written::kind`): plain decimal, or a
/// whole number in hex. The YAML reader reads `0x1F` as a whole number only,
/// never into an `f64`, so the number is taken as the reader gives it.
pub(crate) fn number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    struct Number;
    impl<'de> serde::de::Visitor<'de> for Number {
        type Value = Option<f64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number")
        }
        fn visit_i64<E: serde::de::Error>(self, n: i64) -> Result<Self::Value, E> {
            Ok(Some(n as f64))
        }
        fn visit_u64<E: serde::de::Error>(self, n: u64) -> Result<Self::Value, E> {
            Ok(Some(n as f64))
        }
        fn visit_f64<E: serde::de::Error>(self, n: f64) -> Result<Self::Value, E> {
            Ok(Some(n))
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<E: serde::Deserializer<'de>>(self, d: E) -> Result<Self::Value, E::Error> {
            d.deserialize_any(Number)
        }
    }
    d.deserialize_option(Number)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Zigbee,
    Matter,
    Http,
    Mqtt,
    Modbus,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::Zigbee => "zigbee",
            Protocol::Matter => "matter",
            Protocol::Http => "http",
            Protocol::Mqtt => "mqtt",
            Protocol::Modbus => "modbus",
        }
    }
    /// How the protocol is named to a person; [`Description::way`] names
    /// HTTP over TLS as HTTPS.
    pub fn title(self) -> &'static str {
        match self {
            Protocol::Zigbee => "Zigbee",
            Protocol::Matter => "Matter",
            Protocol::Http => "HTTP",
            Protocol::Mqtt => "MQTT",
            Protocol::Modbus => "Modbus TCP",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub format: u32,
    pub id: String,
    pub maker: String,
    pub model: String,
    #[serde(default)]
    pub title: Option<String>,
    pub protocol: Protocol,
    pub kind: String,
    /// How the device is found: this module uses the mDNS entries.
    #[serde(default, rename = "match")]
    pub matches: Option<Vec<Match>>,
    #[serde(default)]
    pub settings: BTreeMap<String, Setting>,
    #[serde(default)]
    pub connection: Option<Connection>,
    #[serde(default)]
    pub polls: Vec<Poll>,
    pub parts: Vec<PartUse>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl Description {
    /// How a person is told the device is reached: its protocol, and
    /// "HTTPS" for an HTTP description whose `base` begins with `https://`.
    pub fn way(&self) -> &'static str {
        let https = self
            .connection
            .as_ref()
            .and_then(|c| c.http.as_ref())
            .is_some_and(HttpConnection::https);
        if self.protocol == Protocol::Http && https {
            "HTTPS"
        } else {
            self.protocol.title()
        }
    }
}

// The parts of `match` for other modules (Zigbee, Matter) are read so that a
// description is checked whole; this module uses the mDNS entries
// ([`crate::find`]).

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    #[serde(default)]
    pub zigbee_manufacturer: Option<String>,
    #[serde(default)]
    pub zigbee_model: Option<String>,
    #[serde(default)]
    pub matter_vendor_id: Option<u16>,
    #[serde(default)]
    pub matter_product_id: Option<u16>,
    #[serde(default)]
    pub mdns_service: Option<String>,
    #[serde(default)]
    pub mdns_name: Option<String>,
    #[serde(default)]
    pub mdns_txt: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub firmware: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingType {
    String,
    Integer,
    Number,
    Boolean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingFormat {
    Password,
    Hostname,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    #[serde(rename = "type")]
    pub kind: SettingType,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub format: Option<SettingFormat>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default, deserialize_with = "number")]
    pub minimum: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub maximum: Option<f64>,
    #[serde(default)]
    pub default: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    #[serde(default)]
    pub http: Option<HttpConnection>,
    #[serde(default)]
    pub modbus: Option<ModbusConnection>,
    #[serde(default)]
    pub mqtt: Option<MqttConnection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    None,
    Basic,
    Bearer,
    /// A key in a header of the description's naming (`header`, `key`).
    Header,
}

/// Header names the header sign-in may not take, in any case: they say how a
/// request is carried. A name that begins with `proxy-` or `x-forwarded-` is
/// refused too.
pub const REFUSED_HEADERS: [&str; 14] = [
    "host",
    "content-length",
    "content-type",
    "connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "keep-alive",
    "accept-encoding",
    "user-agent",
    "cookie",
    "forwarded",
];

/// Whether a name may be the header sign-in's: letters, digits and hyphens,
/// 1 to 64, and none of [`REFUSED_HEADERS`].
pub fn header_allowed(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (1..=64).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !REFUSED_HEADERS.contains(&lower.as_str())
        && !lower.starts_with("proxy-")
        && !lower.starts_with("x-forwarded-")
}

/// The longest key of the header sign-in, in characters.
pub const KEY_MAX_CHARS: usize = 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConnection {
    pub base: String,
    #[serde(default)]
    pub auth: Option<Auth>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    /// For `auth: header`: the header's name and its value's template.
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub timeout: Option<String>,
}

impl HttpConnection {
    /// Whether the address begins with `https://`.
    pub fn https(&self) -> bool {
        self.base.starts_with("https://")
    }

    /// The address without its scheme.
    pub fn rest(&self) -> &str {
        self.base
            .strip_prefix("https://")
            .or_else(|| self.base.strip_prefix("http://"))
            .unwrap_or(&self.base)
    }

    /// The host and port as written, before the path.
    pub fn authority(&self) -> &str {
        self.rest().split('/').next().unwrap_or_default()
    }

    /// The path the address adds, without a last slash.
    pub fn path(&self) -> &str {
        self.rest()[self.authority().len()..].trim_end_matches('/')
    }

    /// The host as written and the port, when one is written: the port
    /// follows the last colon after the brackets of an IPv6 address.
    pub fn host_port(&self) -> (&str, Option<&str>) {
        let authority = self.authority();
        let after = authority.rfind(']').map_or(0, |i| i + 1);
        match authority[after..].rfind(':') {
            Some(i) => (&authority[..after + i], Some(&authority[after + i + 1..])),
            None => (authority, None),
        }
    }

    /// Whether the description writes its host out: no setting in it.
    pub fn host_written_out(&self) -> bool {
        let host = self.host_port().0;
        !host.is_empty() && !host.contains(['{', '}'])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModbusTransport {
    Tcp,
    Rtu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Parity {
    None,
    Even,
    Odd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordOrder {
    #[default]
    Big,
    Little,
}

/// A number, or a `{setting}` placeholder for one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum NumberOrText {
    Number(i64),
    Text(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModbusConnection {
    #[serde(default)]
    pub transport: Option<ModbusTransport>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<NumberOrText>,
    pub unit: NumberOrText,
    #[serde(default)]
    pub baud: Option<u32>,
    #[serde(default)]
    pub parity: Option<Parity>,
    #[serde(default)]
    pub word_order: Option<WordOrder>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttConnection {
    pub base_topic: String,
    #[serde(default)]
    pub availability: Option<MqttRead>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    pub id: String,
    pub every: String,
    #[serde(default)]
    pub http: Option<HttpRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum HttpMethod {
    #[serde(rename = "GET")]
    Get,
    #[serde(rename = "POST")]
    Post,
    #[serde(rename = "PUT")]
    Put,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub path: String,
    #[serde(default)]
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartUse {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub zigbee_endpoint: Option<u8>,
    pub capabilities: Vec<CapabilityUse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityUse {
    pub capability: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub limits: BTreeMap<String, LimitUse>,
    #[serde(default)]
    pub reports_every: Option<String>,
    #[serde(default)]
    pub values: BTreeMap<String, Read>,
    #[serde(default)]
    pub commands: BTreeMap<String, Write>,
    #[serde(default)]
    pub events: BTreeMap<String, EventUse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitUse {
    #[serde(default, deserialize_with = "number")]
    pub min: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub max: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub step: Option<f64>,
    #[serde(default)]
    pub options: Option<Vec<String>>,
}

/// How a value is read: exactly one protocol.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    #[serde(default)]
    pub zigbee: Option<ZigbeeRead>,
    #[serde(default)]
    pub http: Option<HttpRead>,
    #[serde(default)]
    pub mqtt: Option<MqttRead>,
    #[serde(default)]
    pub modbus: Option<ModbusRead>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZigbeeReport {
    #[serde(default)]
    pub min: Option<String>,
    #[serde(default)]
    pub max: Option<String>,
    #[serde(default, deserialize_with = "number")]
    pub change: Option<f64>,
}

// The transform's fields are written out in each read: serde cannot refuse
// unknown fields of a struct with a flattened part.

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZigbeeRead {
    pub cluster: u16,
    pub attribute: u16,
    #[serde(default)]
    pub manufacturer_code: Option<u16>,
    #[serde(default)]
    pub report: Option<ZigbeeReport>,
    #[serde(default, deserialize_with = "number")]
    pub scale: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub offset: Option<f64>,
    #[serde(default)]
    pub map: Option<Vec<MapEntry>>,
    #[serde(default)]
    pub bit: Option<u8>,
    #[serde(default)]
    pub mireds: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpRead {
    pub poll: String,
    pub pointer: String,
    #[serde(default, deserialize_with = "number")]
    pub scale: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub offset: Option<f64>,
    #[serde(default)]
    pub map: Option<Vec<MapEntry>>,
    #[serde(default)]
    pub bit: Option<u8>,
    #[serde(default)]
    pub mireds: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttRead {
    pub topic: String,
    #[serde(default)]
    pub pointer: Option<String>,
    #[serde(default, deserialize_with = "number")]
    pub scale: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub offset: Option<f64>,
    #[serde(default)]
    pub map: Option<Vec<MapEntry>>,
    #[serde(default)]
    pub bit: Option<u8>,
    #[serde(default)]
    pub mireds: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Table {
    Coil,
    DiscreteInput,
    InputRegister,
    HoldingRegister,
}

impl Table {
    pub fn is_bits(self) -> bool {
        matches!(self, Table::Coil | Table::DiscreteInput)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegType {
    Bool,
    U16,
    I16,
    U32,
    I32,
    F32,
    U64,
    F64,
}

impl RegType {
    /// Registers a value of this type takes in a register table.
    pub fn registers(self) -> u16 {
        match self {
            RegType::Bool | RegType::U16 | RegType::I16 => 1,
            RegType::U32 | RegType::I32 | RegType::F32 => 2,
            RegType::U64 | RegType::F64 => 4,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModbusRead {
    pub table: Table,
    pub address: u16,
    #[serde(rename = "type")]
    pub ty: RegType,
    pub every: String,
    #[serde(default, deserialize_with = "number")]
    pub scale: Option<f64>,
    #[serde(default, deserialize_with = "number")]
    pub offset: Option<f64>,
    #[serde(default)]
    pub map: Option<Vec<MapEntry>>,
    #[serde(default)]
    pub bit: Option<u8>,
    #[serde(default)]
    pub mireds: Option<bool>,
}

macro_rules! transform_of {
    ($r:expr) => {
        Transform {
            scale: $r.scale,
            offset: $r.offset,
            map: $r.map.clone().unwrap_or_default(),
            bit: $r.bit,
            mireds: $r.mireds.unwrap_or(false),
        }
    };
}

/// How a command is sent: exactly one protocol.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    #[serde(default)]
    pub zigbee: Option<ZigbeeWrite>,
    #[serde(default)]
    pub http: Option<HttpRequest>,
    #[serde(default)]
    pub mqtt: Option<MqttWrite>,
    #[serde(default)]
    pub modbus: Option<ModbusWrite>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZigbeeWrite {
    pub cluster: u16,
    #[serde(default)]
    pub command: Option<u8>,
    #[serde(default)]
    pub attribute: Option<u16>,
    #[serde(default)]
    pub manufacturer_code: Option<u16>,
    #[serde(default)]
    pub payload: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttWrite {
    pub topic: String,
    pub payload: Value,
    #[serde(default)]
    pub retain: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteTable {
    Coil,
    HoldingRegister,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModbusWrite {
    pub table: WriteTable,
    pub address: u16,
    #[serde(rename = "type")]
    pub ty: RegType,
    pub value: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventUse {
    #[serde(default)]
    pub zigbee: Option<ZigbeeEvent>,
    #[serde(default)]
    pub mqtt: Option<MqttEvent>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZigbeeEvent {
    pub cluster: u16,
    pub command: u8,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub data: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttEvent {
    pub topic: String,
    #[serde(default)]
    pub pointer: Option<String>,
    #[serde(default)]
    pub equals: Option<Value>,
}

// ---------------------------------------------------------------- compiled

/// Where a value comes from, in this module's protocols.
#[derive(Debug, Clone)]
pub enum Source {
    /// A poll (its index in [`Model::polls`]) and a JSON Pointer into its answer.
    Http { poll: usize, pointer: String },
    /// A topic as written (placeholders not yet filled) and a pointer.
    Mqtt { topic: String, pointer: Option<String> },
    Modbus {
        table: Table,
        address: u16,
        ty: RegType,
        every: Duration,
    },
}

#[derive(Debug)]
pub struct ValueBinding {
    pub part: String,
    pub capability: String,
    pub value: String,
    pub def: &'static ValueDef,
    pub source: Source,
    pub transform: Transform,
    /// A reading older than this is reported as stale.
    pub stale_after: Option<Duration>,
}

#[derive(Debug, Clone)]
pub enum Sink {
    Http(HttpRequest),
    Mqtt(MqttWrite),
    Modbus(ModbusWrite),
}

#[derive(Debug)]
pub struct CommandBinding {
    pub part: String,
    pub capability: String,
    pub command: String,
    pub def: &'static CommandDef,
    pub cap: &'static Capability,
    pub sink: Sink,
}

#[derive(Debug)]
pub struct EventBinding {
    pub part: String,
    pub capability: String,
    pub event: String,
    pub topic: String,
    pub pointer: Option<String>,
    pub equals: Option<Value>,
}

#[derive(Debug)]
pub struct CompiledPoll {
    pub every: Duration,
    pub request: HttpRequest,
}

/// A description that passed every check, with its bindings ready to run.
#[derive(Debug)]
pub struct Model {
    pub desc: Description,
    /// Where it came from: "built in", or its file name.
    pub source: String,
    pub values: Vec<ValueBinding>,
    pub commands: Vec<CommandBinding>,
    pub events: Vec<EventBinding>,
    pub polls: Vec<CompiledPoll>,
    pub http_timeout: Duration,
    /// The marketplace installed it: it is held to the rules of
    /// [`crate::guard`], and its devices are never reached at this
    /// machine's own addresses.
    pub guarded: bool,
    /// The shortest time between two polls of one device: 5 s for an
    /// address the person enters over HTTPS, a minute for a host written
    /// out ([`limits::HTTPS_EVERY`], [`limits::FIXED_HOST_EVERY`]), else none.
    pub poll_floor: Duration,
    /// The mDNS entries of its `match`, compiled: how the device is found on
    /// the home network.
    pub finds: Vec<crate::find::Entry>,
}

impl Model {
    pub fn command(&self, part: &str, capability: &str, command: &str) -> Option<&CommandBinding> {
        self.commands
            .iter()
            .find(|c| c.part == part && c.capability == capability && c.command == command)
    }

    /// The limits this model declares for a value, if any.
    pub fn limits(&self, part: &str, capability: &str, value: &str) -> Option<&LimitUse> {
        self.desc
            .parts
            .iter()
            .find(|p| p.id == part)?
            .capabilities
            .iter()
            .find(|c| c.capability == capability)?
            .limits
            .get(value)
    }

    /// "Maker Model", as the device is listed.
    pub fn label(&self) -> String {
        format!("{} {}", self.desc.maker, self.desc.model)
    }
}

// ---------------------------------------------------------------- checks

fn valid_id(id: &str) -> bool {
    let Some((maker, model)) = id.split_once('.') else {
        return false;
    };
    let part = |s: &str, max: usize| {
        !s.is_empty()
            && s.len() <= max
            && s.bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    part(maker, 32) && part(model, 96)
}

fn valid_part_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_pointer(p: &str) -> bool {
    p.is_empty() || p.starts_with('/')
}

fn valid_topic(t: &str) -> bool {
    !t.is_empty() && t.len() <= 256 && !t.contains(['+', '#', '\0'])
}

fn duration(s: &str) -> Option<Duration> {
    let ms = homesm_base::time::parse_duration(s)?;
    u64::try_from(ms).ok().map(Duration::from_millis)
}

struct Checker<'a> {
    problems: Vec<String>,
    settings: &'a BTreeMap<String, Setting>,
}

impl Checker<'_> {
    fn problem(&mut self, at: &str, what: impl std::fmt::Display) {
        self.problems.push(format!("{at}: {what}"));
    }

    /// Every `{name}` in `text` must be a setting.
    fn settings_in(&mut self, at: &str, text: &str) {
        for name in convert::placeholders(text) {
            if !self.settings.contains_key(name) {
                self.problem(at, format!("no setting named {name}"));
            }
        }
    }

    fn interval(&mut self, at: &str, every: &str) -> Duration {
        match duration(every) {
            Some(d) if d >= limits::MIN_INTERVAL => d,
            Some(_) => {
                self.problem(at, format!("{every} is shorter than the shortest interval, 1 s"));
                limits::MIN_INTERVAL
            }
            None => {
                self.problem(at, format!("{every} is not a duration"));
                limits::MIN_INTERVAL
            }
        }
    }

    /// The transform must fit the value it feeds.
    fn transform(&mut self, at: &str, t: &Transform, def: &ValueDef) {
        let numeric = def.kind.is_numeric();
        if t.bit.is_some() && t.map.is_empty() && def.kind != ValueType::Boolean {
            self.problem(
                at,
                format!("bit gives true or false, and {} is a {:?}", def.id, def.kind),
            );
        }
        if (t.scale.is_some() || t.offset.is_some()) && t.map.is_empty() && !numeric {
            self.problem(
                at,
                format!("scale and offset need a number, and {} is not one", def.id),
            );
        }
        if t.scale == Some(0.0) {
            self.problem(at, "scale must not be 0");
        }
        if t.mireds && def.unit.as_deref() != Some("kelvin") {
            self.problem(
                at,
                format!("mireds convert to kelvin, and {} is not in kelvin", def.id),
            );
        }
        for e in &t.map {
            let fits = match def.kind {
                ValueType::Boolean => e.value.is_boolean(),
                ValueType::Integer | ValueType::Number | ValueType::Instant => e.value.is_number(),
                ValueType::Enum => e
                    .value
                    .as_str()
                    .is_some_and(|s| def.options.is_empty() || def.options.iter().any(|o| o == s)),
                ValueType::Text | ValueType::Duration | ValueType::TimeOfDay => e.value.is_string(),
                ValueType::Color => false,
            };
            let scalar = |v: &Value| v.is_string() || v.is_number() || v.is_boolean();
            if !fits || !scalar(&e.device) {
                self.problem(at, format!("map gives {}, which {} cannot hold", e.value, def.id));
            }
        }
    }

    fn template(&mut self, at: &str, t: &Value, args: &[ArgDef]) {
        let mut names = Vec::new();
        let mut problems = Vec::new();
        convert::template_args(t, 0, &mut names, &mut problems);
        for p in problems {
            self.problem(at, p);
        }
        for n in names {
            if !args.iter().any(|a| a.id == n) {
                self.problem(at, format!("the command has no argument {n}"));
            }
        }
    }
}

/// Checks a description against the catalogue and compiles its bindings.
/// Every problem found is listed.
pub fn compile(desc: Description, source: &str) -> Result<Model, Vec<String>> {
    let cat = Catalogue::get();
    let settings = desc.settings.clone();
    let mut c = Checker {
        problems: Vec::new(),
        settings: &settings,
    };
    let proto = desc.protocol;

    if desc.format != 1 {
        c.problem("format", format!("{} is not format 1", desc.format));
    }
    if !valid_id(&desc.id) {
        c.problem("id", format!("{} is not <maker>.<model>", desc.id));
    }
    for (field, text, max) in [("maker", &desc.maker, 100), ("model", &desc.model, 100)] {
        if text.is_empty() || text.chars().count() > max {
            c.problem(field, format!("must be 1 to {max} characters"));
        }
    }
    if desc.title.as_ref().is_some_and(|t| t.chars().count() > 200) {
        c.problem("title", "is longer than 200 characters");
    }
    if desc.notes.as_ref().is_some_and(|t| t.chars().count() > 2000) {
        c.problem("notes", "are longer than 2000 characters");
    }
    if !matches!(proto, Protocol::Http | Protocol::Mqtt | Protocol::Modbus) {
        c.problem(
            "protocol",
            format!("{} descriptions are for the {0} module", proto.as_str()),
        );
    }
    if cat.kind(&desc.kind).is_none() {
        c.problem("kind", format!("unknown kind {}", desc.kind));
    }

    // Settings: what a person enters.
    if desc.settings.len() > 10 {
        c.problem("settings", "more than 10");
    }
    for (name, s) in &desc.settings {
        let at = format!("settings/{name}");
        if !convert::is_name(name) {
            c.problem(&at, "a setting's name is lower case letters, digits and _");
        }
        if s.format.is_some() && s.kind != SettingType::String {
            c.problem(&at, "a format is for text settings");
        }
        if let Some(p) = &s.pattern {
            if s.kind != SettingType::String {
                c.problem(&at, "a pattern is for text settings");
            }
            if let Err(e) = Pattern::new(p) {
                c.problem(&at, format!("pattern {p}: {e}"));
            }
        }
        if let (Some(lo), Some(hi)) = (s.minimum, s.maximum)
            && lo > hi
        {
            c.problem(&at, "minimum is above maximum");
        }
        if let Some(d) = &s.default {
            let fits = match s.kind {
                SettingType::String => d.is_string(),
                SettingType::Integer => d.as_f64().is_some_and(|n| n.fract() == 0.0),
                SettingType::Number => d.is_number(),
                SettingType::Boolean => d.is_boolean(),
            };
            if !fits {
                c.problem(&at, "the default does not fit the type");
            }
        }
    }

    // How the device is found: each entry one way, an mDNS entry checked
    // and compiled; a description with one takes its host from one setting.
    let mut finds = Vec::new();
    if let Some(entries) = &desc.matches {
        if entries.len() > limits::MATCH_ENTRIES {
            c.problem("match", format!("more than {} entries", limits::MATCH_ENTRIES));
        }
        for (i, m) in entries.iter().enumerate() {
            match crate::find::entry(&format!("match/{i}"), m) {
                Ok(Some(e)) => finds.push(e),
                Ok(None) => {}
                Err(p) => c.problems.extend(p),
            }
        }
    }
    if !finds.is_empty() {
        if !matches!(proto, Protocol::Http | Protocol::Modbus) {
            c.problem("match", "an mDNS entry is for an HTTP or a Modbus description");
        } else if host_setting(&desc).is_none() {
            c.problem(
                "match",
                "a device found on the network takes its address in one setting that is the whole host, as {host}",
            );
        }
    }

    // The connection, for this module's protocols.
    let conn = desc.connection.as_ref();
    let mut http_timeout = limits::HTTP_TIMEOUT;
    let mut poll_floor = Duration::ZERO;
    match proto {
        Protocol::Http => match conn.and_then(|c| c.http.as_ref()) {
            None => c.problem("connection", "an http description needs connection.http"),
            Some(h) => {
                for (k, v) in [
                    ("base", Some(&h.base)),
                    ("user", h.user.as_ref()),
                    ("password", h.password.as_ref()),
                    ("token", h.token.as_ref()),
                    ("key", h.key.as_ref()),
                ] {
                    if let Some(v) = v {
                        c.settings_in(&format!("connection/http/{k}"), v);
                    }
                }
                if !h.base.starts_with("http://") && !h.base.starts_with("https://") {
                    c.problem("connection/http/base", "must start with http:// or https://");
                }
                if h.host_written_out() {
                    poll_floor = limits::FIXED_HOST_EVERY;
                } else if h.https() {
                    poll_floor = limits::HTTPS_EVERY;
                }
                if let Some(t) = &h.timeout {
                    match duration(t) {
                        Some(d) if d > Duration::ZERO && d <= limits::HTTP_TIMEOUT_MAX => http_timeout = d,
                        _ => c.problem("connection/http/timeout", "must be a duration up to 30 s"),
                    }
                }
                let auth = h.auth.unwrap_or(Auth::None);
                if auth == Auth::Bearer && h.token.is_none() {
                    c.problem("connection/http", "bearer authentication needs a token");
                }
                if auth == Auth::Basic && h.user.is_none() && h.password.is_none() {
                    c.problem(
                        "connection/http",
                        "basic authentication needs a user or a password",
                    );
                }
                match (auth, &h.header, &h.key) {
                    (Auth::Header, Some(name), Some(key)) => {
                        if !header_allowed(name) {
                            c.problem(
                                "connection/http/header",
                                format!(
                                    "{name} cannot carry the key: a header's name is letters, digits and hyphens, \
                                     at most 64, and none that says how a request is carried (host, content-type, \
                                     cookie, proxy-..., x-forwarded-... and the others the contract lists)"
                                ),
                            );
                        }
                        let names = convert::placeholders(key);
                        let one_password = names.len() == 1
                            && settings
                                .get(names[0])
                                .is_some_and(|s| s.format == Some(SettingFormat::Password));
                        if !one_password {
                            c.problem(
                                "connection/http/key",
                                "holds exactly one setting of the password type, with fixed text around it if needed",
                            );
                        }
                        if key.chars().count() > KEY_MAX_CHARS || key.chars().any(char::is_control) {
                            c.problem(
                                "connection/http/key",
                                "is at most 1024 characters, with no line end or other control character",
                            );
                        }
                    }
                    (Auth::Header, _, _) => {
                        c.problem("connection/http", "the header sign-in needs a header and a key")
                    }
                    (_, None, None) => {}
                    (_, _, _) => c.problem("connection/http", "a header and a key are for auth: header"),
                }
            }
        },
        Protocol::Modbus => match conn.and_then(|c| c.modbus.as_ref()) {
            None => c.problem("connection", "a modbus description needs connection.modbus"),
            Some(m) => {
                if m.transport == Some(ModbusTransport::Rtu) {
                    c.problem(
                        "connection/modbus/transport",
                        "this module reaches Modbus devices over TCP; a device on a serial line is \
                         reached through a Modbus TCP gateway (transport: tcp)",
                    );
                }
                match &m.host {
                    Some(h) => c.settings_in("connection/modbus/host", h),
                    None => c.problem("connection/modbus", "Modbus TCP needs a host"),
                }
                // A host written out: no setting goes there, and it is asked
                // at most once a minute, as an HTTP host written out.
                let written_out = m
                    .host
                    .as_deref()
                    .is_some_and(|h| convert::placeholders(h).is_empty());
                if written_out {
                    poll_floor = limits::FIXED_HOST_EVERY;
                }
                for (k, v, max) in [("unit", Some(&m.unit), 247), ("port", m.port.as_ref(), 65535)] {
                    match v {
                        Some(NumberOrText::Number(n)) if !(0..=max).contains(n) => {
                            c.problem(&format!("connection/modbus/{k}"), format!("must be 0 to {max}"))
                        }
                        Some(NumberOrText::Text(t)) => {
                            let names = convert::placeholders(t);
                            if names.len() != 1 || t.len() != names[0].len() + 2 {
                                c.problem(&format!("connection/modbus/{k}"), "a number or one {setting}");
                            }
                            if written_out {
                                c.problem(
                                    &format!("connection/modbus/{k}"),
                                    "the description writes its host out, and no setting goes to a host written out",
                                );
                            }
                            c.settings_in(&format!("connection/modbus/{k}"), t);
                        }
                        _ => {}
                    }
                }
            }
        },
        Protocol::Mqtt => match conn.and_then(|c| c.mqtt.as_ref()) {
            None => c.problem("connection", "an mqtt description needs connection.mqtt"),
            Some(m) => {
                c.settings_in("connection/mqtt/base_topic", &m.base_topic);
                if !valid_topic(&m.base_topic) {
                    c.problem("connection/mqtt/base_topic", "a topic without wildcards");
                }
                if let Some(a) = &m.availability {
                    c.settings_in("connection/mqtt/availability", &a.topic);
                    if !valid_topic(&a.topic) {
                        c.problem("connection/mqtt/availability", "a topic without wildcards");
                    }
                    let t = transform_of!(a);
                    if t.map.is_empty() || !t.map.iter().all(|e| e.value.is_boolean()) {
                        c.problem(
                            "connection/mqtt/availability",
                            "needs a map to true (online) and false (offline)",
                        );
                    }
                }
            }
        },
        Protocol::Zigbee | Protocol::Matter => {}
    }

    // Polls.
    let mut polls = Vec::new();
    if desc.polls.len() > 10 {
        c.problem("polls", "more than 10");
    }
    for (i, poll) in desc.polls.iter().enumerate() {
        let at = format!("polls/{i}");
        let id_ok = poll.id.len() <= 32
            && poll.id.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && poll
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !id_ok {
            c.problem(&at, format!("{} is not a poll id", poll.id));
        }
        if desc.polls[..i].iter().any(|p| p.id == poll.id) {
            c.problem(&at, format!("poll {} is listed twice", poll.id));
        }
        let every = c.interval(&format!("{at}/every"), &poll.every);
        match (&poll.http, proto) {
            (Some(req), Protocol::Http) => {
                if !req.path.starts_with('/') {
                    c.problem(&format!("{at}/http/path"), "must start with /");
                }
                c.settings_in(&format!("{at}/http/path"), &req.path);
                if let Some(b) = &req.body {
                    c.template(&format!("{at}/http/body"), b, &[]);
                }
                // Over HTTPS, and to a host written out, no more often than
                // the floor, whatever the description says.
                polls.push(CompiledPoll {
                    every: every.max(poll_floor),
                    request: req.clone(),
                });
            }
            _ => c.problem(&at, "polls are http requests, for http descriptions"),
        }
    }

    // Parts and their capabilities.
    let mut values = Vec::new();
    let mut commands = Vec::new();
    let mut events = Vec::new();
    if desc.parts.is_empty() || desc.parts.len() > 64 {
        c.problem("parts", "1 to 64 parts");
    }
    for (i, part) in desc.parts.iter().enumerate() {
        let pp = format!("parts/{i}");
        if !valid_part_id(&part.id) {
            c.problem(&pp, format!("{} is not a part id", part.id));
        }
        if desc.parts[..i].iter().any(|p| p.id == part.id) {
            c.problem(&pp, format!("part {} is listed twice", part.id));
        }
        if let Some(k) = &part.kind
            && cat.kind(k).is_none()
        {
            c.problem(&pp, format!("unknown kind {k}"));
        }
        if part.capabilities.is_empty() || part.capabilities.len() > 32 {
            c.problem(&pp, "1 to 32 capabilities");
        }
        for (j, used) in part.capabilities.iter().enumerate() {
            let cp = format!("{pp}/capabilities/{j}");
            let Some(cap) = cat.capability(&used.capability) else {
                c.problem(&cp, format!("unknown capability {}", used.capability));
                continue;
            };
            if part.capabilities[..j]
                .iter()
                .any(|u| u.capability == used.capability)
            {
                c.problem(&cp, format!("{} is listed twice in the part", used.capability));
            }
            for f in &used.features {
                if !cap.features.iter().any(|x| &x.id == f) {
                    c.problem(&cp, format!("{} has no feature {f}", cap.id));
                }
            }
            for v in used.limits.keys() {
                if cap.value(v).is_none() {
                    c.problem(&format!("{cp}/limits"), format!("{} has no value {v}", cap.id));
                }
            }
            let reports_every = used.reports_every.as_ref().map(|r| match duration(r) {
                Some(d) if d > Duration::ZERO => d,
                _ => {
                    c.problem(&format!("{cp}/reports_every"), format!("{r} is not a duration"));
                    Duration::from_secs(3600)
                }
            });

            for (vid, read) in &used.values {
                let at = format!("{cp}/values/{vid}");
                let Some(def) = cap.value(vid) else {
                    c.problem(&at, format!("{} has no value {vid}", cap.id));
                    continue;
                };
                let count = read.zigbee.is_some() as u8
                    + read.http.is_some() as u8
                    + read.mqtt.is_some() as u8
                    + read.modbus.is_some() as u8;
                if count != 1 {
                    c.problem(&at, "a value is read in exactly one protocol");
                    continue;
                }
                let (source, transform, stale) = match (proto, &read.http, &read.mqtt, &read.modbus) {
                    (Protocol::Http, Some(h), _, _) => {
                        let Some(poll) = desc.polls.iter().position(|p| p.id == h.poll) else {
                            c.problem(&at, format!("no poll named {}", h.poll));
                            continue;
                        };
                        if !valid_pointer(&h.pointer) {
                            c.problem(&at, "the pointer must be empty or start with /");
                        }
                        let every = polls.get(poll).map_or(limits::MIN_INTERVAL, |p| p.every);
                        let source = Source::Http {
                            poll,
                            pointer: h.pointer.clone(),
                        };
                        (source, transform_of!(h), Some(every * 2 + http_timeout))
                    }
                    (Protocol::Mqtt, _, Some(m), _) => {
                        c.settings_in(&at, &m.topic);
                        if !valid_topic(&m.topic) {
                            c.problem(&at, "a topic without wildcards");
                        }
                        if m.pointer.as_deref().is_some_and(|p| !valid_pointer(p)) {
                            c.problem(&at, "the pointer must be empty or start with /");
                        }
                        let source = Source::Mqtt {
                            topic: m.topic.clone(),
                            pointer: m.pointer.clone(),
                        };
                        (source, transform_of!(m), None)
                    }
                    (Protocol::Modbus, _, _, Some(m)) => {
                        let every = c.interval(&format!("{at}/every"), &m.every).max(poll_floor);
                        if m.table.is_bits() && m.ty != RegType::Bool {
                            c.problem(&at, "coils and discrete inputs hold bool values");
                        }
                        if u32::from(m.address) + u32::from(m.ty.registers()) > 65536 {
                            c.problem(&at, "the value runs past the last register");
                        }
                        let source = Source::Modbus {
                            table: m.table,
                            address: m.address,
                            ty: m.ty,
                            every,
                        };
                        (source, transform_of!(m), Some(every * 2 + limits::MODBUS_TIMEOUT))
                    }
                    _ => {
                        c.problem(
                            &at,
                            format!(
                                "the binding is not in this description's protocol, {}",
                                proto.as_str()
                            ),
                        );
                        continue;
                    }
                };
                c.transform(&at, &transform, def);
                values.push(ValueBinding {
                    part: part.id.clone(),
                    capability: cap.id.clone(),
                    value: vid.clone(),
                    def,
                    source,
                    transform,
                    stale_after: reports_every.or(stale),
                });
            }

            for (cid, write) in &used.commands {
                let at = format!("{cp}/commands/{cid}");
                let Some(def) = cap.command(cid) else {
                    c.problem(&at, format!("{} has no command {cid}", cap.id));
                    continue;
                };
                let count = write.zigbee.is_some() as u8
                    + write.http.is_some() as u8
                    + write.mqtt.is_some() as u8
                    + write.modbus.is_some() as u8;
                if count != 1 {
                    c.problem(&at, "a command is sent in exactly one protocol");
                    continue;
                }
                let sink = match (proto, &write.http, &write.mqtt, &write.modbus) {
                    (Protocol::Http, Some(h), _, _) => {
                        if !h.path.starts_with('/') {
                            c.problem(&at, "the path must start with /");
                        }
                        for name in convert::placeholders(&h.path) {
                            if !def.args.iter().any(|a| a.id == name) && !desc.settings.contains_key(name) {
                                c.problem(&at, format!("no argument or setting named {name}"));
                            }
                        }
                        if let Some(b) = &h.body {
                            c.template(&at, b, &def.args);
                        }
                        Sink::Http(h.clone())
                    }
                    (Protocol::Mqtt, _, Some(m), _) => {
                        c.settings_in(&at, &m.topic);
                        if !valid_topic(&m.topic) {
                            c.problem(&at, "a topic without wildcards");
                        }
                        c.template(&at, &m.payload, &def.args);
                        Sink::Mqtt(m.clone())
                    }
                    (Protocol::Modbus, _, _, Some(m)) => {
                        if m.table == WriteTable::Coil && m.ty != RegType::Bool {
                            c.problem(&at, "a coil holds a bool");
                        }
                        if matches!(m.ty, RegType::U64 | RegType::F64) {
                            c.problem(&at, "u64 and f64 are not written");
                        }
                        c.template(&at, &m.value, &def.args);
                        Sink::Modbus(m.clone())
                    }
                    _ => {
                        c.problem(
                            &at,
                            format!(
                                "the binding is not in this description's protocol, {}",
                                proto.as_str()
                            ),
                        );
                        continue;
                    }
                };
                commands.push(CommandBinding {
                    part: part.id.clone(),
                    capability: cap.id.clone(),
                    command: cid.clone(),
                    def,
                    cap,
                    sink,
                });
            }

            for (eid, ev) in &used.events {
                let at = format!("{cp}/events/{eid}");
                if cap.event(eid).is_none() {
                    c.problem(&at, format!("{} has no event {eid}", cap.id));
                    continue;
                }
                match (&ev.mqtt, &ev.zigbee, proto) {
                    (Some(m), None, Protocol::Mqtt) => {
                        c.settings_in(&at, &m.topic);
                        if !valid_topic(&m.topic) {
                            c.problem(&at, "a topic without wildcards");
                        }
                        if m.pointer.as_deref().is_some_and(|p| !valid_pointer(p)) {
                            c.problem(&at, "the pointer must be empty or start with /");
                        }
                        events.push(EventBinding {
                            part: part.id.clone(),
                            capability: cap.id.clone(),
                            event: eid.clone(),
                            topic: m.topic.clone(),
                            pointer: m.pointer.clone(),
                            equals: m.equals.clone(),
                        });
                    }
                    _ => c.problem(&at, "events are recognised in mqtt descriptions, in mqtt"),
                }
            }
        }
    }

    if !c.problems.is_empty() {
        return Err(c.problems);
    }
    Ok(Model {
        desc,
        source: source.to_owned(),
        values,
        commands,
        events,
        polls,
        http_timeout,
        guarded: false,
        poll_floor,
        finds,
    })
}

/// The one setting that is a description's whole host, which the address
/// the person enters or a found one fills: of an HTTP address that is not
/// written out, or of a Modbus host.
pub fn host_setting(desc: &Description) -> Option<&str> {
    let conn = desc.connection.as_ref()?;
    let host = match (&conn.http, &conn.modbus) {
        (Some(h), _) if !h.host_written_out() => h.host_port().0,
        (None, Some(m)) => m.host.as_deref()?,
        _ => return None,
    };
    let names = convert::placeholders(host);
    (names.len() == 1 && host.len() == names[0].len() + 2).then(|| names[0])
}

/// A whole-number setting that is a description's whole port, which the
/// port a device announces fills: of an HTTP address, or a Modbus port.
pub fn port_setting(desc: &Description) -> Option<&str> {
    let conn = desc.connection.as_ref()?;
    let port = match (&conn.http, &conn.modbus) {
        (Some(h), _) => h.host_port().1?,
        (None, Some(m)) => match &m.port {
            Some(NumberOrText::Text(t)) => t.as_str(),
            _ => return None,
        },
        _ => return None,
    };
    let names = convert::placeholders(port);
    let one = names.len() == 1 && port.len() == names[0].len() + 2;
    let name = names.first().copied().filter(|_| one)?;
    desc.settings
        .get(name)
        .is_some_and(|s| s.kind == SettingType::Integer)
        .then_some(name)
}

/// The port a description writes out, when no setting holds it: the port
/// of an HTTP address (80 or 443 when none is written), or a Modbus port
/// (502 when none is written). None when a setting is in it.
pub fn written_port(desc: &Description) -> Option<u16> {
    let conn = desc.connection.as_ref()?;
    match (&conn.http, &conn.modbus) {
        (Some(h), _) => match h.host_port().1 {
            None => Some(if h.https() { 443 } else { 80 }),
            Some(p) => p.parse().ok(),
        },
        (None, Some(m)) => match &m.port {
            None => Some(502),
            Some(NumberOrText::Number(n)) => u16::try_from(*n).ok(),
            Some(NumberOrText::Text(_)) => None,
        },
        _ => None,
    }
}

// ---------------------------------------------------------------- loading

/// The protocol, read before the rest, so that descriptions for other
/// modules are passed over without being checked.
#[derive(Deserialize)]
struct Header {
    #[serde(default)]
    protocol: Option<String>,
}

/// Reads one description. `Ok(None)`: a valid file for another module.
/// Every description, whoever wrote it, takes its host whole from one
/// setting or writes it out ([`host_put_together`]), and a host it writes
/// out is sent no setting ([`settings_to_fixed_host`]) and only read
/// ([`commands_to_fixed_host`]).
pub fn parse(text: &str, source: &str) -> Result<Option<Model>, Vec<String>> {
    let model = parse_for_sharing(text, source)?;
    if let Some(m) = &model {
        let mut problems = host_put_together(&m.desc);
        problems.extend(settings_to_fixed_host(&m.desc));
        problems.extend(commands_to_fixed_host(&m.desc));
        if !problems.is_empty() {
            return Err(problems);
        }
    }
    Ok(model)
}

/// What a problem says when a host is put together from a setting and
/// fixed text; [`crate::guard::refusal_code`] reads it as
/// `address_put_together`.
pub const PUT_TOGETHER: &str = "the host is put together from a setting and fixed text";

/// A host is exactly one setting or fixed text with no setting: the host of
/// an HTTP `base`, and a Modbus `host`. Answers the problems.
pub fn host_put_together(desc: &Description) -> Vec<String> {
    let conn = desc.connection.as_ref();
    let (at, host) = match desc.protocol {
        Protocol::Http => match conn.and_then(|c| c.http.as_ref()) {
            Some(h) => ("connection/http/base", h.host_port().0),
            None => return Vec::new(),
        },
        Protocol::Modbus => match conn
            .and_then(|c| c.modbus.as_ref())
            .and_then(|m| m.host.as_deref())
        {
            Some(h) => ("connection/modbus/host", h),
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    let names = convert::placeholders(host);
    let one = names.len() == 1 && host.len() == names[0].len() + 2;
    if names.is_empty() || one {
        return Vec::new();
    }
    vec![format!(
        "{at}: {PUT_TOGETHER}; it is one setting the person fills in, as {{host}}, or fixed text with no setting"
    )]
}

/// A description that writes its host out only reads: it has no commands.
/// Nothing a person entered may go to that host, so a command there could
/// say nothing of whose it is. Answers the problems.
pub fn commands_to_fixed_host(desc: &Description) -> Vec<String> {
    let conn = desc.connection.as_ref();
    let written_out = conn
        .and_then(|c| c.http.as_ref())
        .is_some_and(HttpConnection::host_written_out)
        || (desc.protocol == Protocol::Modbus
            && conn
                .and_then(|c| c.modbus.as_ref())
                .and_then(|m| m.host.as_deref())
                .is_some_and(|h| convert::placeholders(h).is_empty()));
    if !written_out {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, part) in desc.parts.iter().enumerate() {
        for (j, cap) in part.capabilities.iter().enumerate() {
            for command in cap.commands.keys() {
                out.push(format!(
                    "parts/{i}/capabilities/{j}/commands/{command}: the description writes its host out, and a \
                     host written out is only read: it has no commands"
                ));
            }
        }
    }
    out
}

/// Reads one description as [`parse`] does but for the rule on a host
/// written out: the Share check, which refuses a host written out and a
/// password sent anywhere but in the sign-in by their own codes, reads it
/// so.
pub fn parse_for_sharing(text: &str, source: &str) -> Result<Option<Model>, Vec<String>> {
    parse_read(text, source, true)
}

/// [`parse_for_sharing`] for Share's check, which has held the file to the
/// rule of how a value is written and to the strict reader itself: they do
/// not run a second time.
pub(crate) fn parse_quotes_read(text: &str, source: &str) -> Result<Option<Model>, Vec<String>> {
    parse_read(text, source, false)
}

/// Reads a description; with `rule`, first holds every value to the rule of
/// how a value is written ([`crate::written::refused`], the function Share
/// uses too), then to the strict reader ([`crate::share::strict_read`]).
fn parse_read(text: &str, source: &str, rule: bool) -> Result<Option<Model>, Vec<String>> {
    let header: Header = serde_saphyr::from_str(text).map_err(|e| vec![e.to_string()])?;
    if matches!(header.protocol.as_deref(), Some("zigbee" | "matter")) {
        return Ok(None);
    }
    if rule {
        let refused: Vec<String> = crate::written::refused(text)
            .iter()
            .map(|r| r.problem())
            .collect();
        if !refused.is_empty() {
            return Err(refused);
        }
    }
    let desc: Description = serde_saphyr::from_str(text).map_err(|e| vec![e.to_string()])?;
    if rule && let Err((problem, _)) = crate::share::strict_read(text) {
        return Err(vec![problem]);
    }
    compile(desc, source).map(Some)
}

/// Nothing a person entered goes to a host they did not enter: a
/// description that writes its host out names no setting in the path its
/// address adds, in its sign-in or the header's key, or in the path and
/// query of a poll or a command. Answers the problems.
pub fn settings_to_fixed_host(desc: &Description) -> Vec<String> {
    let Some(h) = desc.connection.as_ref().and_then(|c| c.http.as_ref()) else {
        return Vec::new();
    };
    if !h.host_written_out() {
        return Vec::new();
    }
    crate::guard::settings_sent(desc, h)
        .into_iter()
        .map(|(at, name)| {
            format!(
                "{at}: the description writes its host out and sends the setting {name} there; nothing a person \
                 entered goes to a host they did not enter"
            )
        })
        .collect()
}

/// Reads one description that the marketplace installed: checked as every
/// description is, and then held to the marketplace's rules
/// ([`crate::guard::reach`]). Answers the model, marked as guarded, and what
/// it reaches.
pub fn parse_guarded(
    text: &str,
    source: &str,
) -> Result<Option<(Model, Vec<crate::guard::Reach>)>, Vec<String>> {
    let Some(mut model) = parse(text, source)? else {
        return Ok(None);
    };
    let reach = crate::guard::reach(&model.desc)?;
    model.guarded = true;
    Ok(Some((model, reach)))
}

/// The text of a built-in description, by its id.
pub fn built_in_text(id: &str) -> Option<&'static str> {
    #[derive(Deserialize)]
    struct Id {
        id: String,
    }
    BUILT_IN
        .iter()
        .map(|(_, text)| *text)
        .find(|text| serde_saphyr::from_str::<Id>(text).is_ok_and(|h| h.id == id))
}

/// The descriptions this module knows, and what was wrong with the others.
#[derive(Debug, Default)]
pub struct Library {
    /// By maker, then model.
    pub models: Vec<Arc<Model>>,
    /// What is wrong beyond one file: a built-in description that did not
    /// load, too many files, a mark that could not be read.
    pub problems: Vec<String>,
    /// The person's own files that were not loaded: the file's name in
    /// `descriptions/` and why. The module's health names them together
    /// ([`Library::not_loaded`]).
    pub broken: Vec<(String, Vec<String>)>,
}

impl Library {
    pub fn get(&self, id: &str) -> Option<&Arc<Model>> {
        self.models.iter().find(|m| m.desc.id == id)
    }

    /// The files that were not loaded, as the module's row says them:
    /// "{n} descriptions not loaded:", then each file with its first problem
    /// on a line of its own. None when every file loaded.
    pub fn not_loaded(&self) -> Option<String> {
        if self.broken.is_empty() {
            return None;
        }
        let n = self.broken.len();
        let mut out = if n == 1 {
            "1 description not loaded:".to_owned()
        } else {
            format!("{n} descriptions not loaded:")
        };
        for (file, why) in &self.broken {
            out.push_str(&format!(
                "\ndescriptions/{file}: {}",
                // A reader's problem may go on over lines; its first one stands here.
                why.first().and_then(|p| p.lines().next()).unwrap_or_default()
            ));
        }
        Some(out)
    }

    /// The built-in descriptions, then the `*.device.yaml` files in `dir`.
    /// A file there replaces a built-in description with the same id.
    pub fn load(dir: Option<&Path>) -> Library {
        let mut lib = Library::default();
        let mut by_id: BTreeMap<String, Arc<Model>> = BTreeMap::new();
        for (name, text) in BUILT_IN {
            match parse(text, "built in") {
                Ok(Some(m)) => drop(by_id.insert(m.desc.id.clone(), Arc::new(m))),
                Ok(None) => {}
                Err(p) => lib.problems.push(format!("{name} (built in): {}", p.join("; "))),
            }
        }
        if let Some(dir) = dir {
            lib.load_dir(dir, &mut by_id);
        }
        lib.models = by_id.into_values().collect();
        lib.models.sort_by(|a, b| {
            (a.desc.maker.to_lowercase(), a.desc.model.to_lowercase())
                .cmp(&(b.desc.maker.to_lowercase(), b.desc.model.to_lowercase()))
        });
        lib
    }

    fn load_dir(&mut self, dir: &Path, by_id: &mut BTreeMap<String, Arc<Model>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".device.yaml"))
            .collect();
        files.sort_by_key(|e| e.file_name());
        if files.len() > limits::DESCRIPTION_FILES {
            self.problems.push(format!(
                "descriptions: {} files, only the first {} are read",
                files.len(),
                limits::DESCRIPTION_FILES
            ));
            files.truncate(limits::DESCRIPTION_FILES);
        }
        let marked = crate::guard::marks(dir);
        if marked.unreadable() {
            self.problems.push(format!(
                "descriptions/{}: could not be read, so every description of the folder is held to the rules for \
                 one from the marketplace until one is saved again",
                crate::guard::MARKS_FILE
            ));
        }
        let mut seen = BTreeSet::new();
        for e in files {
            let name = format!("descriptions/{}", e.file_name().to_string_lossy());
            let too_big = e
                .metadata()
                .map(|m| m.len() > limits::DESCRIPTION_BYTES)
                .unwrap_or(true);
            let file = e.file_name().to_string_lossy().into_owned();
            if too_big {
                tracing::warn!("{name}: larger than 256 KiB; skipped");
                self.broken.push((file, vec!["larger than 256 KiB".into()]));
                continue;
            }
            let text = match std::fs::read_to_string(e.path()) {
                Ok(t) => t,
                Err(err) => {
                    tracing::warn!("{name}: {err}; skipped");
                    self.broken.push((file, vec![err.to_string()]));
                    continue;
                }
            };
            // A file the marketplace installed is held to its rules each
            // time it is read, not only when it was installed.
            let parsed = if marked.contains(&file) {
                parse_guarded(&text, &name).map(|m| m.map(|(model, _)| model))
            } else {
                parse(&text, &name)
            };
            match parsed {
                Ok(Some(m)) => {
                    if !seen.insert(m.desc.id.clone()) {
                        tracing::warn!("{name}: {} is described by another file too; skipped", m.desc.id);
                        let why = format!("{} is described by another file too", m.desc.id);
                        self.broken.push((file, vec![why]));
                        continue;
                    }
                    by_id.insert(m.desc.id.clone(), Arc::new(m));
                }
                Ok(None) => tracing::info!("{name} is for another module"),
                Err(p) => {
                    tracing::warn!("{name}: {}; skipped", p.join("; "));
                    self.broken.push((file, p));
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A description without its entries of `match`.
    pub(crate) fn without_match(text: &str) -> String {
        let mut out = String::new();
        let mut skipping = false;
        for line in text.lines() {
            if line == "match:" {
                skipping = true;
                continue;
            }
            if skipping && line.starts_with("  - ") {
                continue;
            }
            skipping = false;
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    fn example(name: &str) -> String {
        let path = format!(
            "{}/../../contracts/examples/device-descriptions/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn every_example_parses() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/examples/device-descriptions"
        );
        let mut seen = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap();
            // Every example reads into the types, unknown fields refused.
            let desc: Description =
                serde_saphyr::from_str(&text).unwrap_or_else(|err| panic!("{:?}: {err}", e.file_name()));
            match desc.protocol {
                Protocol::Http | Protocol::Mqtt | Protocol::Modbus => {
                    let m = compile(desc, "test").unwrap_or_else(|p| panic!("{:?}: {p:?}", e.file_name()));
                    assert!(!m.values.is_empty());
                }
                // Read by the Zigbee module; this module passes them over.
                _ => assert!(parse(&text, "test").unwrap().is_none()),
            }
            seen += 1;
        }
        assert!(seen >= 5);
    }

    #[test]
    fn every_built_in_and_example_is_written_by_the_rule() {
        let mut seen = 0;
        for (name, text) in BUILT_IN {
            let refused = crate::written::refused(text);
            assert!(refused.is_empty(), "{name} (built in): {refused:?}");
            assert!(parse(text, "built in").is_ok(), "{name}");
            seen += 1;
        }
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/examples/device-descriptions"
        );
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap();
            let refused = crate::written::refused(&text);
            assert!(refused.is_empty(), "{:?}: {refused:?}", e.file_name());
            assert!(parse(&text, "example").is_ok(), "{:?}", e.file_name());
            seen += 1;
        }
        assert!(seen >= 8, "{seen}");
    }

    #[test]
    fn a_value_the_rule_refuses_is_refused_with_its_field_and_sentence() {
        let case = |file: &str| {
            let path = format!(
                "{}/../../contracts/share-cases/{file}",
                env!("CARGO_MANIFEST_DIR")
            );
            std::fs::read_to_string(path).unwrap()
        };
        // Each refused as Share refuses it, at its line, with the field and
        // the rule's sentence.
        let quotes = crate::written::Sentence::Quotes.text();
        let digits = crate::written::Sentence::PlainDigits.text();
        let property = crate::written::Sentence::NoProperty.text();
        let text_here = crate::written::Sentence::TextBelongs.text();
        for (file, line, problem) in [
            ("number-model.device.yaml", 5, format!("model: {text_here}")),
            ("date-model.device.yaml", 5, format!("model: {text_here}")),
            ("empty-title.device.yaml", 5, format!("title: {text_here}")),
            ("written-underscore.device.yaml", 5, format!("model: {text_here}")),
            ("written-3em.device.yaml", 5, format!("model: {text_here}")),
            (
                "written-hex-firmware.device.yaml",
                9,
                format!("match/0/firmware: {text_here}"),
            ),
            (
                "written-hex-upper.device.yaml",
                17,
                format!("parts/0/capabilities/0/values/power/modbus/address: {digits}"),
            ),
            (
                "written-hex-alone.device.yaml",
                17,
                format!("parts/0/capabilities/0/values/power/modbus/address: {quotes}"),
            ),
            ("custom-tag.device.yaml", 5, format!("model: {property}")),
            (
                "yes-truth.device.yaml",
                21,
                format!("parts/0/capabilities/0/values/kelvin/http/mireds: {quotes}"),
            ),
        ] {
            let text = case(file);
            let problems = parse(&text, "test")
                .err()
                .unwrap_or_else(|| panic!("{file} was read"));
            assert_eq!(problems, [problem], "{file}");
            let share: Vec<u32> = crate::share::check(&text).iter().map(|p| p.line).collect();
            assert_eq!(share, [line], "{file}");
        }
        // Quoted, the digits are a model; `~` is refused at the model.
        let quoted = case("quoted-model.device.yaml");
        assert!(parse(&quoted, "test").is_ok());
        let empty = parse(&quoted.replace("model: \"1000\"", "model: ~"), "test").unwrap_err();
        assert_eq!(empty, [format!("model: {text_here}")]);
        // A register's address in hex is read as that number.
        let hex = parse(&case("written-hex.device.yaml"), "test").unwrap().unwrap();
        assert!(matches!(
            hex.values[0].source,
            Source::Modbus { address: 0x1F, .. }
        ));
        // Where a number may have a fraction, hex is that number too.
        let text = case("written-hex-scale.device.yaml");
        assert!(crate::share::check(&text).is_empty());
        let scaled = parse(&text, "test").unwrap().unwrap();
        assert_eq!(scaled.values[0].transform.scale, Some(1000.0));
        assert_eq!(scaled.values[0].transform.offset, Some(0.0));
        let unit = &scaled.desc.settings["unit"];
        assert_eq!((unit.minimum, unit.maximum), (Some(1.0), Some(247.0)));
    }

    #[test]
    fn built_in_descriptions_load() {
        let lib = Library::load(None);
        assert!(lib.problems.is_empty(), "{:?}", lib.problems);
        let ids: Vec<&str> = lib.models.iter().map(|m| m.desc.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "eastron.sdm120_modbus",
                "tasmota.am2301_sensor_mqtt",
                "tasmota.plug_with_energy_http"
            ]
        );
        let plug = lib.get("tasmota.plug_with_energy_http").unwrap();
        assert_eq!(plug.polls.len(), 2);
        assert_eq!(plug.values.len(), 5);
        assert!(plug.command("main", "onoff", "toggle").is_some());
        assert_eq!(plug.http_timeout, Duration::from_secs(5));
        let meter = lib.get("eastron.sdm120_modbus").unwrap();
        let imported = meter.values.iter().find(|v| v.value == "imported").unwrap();
        assert!(matches!(
            imported.source,
            Source::Modbus {
                address: 0x0048,
                ty: RegType::F32,
                ..
            }
        ));
        assert_eq!(imported.transform.scale, Some(1000.0));
        let sensor = lib.get("tasmota.am2301_sensor_mqtt").unwrap();
        assert_eq!(sensor.values[0].stale_after, Some(Duration::from_secs(300)));
    }

    #[test]
    fn a_host_is_one_setting_or_written_out_and_a_host_written_out_only_reads() {
        // Without its match: a device found on the network takes its host
        // from one setting, which is the rule tried here on its own.
        let text = without_match(&example("example-https-plug.device.yaml"));
        // Put together from a setting and fixed text: refused, in the
        // person's own description too, for HTTP and for Modbus.
        for joined in ["https://{host}.example.com:8443", "https://plug-{host}:8443"] {
            let e = parse(&text.replace("https://{host}:8443", joined), "test").unwrap_err();
            assert!(e.iter().any(|p| p.contains(PUT_TOGETHER)), "{joined}: {e:?}");
        }
        let meter = example("eastron-sdm120.device.yaml");
        let e = parse(
            &meter.replace("host: \"{host}\"", "host: \"{host}.local\""),
            "test",
        )
        .unwrap_err();
        assert!(
            e.iter()
                .any(|p| p.starts_with("connection/modbus/host: ") && p.contains(PUT_TOGETHER)),
            "{e:?}"
        );
        assert!(parse(&meter, "test").unwrap().is_some());
        // The Share check reads it, so that it keeps its own code there.
        assert!(
            parse_for_sharing(
                &text.replace("https://{host}:8443", "https://{host}.example.com"),
                "test"
            )
            .is_ok()
        );

        // A host written out with a command: refused; without one, read.
        let cloud = text
            .replace("https://{host}:8443", "https://api.example.com")
            .replace(", auth: header, header: X-Api-Key, key: \"{api_key}\"", "")
            .replace(
                "  api_key: {type: string, format: password, title: API key}\n",
                "",
            );
        let e = parse(&cloud, "test").unwrap_err();
        assert!(
            e.iter().all(|p| p.contains("only read: it has no commands")),
            "{e:?}"
        );
        assert!(e[0].starts_with("parts/0/capabilities/0/commands/"), "{e:?}");
        let mut desc: Description = serde_saphyr::from_str(&cloud).unwrap();
        for part in &mut desc.parts {
            for cap in &mut part.capabilities {
                cap.commands.clear();
            }
        }
        assert!(commands_to_fixed_host(&desc).is_empty());
        assert!(compile(desc, "test").is_ok());
    }

    /// A Modbus host written out keeps the rules of a host written out: no
    /// command, no setting in its port or unit, asked at most once a minute.
    #[test]
    fn a_modbus_host_written_out_only_reads_once_a_minute() {
        let meter = |connection: &str, extra: &str| {
            format!(
                "format: 1\nid: acme.meter\nmaker: Acme\nmodel: Meter\nprotocol: modbus\nkind: power_meter\nsettings:\n  unit: {{type: integer, title: Unit}}\nconnection:\n  modbus: {connection}\nparts:\n  - id: main\n    capabilities:\n      - capability: power_measurement\n        values:\n          power: {{modbus: {{table: input_register, address: 12, type: f32, every: PT10S}}}}\n{extra}" // text-spaces: meant
            )
        };
        let m = parse(&meter("{host: \"10.0.0.5\", unit: 1}", ""), "test")
            .unwrap()
            .unwrap();
        assert_eq!(m.poll_floor, limits::FIXED_HOST_EVERY);
        assert!(matches!(
            m.values[0].source,
            Source::Modbus { every, .. } if every == limits::FIXED_HOST_EVERY
        ));
        let e = parse(&meter("{host: \"10.0.0.5\", unit: \"{unit}\"}", ""), "test").unwrap_err();
        assert!(
            e.iter()
                .any(|p| p.starts_with("connection/modbus/unit:") && p.contains("no setting goes")),
            "{e:?}"
        );
        let switch = "      - capability: onoff\n        values:\n          \"on\": {modbus: {table: coil, address: 1, type: bool, every: PT10S}}\n        commands:\n          turn_on: {modbus: {table: coil, address: 1, type: bool, value: true}}\n"; // text-spaces: meant
        let e = parse(&meter("{host: \"10.0.0.5\", unit: 1}", switch), "test").unwrap_err();
        assert!(
            e.iter().any(|p| p.contains("only read: it has no commands")),
            "{e:?}"
        );
    }

    /// An mDNS entry is for a description that takes its whole host from one
    /// setting, over HTTP or Modbus; a description has at most 50 entries of
    /// match.
    #[test]
    fn an_mdns_entry_needs_the_host_in_one_setting_and_match_holds_fifty() {
        let text = example("example-https-plug.device.yaml");
        let written_out = text
            .replace("https://{host}:8443", "https://api.example.com")
            .replace(", auth: header, header: X-Api-Key, key: \"{api_key}\"", "")
            .replace(
                "  api_key: {type: string, format: password, title: API key}\n",
                "",
            );
        let e = parse(&written_out, "test").unwrap_err();
        assert!(
            e.iter()
                .any(|p| p.contains("takes its address in one setting that is the whole host")),
            "{e:?}"
        );
        let mqtt = "format: 1\nid: acme.sensor\nmaker: Acme\nmodel: Sensor\nprotocol: mqtt\nkind: sensor\nmatch:\n  - {mdns_service: _acme._tcp}\nsettings:\n  topic: {type: string, title: Topic}\nconnection:\n  mqtt: {base_topic: \"acme/{topic}\"}\nparts:\n  - id: main\n    capabilities:\n      - capability: temperature\n        values:\n          temperature: {mqtt: {topic: \"acme/{topic}/t\"}}\n"; // text-spaces: meant
        let e = parse(mqtt, "test").unwrap_err();
        assert!(
            e.iter()
                .any(|p| p.contains("an mDNS entry is for an HTTP or a Modbus description")),
            "{e:?}"
        );
        let entry = "  - {mdns_service: _example-plug._tcp, mdns_name: \"^example-plug-[0-9a-f]{6}$\", mdns_txt: {model: EP1}}";
        let with = |n: usize| text.replace(entry, &vec![entry; n].join("\n"));
        assert_eq!(parse(&with(50), "test").unwrap().unwrap().finds.len(), 50);
        let e = parse(&with(51), "test").unwrap_err();
        assert!(e.iter().any(|p| p == "match: more than 50 entries"), "{e:?}");
    }

    #[test]
    fn https_and_the_header_sign_in_are_read_and_checked() {
        let text = example("example-https-plug.device.yaml");
        let m = parse(&text, "test").unwrap().unwrap();
        let h = m.desc.connection.as_ref().unwrap().http.as_ref().unwrap();
        assert!(h.https() && !h.host_written_out());
        assert_eq!(h.host_port(), ("{host}", Some("8443")));
        // Over HTTPS to an entered address: polled at most every 5 s.
        assert_eq!(m.poll_floor, limits::HTTPS_EVERY);
        let fast = text.replace("every: PT10S", "every: PT1S");
        assert_eq!(
            parse(&fast, "test").unwrap().unwrap().polls[0].every,
            limits::HTTPS_EVERY
        );
        let header = "header: X-Api-Key";
        let key = "key: \"{api_key}\"";
        for (from, to, why) in [
            (header, "header: Content-Type", "cannot carry the key"),
            (header, "header: cookie", "cannot carry the key"),
            (header, "header: Proxy-Authorization", "cannot carry the key"),
            (header, "header: X-Forwarded-For", "cannot carry the key"),
            (header, "header: \"X Api\"", "cannot carry the key"),
            (key, "key: \"abc\"", "exactly one setting of the password type"),
            (key, "key: \"{host}\"", "exactly one setting of the password type"),
            (
                key,
                "key: \"{api_key}{api_key}\"",
                "exactly one setting of the password type",
            ),
            (key, "key: \"a\\tb{api_key}\"", "no line end"),
            ("auth: header, ", "", "a header and a key are for auth: header"),
            (
                ", header: X-Api-Key",
                "",
                "the header sign-in needs a header and a key",
            ),
            (
                "https://{host}:8443",
                "ftp://{host}",
                "must start with http:// or https://",
            ),
        ] {
            let broken = text.replace(from, to);
            assert_ne!(broken, text, "{from}");
            let problems = parse(&broken, "test").unwrap_err().join("; ");
            assert!(problems.contains(why), "{to}: {problems}");
        }
        let long = text.replace(key, &format!("key: \"{}{{api_key}}\"", "x".repeat(KEY_MAX_CHARS)));
        assert!(
            parse(&long, "test")
                .unwrap_err()
                .join("; ")
                .contains("at most 1024")
        );
        // Fixed text around the one password: taken.
        assert!(parse(&text.replace(key, "key: \"Token {api_key}\""), "test").is_ok());
        for ok in ["X-Api-Key", "Authorization", "x-auth-token"] {
            assert!(header_allowed(ok), "{ok}");
        }
        for refused in [
            "HOST",
            "te",
            "Keep-Alive",
            "user-agent",
            "forwarded",
            "proxy-x",
            "",
        ] {
            assert!(!header_allowed(refused), "{refused}");
        }
    }

    #[test]
    fn broken_descriptions_are_explained() {
        let text = example("tasmota-plug-http.device.yaml");
        let cases = [
            ("capability: onoff", "capability: onof", "unknown capability onof"),
            ("poll: power_state", "poll: power", "no poll named power"),
            ("kind: plug", "kind: toaster", "unknown kind toaster"),
            ("http://{host}", "http://{hostname}", "no setting named hostname"),
            (
                "every: PT30S\n    http: {method: GET, path: /cm?cmnd=Power}", // text-spaces: meant
                "every: PT0.1S\n    http: {method: GET, path: /cm?cmnd=Power}", // text-spaces: meant
                "shortest interval",
            ),
            ("turn_on:", "turn_up:", "has no command turn_up"),
            (
                "pointer: /StatusSNS/ENERGY/Power}",
                "pointer: /StatusSNS/ENERGY/Power, bit: 1}",
                "bit gives",
            ),
            (
                "path: \"/cm?cmnd=Power%20On\"",
                "path: \"/cm?cmnd={what}\"",
                "no argument or setting named what",
            ),
            ("format: 1", "format: 1\ncolour: red", "unknown field"),
        ];
        for (from, to, expect) in cases {
            assert!(text.contains(from), "{from}");
            let broken = text.replacen(from, to, 1);
            let err = parse(&broken, "test").unwrap_err().join("; ");
            assert!(err.contains(expect), "{to}: {err}");
        }
        let mqtt = example("tasmota-sensor-mqtt.device.yaml");
        let broken = mqtt.replace("topic: SENSOR, pointer: /AM2301/Temperature", "topic: SENSOR/+");
        assert!(parse(&broken, "t").unwrap_err().join(";").contains("wildcards"));
        let modbus = example("eastron-sdm120.device.yaml");
        let broken = modbus.replace("transport: tcp", "transport: rtu");
        assert!(parse(&broken, "t").unwrap_err().join(";").contains("gateway"));
        let broken = modbus.replace("type: f32, every: PT1M", "type: f32, every: PT1M, mireds: true");
        assert!(parse(&broken, "t").unwrap_err().join(";").contains("kelvin"));
    }

    #[test]
    fn a_file_replaces_a_built_in_and_broken_files_are_listed() {
        let dir = std::env::temp_dir().join(format!("described-lib-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let plug = example("tasmota-plug-http.device.yaml").replace("PT30S", "PT20S");
        std::fs::write(dir.join("my-plug.device.yaml"), plug).unwrap();
        std::fs::write(dir.join("broken.device.yaml"), "format: 1\nid: x.y\n").unwrap();
        std::fs::write(
            dir.join("lamp.device.yaml"),
            example("ikea-tradfri-bulb-ws.device.yaml"),
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "not a description").unwrap();
        let lib = Library::load(Some(&dir));
        assert_eq!(lib.models.len(), 3);
        let p = lib.get("tasmota.plug_with_energy_http").unwrap();
        assert_eq!(p.polls[0].every, Duration::from_secs(20));
        assert_eq!(p.source, "descriptions/my-plug.device.yaml");
        assert!(lib.problems.is_empty(), "{:?}", lib.problems);
        assert_eq!(lib.broken.len(), 1, "{:?}", lib.broken);
        // The row: how many, then each file with its first problem on a line of its own.
        let said = lib.not_loaded().unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines[0], "1 description not loaded:");
        assert_eq!(lines.len(), 2, "{said}");
        assert!(
            lines[1].starts_with("descriptions/broken.device.yaml: "),
            "{said}"
        );
        std::fs::write(dir.join("broken2.device.yaml"), "format: 1\nid: x.z\n").unwrap();
        let said = Library::load(Some(&dir)).not_loaded().unwrap();
        assert_eq!(said.lines().next(), Some("2 descriptions not loaded:"));
        assert_eq!(said.lines().count(), 3, "{said}");
        // Five files, one of them with a problem of the reader that runs
        // over several lines: a line for each file, and of each problem
        // only its first line.
        std::fs::write(dir.join("broken3.device.yaml"), "format: 1\nid: x.w\n").unwrap();
        std::fs::write(dir.join("broken4.device.yaml"), "format: 1\nid: x.v\n").unwrap();
        std::fs::write(
            dir.join("unreadable.device.yaml"),
            "format: 1\nid: x.u\nmodel: [Plug\nmaker: Acme\n",
        )
        .unwrap();
        let five = Library::load(Some(&dir));
        let first = &five
            .broken
            .iter()
            .find(|(f, _)| f == "unreadable.device.yaml")
            .unwrap()
            .1[0];
        assert!(
            first.contains('\n'),
            "a reader's problem of several lines: {first}"
        );
        let said = five.not_loaded().unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines.len(), 6, "{said}");
        assert_eq!(lines[0], "5 descriptions not loaded:");
        for (line, (file, why)) in lines[1..].iter().zip(&five.broken) {
            assert_eq!(
                *line,
                format!("descriptions/{file}: {}", why[0].lines().next().unwrap()),
                "{said}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
