//! HomeWizard's P1 meter (`HWE-P1`) over its local API, as HomeWizard
//! documents it (api-documentation.homewizard.com):
//!
//! - **API v2**, which HomeWizard recommends: HTTPS on port 443,
//!   `X-Api-Version: 2` with each request, `GET /api` says what it is and
//!   `GET /api/measurement` the meter's values with a token,
//!   `Authorization: Bearer <token>`. The token is made by `POST
//!   /api/user` (`{"name": "local/homesm"}`), which
//!   answers 403 `user:creation-not-enabled` until the meter's button is
//!   pressed and the token within 30 seconds of it; a token refused is 401
//!   `user:unauthorized`. The meter's own certificate is kept when it is
//!   added and no other is taken after. Found by mDNS as `_homewizard._tcp`.
//! - **API v1**, which HomeWizard phases out ("feature development has been
//!   stopped", its changelog): plain HTTP on port 80, `GET /api` and `GET
//!   /api/v1/data`, answering only once it is switched on in HomeWizard's
//!   app (Settings › Meters › the meter › Local API), else 403 with error
//!   202, "API not enabled". Found by mDNS as `_hwenergy._tcp`, whose TXT
//!   entries carry whether it is on (`api_enabled`).
//!
//! A meter that offers v2 is read by it; v1 is for firmware without it.

use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::local::{Answer, Call, Kept, Target, Trust, is_other_certificate, send};
use homesm_modkit::mdns::Answer as MdnsAnswer;
use serde_json::{Value, json};

use crate::measure::{Amount, Channel, Measurement, Phase, Registers, Source, equipment_text, meter_time};

/// API v1's mDNS service and port.
pub const SERVICE: &str = "_hwenergy._tcp.local";
pub const PORT: u16 = 80;
/// API v2's.
pub const SERVICE_V2: &str = "_homewizard._tcp.local";
pub const PORT_V2: u16 = 443;
/// The start of the name HomeSM's tokens are made for: `local/homesm-` and
/// the installation's own 8 letters and digits (`store::Private::name`), so
/// that one installation's pairing never cancels another's token.
pub const USER_PREFIX: &str = "local/homesm-";
/// The product type of the P1 meter; HomeWizard's other products (sockets,
/// kWh meters, the water meter) are not this module's.
pub const P1: &str = "HWE-P1";
/// The largest answer read.
const LIMIT: usize = 64 * 1024;
/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How a P1 meter is asked: its API v1 over plain HTTP, or v2 over HTTPS
/// with the certificate it is trusted by and HomeSM's token, once it has one.
#[derive(Clone)]
pub struct Way {
    pub target: Target,
    pub token: Option<String>,
}

impl std::fmt::Debug for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Way")
            .field("target", &self.target)
            .field("token", &self.token.as_ref().map(|_| "(kept)"))
            .finish()
    }
}

impl Way {
    pub fn v1(host: impl Into<String>, port: u16) -> Way {
        Way {
            target: Target::plain(host, port),
            token: None,
        }
    }

    pub fn v2(host: impl Into<String>, port: u16, trust: Trust, token: Option<String>) -> Way {
        Way {
            target: Target::secure(host, port, trust),
            token,
        }
    }

    pub fn is_v2(&self) -> bool {
        self.target.tls.is_some()
    }

    /// `host:port`, as people read it.
    pub fn at(&self) -> String {
        self.target.authority()
    }
}

/// What `GET /api` says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub product_type: String,
    pub product_name: String,
    /// Its serial number, also its MAC address: 12 hex digits.
    pub serial: String,
    pub firmware: String,
}

/// Why it could not be read.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// API v1 is switched off in HomeWizard's app.
    Off,
    /// API v2 refused HomeSM's token (401, `user:unauthorized`).
    Refused,
    /// API v2 makes no token until the meter's button is pressed (403,
    /// `user:creation-not-enabled`).
    NotPressed,
    /// It shows another certificate than when it was added.
    OtherCertificate,
    /// Another HomeWizard product, by its type.
    NotP1(String),
    /// Nothing answered, or not as HomeWizard's API does.
    Unreachable(String),
}

impl Failure {
    /// Whether the meter is told at once, not only after reads that fail
    /// again: it answered, and will not answer otherwise by itself.
    pub fn lasting(&self) -> bool {
        matches!(self, Failure::Off | Failure::Refused | Failure::OtherCertificate)
    }

    pub fn words(&self, at: &str) -> String {
        match self {
            Failure::Off => format!(
                "The HomeWizard P1 meter at {at} answers, but its local API is off. In the HomeWizard Energy app, open Settings › Meters › the P1 meter and turn on Local API, then try again."
            ),
            Failure::Refused => format!(
                "The HomeWizard P1 meter at {at} does not take HomeSM's key, or HomeSM has none for it: add the meter again and press its button when asked."
            ),
            Failure::NotPressed => {
                format!("The button on the HomeWizard P1 meter at {at} was not pressed in time.")
            }
            Failure::OtherCertificate => format!(
                "The HomeWizard P1 meter at {at} shows another certificate than when it was added, so it is not read: if the meter was replaced, add it again."
            ),
            Failure::NotP1(t) => {
                format!("{at} is a HomeWizard {t}, not the P1 meter: its own values are not this module's.")
            }
            Failure::Unreachable(why) => format!("Nothing answered as a HomeWizard P1 meter at {at}: {why}."),
        }
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
        .chars()
        .take(60)
        .collect()
}

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// What `GET /api` said.
pub fn info(v: &Value) -> Option<Info> {
    let i = Info {
        product_type: text(v, "product_type"),
        product_name: text(v, "product_name"),
        serial: text(v, "serial").to_ascii_lowercase(),
        firmware: text(v, "firmware_version"),
    };
    (!i.product_type.is_empty()).then_some(i)
}

/// A time HomeWizard sends: v1's number `YYMMDDhhmmss`, v2's text
/// `YYYY-MM-DDThh:mm:ss`, both the meter's own time without its zone.
fn hw_time(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_u64() {
        return meter_time(&format!("{n:012}"));
    }
    let s = v.as_str()?;
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 14 || !s.starts_with("20") {
        return None;
    }
    meter_time(&digits[2..])
}

fn kwh(v: &Value, key: &str) -> Option<f64> {
    num(v, key).map(|k| (k * 1000.0).round())
}

/// The names of a version's fields.
struct Names {
    version: &'static str,
    /// `{way}` is `import` or `export`, `{t}` a tariff.
    total: &'static str,
    tariff_total: &'static str,
    tariff: &'static str,
    power: &'static str,
    /// `{l}` is the phase, 1 to 3.
    phase_power: &'static str,
    phase_voltage: &'static str,
    phase_current: &'static str,
    demand: &'static str,
    peak: &'static str,
}

const V1: Names = Names {
    version: "smr_version",
    total: "total_power_{way}_kwh",
    tariff_total: "total_power_{way}_t{t}_kwh",
    tariff: "active_tariff",
    power: "active_power_w",
    phase_power: "active_power_l{l}_w",
    phase_voltage: "active_voltage_l{l}_v",
    phase_current: "active_current_l{l}_a",
    demand: "active_power_average_w",
    peak: "montly_power_peak_w",
};

const V2: Names = Names {
    version: "protocol_version",
    total: "energy_{way}_kwh",
    tariff_total: "energy_{way}_t{t}_kwh",
    tariff: "tariff",
    power: "power_w",
    phase_power: "power_l{l}_w",
    phase_voltage: "voltage_l{l}_v",
    phase_current: "current_l{l}_a",
    demand: "average_power_15m_w",
    peak: "monthly_power_peak_w",
};

fn registers(v: &Value, names: &Names, way: &str) -> Registers {
    let mut r = Registers {
        total: kwh(v, &names.total.replace("{way}", way)),
        tariffs: [None; 4],
    };
    for t in 1..=4 {
        let key = names
            .tariff_total
            .replace("{way}", way)
            .replace("{t}", &t.to_string());
        r.tariffs[t - 1] = kwh(v, &key);
    }
    r
}

/// What `GET /api/v1/data` said, in the catalogue's units. Every value is
/// optional: the API leaves out what the meter does not send.
pub fn measurement(v: &Value) -> Measurement {
    measurement_by(v, &V1)
}

/// What API v2's `GET /api/measurement` said, the same way.
pub fn measurement_v2(v: &Value) -> Measurement {
    measurement_by(v, &V2)
}

fn measurement_by(v: &Value, names: &Names) -> Measurement {
    let mut m = Measurement {
        source: Source::HomeWizard,
        checked: true,
        version: num(v, names.version).map(|n| {
            let n = n as u32;
            format!("{}.{}", n / 10, n % 10)
        }),
        model: Some(text(v, "meter_model")).filter(|s| !s.is_empty()),
        equipment: v
            .get("unique_id")
            .and_then(Value::as_str)
            .and_then(equipment_text),
        imported: registers(v, names, "import"),
        exported: registers(v, names, "export"),
        tariff: num(v, names.tariff),
        power: num(v, names.power).map(|w| (w * 10.0).round() / 10.0),
        demand: num(v, names.demand).map(f64::round),
        peak: num(v, names.peak).map(f64::round),
        ..Default::default()
    };
    for (i, p) in m.phases.iter_mut().enumerate() {
        let l = (i + 1).to_string();
        let key = |k: &str| k.replace("{l}", &l);
        let power = num(v, &key(names.phase_power)).map(|w| (w * 10.0).round() / 10.0);
        if power.is_some() {
            *p = Phase {
                power,
                voltage: num(v, &key(names.phase_voltage)).map(|x| (x * 10.0).round() / 10.0),
                // HomeWizard gives a current returned to the grid below zero; its
                // direction is the power's.
                current: num(v, &key(names.phase_current)).map(|x| (x.abs() * 100.0).round() / 100.0),
            };
        }
    }
    // The meters on its M-Bus: `external`, or for a firmware without it the
    // first gas meter's own fields.
    let external = v.get("external").and_then(Value::as_array);
    let mut n = 0u8;
    for e in external.into_iter().flatten() {
        // Each type as the M-Bus device type it is.
        let device_type = match e.get("type").and_then(Value::as_str) {
            Some("gas_meter") => 3,
            Some("water_meter") => 7,
            Some("heat_meter") => 4,
            Some("inlet_heat_meter") => 12,
            Some("warm_water_meter") => 6,
            _ => continue,
        };
        let unit = e.get("unit").and_then(Value::as_str).unwrap_or("m3");
        n += 1;
        if n > 4 {
            break;
        }
        m.channels.push(Channel {
            number: n,
            device_type: Some(device_type),
            id: e
                .get("unique_id")
                .and_then(Value::as_str)
                .and_then(equipment_text),
            amount: num(e, "value").and_then(|x| Amount::of(x, unit)),
            at: e.get("timestamp").and_then(hw_time),
        });
    }
    if external.is_none()
        && let Some(gas) = num(v, "total_gas_m3")
    {
        m.channels.push(Channel {
            number: 1,
            device_type: Some(3),
            id: v
                .get("gas_unique_id")
                .or_else(|| v.get("unique_gas_id"))
                .and_then(Value::as_str)
                .and_then(equipment_text),
            amount: Amount::of(gas, "m3"),
            at: v.get("gas_timestamp").and_then(hw_time),
        });
    }
    m
}

/// The error an answer names: v1's number (`{"error": {"id": 202}}`), v2's
/// word (`{"error": "user:unauthorized"}`).
fn error_of(body: Option<&Value>) -> (Option<u64>, Option<&str>) {
    let e = body.and_then(|b| b.get("error"));
    (
        e.and_then(|e| e.get("id")).and_then(Value::as_u64),
        e.and_then(Value::as_str),
    )
}

/// `call` as `w` asks it: within [`TIMEOUT`], and by v2 with its version
/// and HomeSM's token.
fn call_for(w: &Way, call: Call) -> Call {
    let mut call = call.timeout(TIMEOUT);
    if w.is_v2() {
        call = call.header("X-Api-Version", "2");
        if let Some(t) = &w.token {
            call = call.header("Authorization", format!("Bearer {t}"));
        }
    }
    call
}

async fn ask(w: &Way, call: Call) -> Result<Value, Failure> {
    let call = call_for(w, call);
    answered(w, &call.shown(), send(&w.target, &call).await)
}

/// What the meter's answer to `shown` says.
fn answered(w: &Way, shown: &str, a: std::io::Result<Answer>) -> Result<Value, Failure> {
    let a = a.map_err(|e| {
        if is_other_certificate(&e) {
            Failure::OtherCertificate
        } else {
            Failure::Unreachable(e.to_string())
        }
    })?;
    let body = a.json();
    let (id, word) = error_of(body.as_ref());
    match (a.status, w.is_v2()) {
        (200, _) => body.ok_or_else(|| Failure::Unreachable(format!("{shown} gave no JSON"))),
        (401, true) => Err(Failure::Refused),
        (403, true) if word == Some("user:creation-not-enabled") => Err(Failure::NotPressed),
        (403, false) => Err(Failure::Off),
        (_, false) if id == Some(202) => Err(Failure::Off),
        (s, _) => Err(Failure::Unreachable(format!("{shown} answered {s}"))),
    }
}

/// What it is: refuses another HomeWizard product.
pub async fn ask_info(w: &Way) -> Result<Info, Failure> {
    let v = ask(w, Call::get("/api", LIMIT)).await?;
    let i = info(&v).ok_or_else(|| Failure::Unreachable("GET /api said no product type".into()))?;
    if i.product_type != P1 {
        let shown = if i.product_name.is_empty() {
            i.product_type.clone()
        } else {
            i.product_name.clone()
        };
        return Err(Failure::NotP1(shown));
    }
    Ok(i)
}

/// The meter asked for its values again and again: by API v2 on one
/// connection kept open (its certificate pinned each time it is opened),
/// which spares the meter a TLS handshake every second; by v1 with a
/// request of its own each time.
pub struct Reader {
    pub way: Way,
    kept: Kept,
}

impl Reader {
    pub fn new(way: Way) -> Reader {
        let kept = Kept::new(way.target.clone());
        Reader { way, kept }
    }

    /// The meter's values now.
    pub async fn read(&mut self) -> Result<Measurement, Failure> {
        if !self.way.is_v2() {
            return read(&self.way).await;
        }
        let call = call_for(&self.way, Call::get("/api/measurement", LIMIT));
        let shown = call.shown();
        let a = self.kept.send(&call).await;
        answered(&self.way, &shown, a).map(|v| measurement_v2(&v))
    }
}

/// The meter's values now.
pub async fn read(w: &Way) -> Result<Measurement, Failure> {
    if w.is_v2() {
        ask(w, Call::get("/api/measurement", LIMIT))
            .await
            .map(|v| measurement_v2(&v))
    } else {
        ask(w, Call::get("/api/v1/data", LIMIT))
            .await
            .map(|v| measurement(&v))
    }
}

/// Asks API v2 for HomeSM's token, made for `name`: [`Failure::NotPressed`]
/// until the meter's button was pressed, then the token (32 hexadecimal
/// digits).
pub async fn make_token(w: &Way, name: &str) -> Result<String, Failure> {
    let v = ask(w, Call::post("/api/user", LIMIT).json(&json!({"name": name}))).await?;
    v.get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty() && t.len() <= 128 && t.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_owned)
        .ok_or_else(|| Failure::Unreachable("POST /api/user gave no token".into()))
}

/// Why API v2's port does not answer by TLS.
#[derive(Debug, Clone, PartialEq)]
pub enum NoTls {
    /// It refused the connection, or answered in something that is no TLS:
    /// a meter without API v2, which is asked by v1.
    NotThere(String),
    /// Nothing answered, or the handshake did not finish (a slow meter, a
    /// connection reset or broken off): API v2 failing, never v1's sign.
    Silent(String),
}

/// Whether API v2's port speaks TLS.
pub async fn speaks_tls(host: &str, port: u16) -> Result<(), NoTls> {
    let (trust, _) = Trust::learn();
    match homesm_modkit::local::connect(&Target::secure(host, port, trust)).await {
        Ok(_) => Ok(()),
        Err(e) => {
            let why = e.to_string();
            // A connection closed during the handshake is v2 failing.
            let not_there = matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::InvalidData
            );
            Err(if not_there {
                NoTls::NotThere(why)
            } else {
                NoTls::Silent(why)
            })
        }
    }
}

/// What a failure of API v2 is said as: it answered, but not as it should.
pub fn v2_failed(e: &Failure, at: &str) -> String {
    match e {
        Failure::Unreachable(why) => {
            format!("The HomeWizard P1 meter at {at} answers by its API v2, which failed: {why}.")
        }
        other => other.words(at),
    }
}

/// A P1 meter that answered the mDNS search.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub host: String,
    pub port: u16,
    pub serial: String,
    pub name: String,
    /// Its TXT entry `api_enabled`: false when API v1 is off.
    pub api: Option<bool>,
    /// It answered as `_homewizard._tcp`: API v2.
    pub v2: bool,
}

/// An mDNS answer of a HomeWizard P1 meter, by API v2's service or v1's;
/// other products are left out.
pub fn found(from: IpAddr, a: &MdnsAnswer) -> Option<(String, Found)> {
    let (i, v2) = match a.first(SERVICE_V2) {
        Some(i) => (i, true),
        None => (a.first(SERVICE)?, false),
    };
    let product = i.txt.get("product_type").map(String::as_str).unwrap_or_default();
    if !product.is_empty() && product != P1 {
        return None;
    }
    let ip = a.ipv4(from)?;
    let serial = i
        .txt
        .get("serial")
        .cloned()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let name = i
        .txt
        .get("product_name")
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| i.name.clone());
    let api = if v2 {
        Some(true)
    } else {
        i.txt.get("api_enabled").map(|v| v == "1")
    };
    let key = if serial.is_empty() {
        ip.to_string()
    } else {
        serial.clone()
    };
    Some((
        format!("{key} {}", if v2 { 2 } else { 1 }),
        Found {
            host: ip.to_string(),
            port: i.port.unwrap_or(if v2 { PORT_V2 } else { PORT }),
            serial,
            name,
            api,
            v2,
        },
    ))
}

/// The meters found, a meter that answered both ways once, by API v2.
pub fn by_v2(all: Vec<Found>) -> Vec<Found> {
    let v2: Vec<(String, String)> = all
        .iter()
        .filter(|f| f.v2)
        .map(|f| (f.serial.clone(), f.host.clone()))
        .collect();
    all.into_iter()
        .filter(|f| {
            f.v2 || !v2.iter().any(|(s, h)| {
                if f.serial.is_empty() {
                    *h == f.host
                } else {
                    *s == f.serial
                }
            })
        })
        .collect()
}

/// Finds P1 meters with one mDNS question.
pub async fn search(wait: Duration) -> Vec<Found> {
    let all = homesm_modkit::mdns::discover(&[SERVICE_V2, SERVICE], wait, found)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        });
    by_v2(all)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::measure::Medium;
    use homesm_base::time::parse_rfc3339;
    use homesm_modkit::mdns;
    use serde_json::json;

    /// HomeWizard's documented answer of a three-phase meter with gas and water.
    pub fn three_phase() -> Value {
        json!({
           "wifi_ssid": "My Wi-Fi",
           "wifi_strength": 100,
           "smr_version": 50,
           "meter_model": "ISKRA  2M550T-101",
           "unique_id": "00112233445566778899AABBCCDDEEFF",
           "active_tariff": 2,
           "total_power_import_kwh": 13779.338,
           "total_power_import_t1_kwh": 10830.511,
           "total_power_import_t2_kwh": 2948.827,
           "total_power_export_kwh": 0,
           "total_power_export_t1_kwh": 0,
           "total_power_export_t2_kwh": 0,
           "active_power_w": -543,
           "active_power_l1_w": -676,
           "active_power_l2_w": 133,
           "active_power_l3_w": 0,
           "active_current_l1_a": -4,
           "active_current_l2_a": 2,
           "active_current_l3_a": 0,
           "voltage_sag_l1_count": 1,
           "voltage_sag_l2_count": 1,
           "voltage_sag_l3_count": 0,
           "voltage_swell_l1_count": 0,
           "voltage_swell_l2_count": 0,
           "voltage_swell_l3_count": 0,
           "any_power_fail_count": 4,
           "long_power_fail_count": 5,
           "total_gas_m3": 2569.646,
           "gas_timestamp": 210606140010u64,
           "gas_unique_id": "FFEEDDCCBBAA99887766554433221100",
           "active_power_average_w": 123.000,
           "montly_power_peak_w": 1111.000,
           "montly_power_peak_timestamp": 230101080010u64,
           "external": [
              {
                 "unique_id": "FFEEDDCCBBAA99887766554433221100",
                 "type": "gas_meter",
                 "timestamp": 210606140010u64,
                 "value": 2569.646,
                 "unit": "m3"
              },
              {
                 "unique_id": "ABCDEF0123456789ABCDEF0123456789",
                 "type": "water_meter",
                 "timestamp": 210606140015u64,
                 "value": 123.456,
                 "unit": "m3"
              }
           ]
        })
    }

    #[test]
    fn the_documented_three_phase_answer() {
        let m = measurement(&three_phase());
        assert_eq!(m.source, Source::HomeWizard);
        assert_eq!(m.version.as_deref(), Some("5.0"));
        assert_eq!(m.model.as_deref(), Some("ISKRA 2M550T-101"));
        // Its unique id is the meter's equipment id as DSMR sends it.
        assert_eq!(m.equipment.as_deref(), Some("00112233445566778899AABBCCDDEEFF"));
        let seen = m.imported.mask();
        assert_eq!(m.imported.energy(seen), Some(13_779_338.0));
        assert_eq!(m.exported.energy(m.exported.mask()), Some(0.0));
        assert_eq!(m.tariff, Some(2.0));
        assert_eq!(m.power, Some(-543.0));
        assert_eq!(
            m.phases.map(|p| (p.power, p.current)),
            [
                (Some(-676.0), Some(4.0)),
                (Some(133.0), Some(2.0)),
                (Some(0.0), Some(0.0))
            ]
        );
        assert_eq!((m.demand, m.peak), (Some(123.0), Some(1111.0)));
        let gas = &m.channels[0];
        assert_eq!(gas.medium(), Some(Medium::Gas));
        assert_eq!(gas.value(), Some(2_569_646.0));
        // 14:00:10 in June: summer time.
        assert_eq!(gas.at, parse_rfc3339("2021-06-06T12:00:10Z"));
        let water = &m.channels[1];
        assert_eq!(water.medium(), Some(Medium::Water));
        assert_eq!(water.value(), Some(123_456.0));
        assert_eq!(water.at, parse_rfc3339("2021-06-06T12:00:15Z"));
    }

    #[test]
    fn the_documented_one_phase_answer_and_an_old_gas_field() {
        let m = measurement(&json!({
           "smr_version": 50,
           "meter_model": "ISKRA  2M550T-101",
           "wifi_ssid": "My Wi-Fi",
           "wifi_strength": 100,
           "total_power_import_t1_kwh": 10830.511,
           "total_power_import_t2_kwh": 2948.827,
           "total_power_export_t1_kwh": 1285.951,
           "total_power_export_t2_kwh": 2876.51,
           "active_power_w": -678,
           "active_power_l1_w": -676
        }));
        assert_eq!(m.imported.energy(m.imported.mask()), Some(13_779_338.0));
        assert_eq!(m.exported.energy(m.exported.mask()), Some(4_162_461.0));
        assert_eq!(m.phases[0].power, Some(-676.0));
        assert!(m.phases[1].is_empty());
        assert!(m.channels.is_empty());
        let old = measurement(&json!({"total_gas_m3": 1.5, "gas_timestamp": 211201120000u64}));
        assert_eq!(old.channels[0].value(), Some(1500.0));
        assert_eq!(old.channels[0].at, parse_rfc3339("2021-12-01T11:00:00Z"));
    }

    /// HomeWizard numbers its M-Bus meters by their place in `external`: a
    /// meter keeps its part by its own id when the list's order changes, when
    /// another is left out of an answer, and a new meter in place of one gone
    /// takes the old one's part.
    #[test]
    fn m_bus_meters_keep_their_parts_whatever_their_place() {
        use crate::meter::{Meter, Seen};
        use homesm_base::Data;
        use homesm_protocol::Availability;
        let names = |m: &Meter| -> Vec<String> {
            m.describe(Availability::Online)
                .parts
                .iter()
                .map(|p| p.part.clone())
                .collect()
        };
        let volumes = |u: &crate::meter::Update| -> Vec<(String, f64)> {
            u.readings
                .iter()
                .filter(|r| r.value == "volume")
                .map(|r| {
                    let Data::Number(n) = r.data else { panic!("{r:?}") };
                    (r.part.clone(), n)
                })
                .collect()
        };
        let entry = |id: &str, kind: &str, value: f64| json!({"unique_id": id, "type": kind, "timestamp": 210606140010u64, "value": value, "unit": "m3"});
        let gas = "FFEEDDCCBBAA99887766554433221100";
        let water = "ABCDEF0123456789ABCDEF0123456789";
        let mut v = three_phase();
        let mut meter = Meter::new("p1_h", Seen::default(), "homewizard:3c39e7aabbcc");
        meter.update(&measurement(&v), 0);
        let parts = names(&meter);
        assert_eq!(
            parts,
            ["grid", "l1", "l2", "l3", "gas", "water", "demand", "peak"]
        );

        // The other order.
        v["external"] = json!([
            entry(water, "water_meter", 124.0),
            entry(gas, "gas_meter", 2570.0)
        ]);
        let u = meter.update(&measurement(&v), 1000);
        assert!(
            u.described.is_none() && !u.seen_changed,
            "{:?}",
            meter.seen.channels
        );
        assert_eq!(names(&meter), parts);
        let mut got = volumes(&u);
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            got,
            [("gas".to_owned(), 2_570_000.0), ("water".to_owned(), 124_000.0)]
        );

        // The gas meter left out of one answer.
        v["external"] = json!([entry(water, "water_meter", 125.0)]);
        let u = meter.update(&measurement(&v), 2000);
        assert!(u.described.is_none() && !u.seen_changed);
        assert_eq!(volumes(&u), [("water".to_owned(), 125_000.0)]);

        // The water meter replaced: the new one, first in the list, goes on
        // in the old one's part.
        let new = "0123456789ABCDEF0123456789ABCDEF";
        v["external"] = json!([entry(new, "water_meter", 0.5), entry(gas, "gas_meter", 2571.0)]);
        let u = meter.update(&measurement(&v), 3000);
        assert!(u.described.is_none(), "{:?}", meter.seen.channels);
        assert_eq!(names(&meter), parts);
        let mut got = volumes(&u);
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            got,
            [("gas".to_owned(), 2_571_000.0), ("water".to_owned(), 500.0)]
        );
        let ids: Vec<&str> = meter.seen.channels.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, [gas, new]);

        // A second water meter beside it is a part of its own.
        v["external"] = json!([
            entry(new, "water_meter", 0.6),
            entry(gas, "gas_meter", 2571.0),
            entry(water, "water_meter", 126.0)
        ]);
        let u = meter.update(&measurement(&v), 4000);
        assert!(u.described.is_some());
        assert_eq!(
            names(&meter),
            [
                "grid", "l1", "l2", "l3", "gas", "water", "water_2", "demand", "peak"
            ]
        );
        assert!(volumes(&u).contains(&("water_2".to_owned(), 126_000.0)));
    }

    /// HomeWizard's other `external` types, with the units its pages give
    /// as examples (`m3`, `GJ`): a heat meter, a heat meter at the inlet and
    /// a warm water meter, each the M-Bus meter it is.
    #[test]
    fn heat_and_warm_water_meters_in_external() {
        use crate::meter::{Meter, Seen};
        use homesm_base::Data;
        use homesm_protocol::Availability;
        let mut v = three_phase();
        v["external"] = json!([
            {"unique_id": "4730303431303032333435363738393031", "type": "heat_meter",
             "timestamp": 210606140010u64, "value": 12.345, "unit": "GJ"},
            {"unique_id": "5730303631303032333435363738393031", "type": "warm_water_meter",
             "timestamp": 210606140015u64, "value": 3.21, "unit": "m3"},
            {"unique_id": "4830313231303032333435363738393031", "type": "inlet_heat_meter",
             "timestamp": 210606140020u64, "value": 1.5, "unit": "GJ"},
            {"unique_id": "5830393931303032333435363738393031", "type": "a_new_meter",
             "timestamp": 210606140020u64, "value": 1.0, "unit": "m3"}
        ]);
        let m = measurement(&v);
        let got: Vec<(Option<Medium>, Option<f64>)> =
            m.channels.iter().map(|c| (c.medium(), c.value())).collect();
        assert_eq!(
            got,
            [
                (Some(Medium::Heat), Some(3_429_166.667)),
                (Some(Medium::WarmWater), Some(3210.0)),
                (Some(Medium::Heat), Some(416_666.667))
            ]
        );
        let mut meter = Meter::new("p1_h", Seen::default(), "homewizard:3c39e7aabbcc");
        let u = meter.update(&m, 0);
        let names: Vec<String> = meter
            .describe(Availability::Online)
            .parts
            .iter()
            .map(|p| p.part.clone())
            .collect();
        assert_eq!(
            names,
            [
                "grid",
                "l1",
                "l2",
                "l3",
                "heat",
                "warm_water",
                "heat_2",
                "demand",
                "peak"
            ]
        );
        let of = |part: &str| {
            u.readings
                .iter()
                .find(|r| r.part == part)
                .map(|r| (r.capability.clone(), r.value.clone(), r.data.clone()))
        };
        assert_eq!(
            of("heat"),
            Some(("heat_meter".into(), "energy".into(), Data::Number(3_429_166.667)))
        );
        assert_eq!(
            of("warm_water"),
            Some(("water_meter".into(), "volume".into(), Data::Number(3210.0)))
        );
        assert_eq!(
            of("heat_2"),
            Some(("heat_meter".into(), "energy".into(), Data::Number(416_666.667)))
        );
        // A heat meter in a unit that is not energy is not read.
        v["external"] = json!([{"type": "heat_meter", "value": 1.0, "unit": "m3", "unique_id": "AA"}]);
        assert_eq!(measurement(&v).channels[0].value(), None);
    }

    /// A port that refuses the connection, or answers in plain HTTP, has no
    /// API v2; one that takes the connection and does not finish TLS (a
    /// slow meter) is v2 failing, not a meter of v1.
    #[tokio::test(flavor = "current_thread")]
    async fn only_a_refusal_or_a_reply_that_is_no_tls_is_no_v2() {
        use tokio::io::AsyncWriteExt;
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(matches!(
            speaks_tls("127.0.0.1", port).await,
            Err(NoTls::NotThere(_))
        ));
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = http.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = http.accept().await {
                let _ = s
                    .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                    .await;
                let _ = s.shutdown().await;
            }
        });
        assert!(matches!(
            speaks_tls("127.0.0.1", port).await,
            Err(NoTls::NotThere(_))
        ));
        let slow = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = slow.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = slow.accept().await {
                held.push(s);
            }
        });
        assert!(matches!(
            speaks_tls("127.0.0.1", port).await,
            Err(NoTls::Silent(_))
        ));
    }

    /// A port that takes the connection and closes it during the handshake
    /// (a meter busy or restarting) is v2 failing, not a meter of v1.
    #[tokio::test(flavor = "current_thread")]
    async fn a_connection_closed_during_the_handshake_is_v2_failing() {
        let closing = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closing.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut s, _)) = closing.accept().await {
                // The client's hello read, the connection is closed cleanly.
                let mut hello = [0u8; 4096];
                let _ = s.read(&mut hello).await;
                let _ = s.shutdown().await;
                let _ = s.read_to_end(&mut Vec::new()).await;
            }
        });
        let r = speaks_tls("127.0.0.1", port).await;
        assert!(matches!(r, Err(NoTls::Silent(_))), "{r:?}");
    }

    #[test]
    fn what_it_is() {
        let i = info(
            &json!({"product_type": "HWE-P1", "product_name": "P1 Meter", "serial": "3c39e7aabbcc",
            "firmware_version": "5.18", "api_version": "v1"}),
        )
        .unwrap();
        assert_eq!(i.serial, "3c39e7aabbcc");
        assert_eq!(i.firmware, "5.18");
        assert!(Failure::Off.words("192.168.1.30").contains("Local API"));
    }

    #[test]
    fn p1_meters_are_found_and_other_products_are_not() {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 30));
        let txt = [
            "api_enabled=0",
            "path=/api/v1",
            "serial=3C39E7AABBCC",
            "product_name=P1 meter",
            "product_type=HWE-P1",
        ];
        let p = mdns::build::answer(SERVICE, "p1meter-AABBCC", 80, &txt, [192, 168, 1, 30]);
        let a = mdns::parse(&p, &[SERVICE]).unwrap();
        let (key, f) = found(from, &a).unwrap();
        assert_eq!(key, "3c39e7aabbcc 1");
        assert_eq!(f.host, "192.168.1.30");
        assert_eq!(f.name, "P1 meter");
        assert_eq!(f.api, Some(false));
        assert!(!f.v2);
        let socket = mdns::build::answer(
            SERVICE,
            "energysocket-112233",
            80,
            &["product_type=HWE-SKT", "serial=3c39e7112233"],
            [192, 168, 1, 31],
        );
        let a = mdns::parse(&socket, &[SERVICE]).unwrap();
        assert!(found(from, &a).is_none());
    }

    /// API v2's documented answer of a three-phase meter with gas and water
    /// (its `unique_id`s replaced by ids of this test's own).
    #[test]
    fn the_documented_v2_answer() {
        let m = measurement_v2(&json!({
           "protocol_version": 50,
           "meter_model": "ISKRA  2M550T-101",
           "unique_id": "4530303331303032333435363738393331",
           "timestamp": "2024-06-28T14:12:34",
           "tariff": 2,
           "energy_import_kwh": 13779.338,
           "energy_import_t1_kwh": 10830.511,
           "energy_import_t2_kwh": 2948.827,
           "energy_export_kwh": 0,
           "energy_export_t1_kwh": 0,
           "energy_export_t2_kwh": 0,
           "power_w": -543,
           "power_l1_w": -676,
           "power_l2_w": 133,
           "power_l3_w": 0,
           "current_a": 6,
           "current_l1_a": -4,
           "current_l2_a": 2,
           "current_l3_a": 0,
           "voltage_sag_l1_count": 1,
           "voltage_sag_l2_count": 1,
           "voltage_sag_l3_count": 0,
           "voltage_swell_l1_count": 0,
           "voltage_swell_l2_count": 0,
           "voltage_swell_l3_count": 0,
           "any_power_fail_count": 4,
           "long_power_fail_count": 5,
           "average_power_15m_w": 123.000,
           "monthly_power_peak_w": 1111.000,
           "monthly_power_peak_timestamp": "2024-06-04T10:11:22",
           "external": [
              {"unique_id": "4730303331303032333435363738393031", "type": "gas_meter",
               "timestamp": "2024-06-28T14:00:00", "value": 2569.646, "unit": "m3"},
              {"unique_id": "5730303731303032333435363738393031", "type": "water_meter",
               "timestamp": "2024-06-28T14:05:00", "value": 123.456, "unit": "m3"}
           ]
        }));
        assert_eq!(m.source, Source::HomeWizard);
        assert_eq!(m.version.as_deref(), Some("5.0"));
        assert_eq!(m.model.as_deref(), Some("ISKRA 2M550T-101"));
        assert_eq!(m.equipment.as_deref(), Some("E0031002345678931"));
        assert_eq!(m.imported.energy(m.imported.mask()), Some(13_779_338.0));
        assert_eq!(m.exported.energy(m.exported.mask()), Some(0.0));
        assert_eq!(m.tariff, Some(2.0));
        assert_eq!(m.power, Some(-543.0));
        assert_eq!(
            m.phases.map(|p| (p.power, p.current)),
            [
                (Some(-676.0), Some(4.0)),
                (Some(133.0), Some(2.0)),
                (Some(0.0), Some(0.0))
            ]
        );
        assert_eq!((m.demand, m.peak), (Some(123.0), Some(1111.0)));
        let gas = &m.channels[0];
        assert_eq!(
            (gas.medium(), gas.value()),
            (Some(Medium::Gas), Some(2_569_646.0))
        );
        assert_eq!(gas.id.as_deref(), Some("G0031002345678901"));
        // 14:00 in June, the meter's summer time.
        assert_eq!(gas.at, parse_rfc3339("2024-06-28T12:00:00Z"));
        let water = &m.channels[1];
        assert_eq!(
            (water.medium(), water.value()),
            (Some(Medium::Water), Some(123_456.0))
        );
        assert_eq!(water.at, parse_rfc3339("2024-06-28T12:05:00Z"));
        // The one-phase example: tariffs alone.
        let m = measurement_v2(&json!({"protocol_version": 50, "energy_import_t1_kwh": 10830.511,
            "energy_import_t2_kwh": 2948.827, "energy_export_t1_kwh": 1285.951,
            "energy_export_t2_kwh": 2876.51, "power_w": -678, "power_l1_w": -676}));
        assert_eq!(m.imported.energy(m.imported.mask()), Some(13_779_338.0));
        assert_eq!(m.exported.energy(m.exported.mask()), Some(4_162_461.0));
        assert!(m.phases[1].is_empty());
        // v1's fields are not v2's.
        assert!(measurement_v2(&three_phase()).power.is_none());
    }

    /// A meter answers API v2's service with its id for the certificate;
    /// one that answers both ways is listed once, by v2.
    #[test]
    fn a_p1_meter_found_by_api_v2() {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 30));
        let txt = [
            "api_version=2.0.0",
            "id=appliance/p1dongle/5c2fafaabbcc",
            "serial=5c2fafaabbcc",
            "product_name=P1 meter",
            "product_type=HWE-P1",
        ];
        let p = mdns::build::answer(SERVICE_V2, "p1meter-AABBCC", 443, &txt, [192, 168, 1, 30]);
        let a = mdns::parse(&p, &[SERVICE_V2, SERVICE]).unwrap();
        let (key, f) = found(from, &a).unwrap();
        assert_eq!(key, "5c2fafaabbcc 2");
        assert_eq!((f.port, f.v2, f.api), (443, true, Some(true)));
        let v1 = Found {
            port: 80,
            v2: false,
            api: Some(false),
            ..f.clone()
        };
        let other = Found {
            serial: "5c2fafaa0001".into(),
            host: "192.168.1.31".into(),
            ..v1.clone()
        };
        assert_eq!(by_v2(vec![v1, f.clone(), other.clone()]), [f, other]);
    }

    #[test]
    fn v2_times_are_the_meter_s_own() {
        assert_eq!(
            hw_time(&json!("2024-01-15T08:00:00")),
            parse_rfc3339("2024-01-15T07:00:00Z")
        );
        assert_eq!(
            hw_time(&json!(240115080000u64)),
            parse_rfc3339("2024-01-15T07:00:00Z")
        );
        assert_eq!(hw_time(&json!("yesterday")), None);
    }
}
