//! Volvo Cars' Connected Vehicle API v2, Location API v1 and Energy API v2
//! (developer.volvocars.com).
//!
//! - **Signing in:** OAuth 2.0 with PKCE on Volvo's sign-in server
//!   (`auth.volvocars.com`), the client's secret as HTTP Basic; refresh
//!   tokens rotate. Every API request also carries the application's key
//!   (`vcc-api-key`).
//! - **Reading:** the doors and the central lock, the windows, the
//!   odometer, the distance to empty, the place and, for a car with a
//!   battery, its energy state: charge, range, charging, power, target,
//!   time to target.
//! - **Commands:** lock and unlock, confirmed by the central lock read
//!   again; climatization start and stop, which Volvo carries out but gives
//!   no state of, so they end `sent`. Volvo has no charging commands.

use homesm_modkit::https::{Client, Request};
use homesm_oauth::oauth::{App, SecretIn, Tokens};
use homesm_protocol::OpState;
use serde_json::{Value as Json, json};
use tokio::time::Instant;

use crate::brands::{Found, Read, Sent};
use crate::car::{self, ChargeState, Cmd, Status, length, num};
use crate::session::{ApiError, Kind, LIMIT, Session};
use crate::store::Car;

pub const AUTH: &str = "https://auth.volvocars.com";
pub const API: &str = "https://api.volvocars.com";
const REALM: &str = "/realms/volvocars/protocol/openid-connect";
const CV: &str = "/connected-vehicle/v2/vehicles";
pub const SCOPES: [&str; 14] = [
    "openid",
    "conve:vehicle_relation",
    "conve:doors_status",
    "conve:lock_status",
    "conve:windows_status",
    "conve:odometer_status",
    "conve:fuel_status",
    "conve:battery_charge_level",
    "conve:trip_statistics",
    "conve:lock",
    "conve:unlock",
    "conve:climatization_start_stop",
    "location:read",
    "energy:state:read",
];

pub fn app(s: &Session) -> App {
    App {
        maker: "Volvo",
        client_id: s.reg.client_id.clone(),
        client_secret: s.reg.client_secret.clone(),
        secret_in: SecretIn::Basic,
        authorize_url: s.url(AUTH, &format!("{REALM}/auth")),
        token_url: s.url(AUTH, &format!("{REALM}/token")),
        device_url: None,
        redirect_uri: s.redirect.clone(),
        scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
    }
}

pub async fn renew(s: &mut Session, c: &Client) -> Result<Tokens, ApiError> {
    let Some(r) = s.tokens.as_ref().and_then(|t| t.refresh.clone()) else {
        return Err(ApiError::SignedOut("Volvo gave no refresh token".into()));
    };
    Ok(app(s).refresh(c, &r).await?)
}

fn get(s: &Session, path: &str) -> Request {
    let mut r = Request::get(s.url(API, path), LIMIT).accept("application/json");
    if let Some(k) = &s.reg.api_key {
        r = r.header("vcc-api-key", k.expose());
    }
    r
}

/// An answer, or none where Volvo does not give this car that part (a
/// refusal of one part does not stop the others).
async fn part(s: &mut Session, c: &Client, path: &str) -> Result<Option<Json>, ApiError> {
    let req = get(s, path);
    match s.json(c, req, Kind::Data).await {
        Ok(v) => Ok(Some(v)),
        Err(ApiError::Refused { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The model and the fuel from a car's details.
pub fn details(v: &Json) -> (Option<String>, Option<String>) {
    let d = v.get("data").unwrap_or(v);
    (
        d.pointer("/descriptions/model")
            .and_then(Json::as_str)
            .map(str::to_owned),
        d.get("fuelType").and_then(Json::as_str).map(str::to_owned),
    )
}

/// The features from the commands Volvo lists for a car.
pub fn features(v: Option<&Json>) -> Vec<&'static str> {
    let Some(list) = v.and_then(|v| v.get("data")).and_then(Json::as_array) else {
        return vec!["lock", "climate"];
    };
    let has = |c: &str| {
        list.iter()
            .any(|x| x.get("command").and_then(Json::as_str) == Some(c))
    };
    let mut f = Vec::new();
    if has("LOCK") && has("UNLOCK") {
        f.push("lock");
    }
    if has("CLIMATIZATION_START") && has("CLIMATIZATION_STOP") {
        f.push("climate");
    }
    f
}

pub async fn list(s: &mut Session, c: &Client) -> Result<Vec<Found>, ApiError> {
    let req = get(s, CV);
    let v = s.json(c, req, Kind::Data).await?;
    let vins: Vec<String> = v
        .get("data")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| car::vin(x.get("vin")?.as_str()?))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for vin in vins {
        let (model, fuel) = part(s, c, &format!("{CV}/{vin}"))
            .await?
            .map(|v| details(&v))
            .unwrap_or_default();
        let cmds = part(s, c, &format!("{CV}/{vin}/commands")).await?;
        out.push(Found {
            maker_id: String::new(),
            maker: "Volvo".into(),
            model,
            name: None,
            features: features(cmds.as_ref()),
            extra: json!({ "fuel": fuel }),
            vin,
        });
    }
    Ok(out)
}

fn stamp(v: &Json, at: &mut Option<i64>) {
    if let Some(t) = car::instant(v.get("timestamp").or_else(|| v.get("updatedAt"))) {
        *at = Some(at.map_or(t, |a| a.max(t)));
    }
}

/// `{"value": …}` of a field, where its status (Energy API) is OK.
fn field<'a>(o: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    let f = o?.get(key)?;
    if f.get("status").and_then(Json::as_str).is_some_and(|s| s != "OK") {
        return None;
    }
    Some(f)
}

fn word(o: Option<&Json>, key: &str) -> Option<String> {
    field(o, key)?.get("value")?.as_str().map(str::to_owned)
}

fn open_any(o: Option<&Json>, keys: &[&str], at: &mut Option<i64>) -> Option<bool> {
    let mut seen = None;
    for k in keys {
        let Some(f) = field(o, k) else { continue };
        stamp(f, at);
        match f.get("value").and_then(Json::as_str) {
            Some("OPEN" | "AJAR") => seen = Some(true),
            Some("CLOSED") if seen.is_none() => seen = Some(false),
            _ => {}
        }
    }
    seen
}

fn len(f: Option<&Json>) -> Option<f64> {
    let f = f?;
    length(
        num(f.get("value"))?,
        f.get("unit").and_then(Json::as_str).unwrap_or("km"),
    )
}

/// The answers of one read, by part.
#[derive(Debug, Default)]
pub struct Parts {
    pub doors: Option<Json>,
    pub windows: Option<Json>,
    pub odometer: Option<Json>,
    pub statistics: Option<Json>,
    pub location: Option<Json>,
    pub energy: Option<Json>,
    pub fuel: Option<Json>,
}

/// The vehicle values of Volvo's answers: km and miles to metres.
pub fn status(p: &Parts) -> Status {
    let mut at = None;
    let data = |v: &Option<Json>| v.as_ref().map(|v| v.get("data").cloned().unwrap_or(v.clone()));
    let doors = data(&p.doors);
    let windows = data(&p.windows);
    let stats = data(&p.statistics);
    let energy = p.energy.clone();
    let mut s = Status::default();
    if let Some(l) = field(doors.as_ref(), "centralLock") {
        stamp(l, &mut at);
        s.locked = match l.get("value").and_then(Json::as_str) {
            Some("LOCKED") => Some(true),
            Some("UNLOCKED") => Some(false),
            _ => None,
        };
    }
    s.doors_open = open_any(
        doors.as_ref(),
        &[
            "frontLeftDoor",
            "frontRightDoor",
            "rearLeftDoor",
            "rearRightDoor",
            "hood",
            "tailgate",
        ],
        &mut at,
    );
    s.windows_open = open_any(
        windows.as_ref(),
        &[
            "frontLeftWindow",
            "frontRightWindow",
            "rearLeftWindow",
            "rearRightWindow",
            "sunroof",
        ],
        &mut at,
    );
    if let Some(o) = data(&p.odometer).as_ref().and_then(|d| d.get("odometer")) {
        stamp(o, &mut at);
        s.odometer = len(Some(o));
    }
    let e = energy.as_ref();
    s.charge_level = field(e, "batteryChargeLevel").and_then(|f| num(f.get("value")));
    if s.charge_level.is_none() {
        s.charge_level = data(&p.fuel)
            .as_ref()
            .and_then(|f| f.get("batteryChargeLevel"))
            .and_then(|f| num(f.get("value")));
    }
    s.range = len(field(e, "electricRange"))
        .or_else(|| len(stats.as_ref().and_then(|v| v.get("distanceToEmptyBattery"))))
        .or_else(|| len(stats.as_ref().and_then(|v| v.get("distanceToEmptyTank"))));
    let plugged = word(e, "chargerConnectionStatus");
    s.charging = match (word(e, "chargingStatus").as_deref(), plugged.as_deref()) {
        (_, Some("FAULT")) | (Some("ERROR"), _) => Some(ChargeState::Error),
        (Some("CHARGING"), _) => Some(ChargeState::Charging),
        (Some("DONE"), _) => Some(ChargeState::Complete),
        (_, Some("DISCONNECTED")) => Some(ChargeState::Disconnected),
        (_, Some("CONNECTED")) => Some(ChargeState::Plugged),
        _ => None,
    };
    s.charge_power = field(e, "chargingPower").and_then(|f| {
        car::power(
            num(f.get("value"))?,
            f.get("unit").and_then(Json::as_str).unwrap_or("watts"),
        )
    });
    s.charge_limit = field(e, "targetBatteryChargeLevel").and_then(|f| num(f.get("value")));
    if let Some(f) = field(e, "estimatedChargingTimeToTargetBatteryChargeLevel")
        && s.charging == Some(ChargeState::Charging)
        && let (Some(m), Some(t)) = (num(f.get("value")), car::instant(f.get("updatedAt")))
        && m > 0.0
    {
        s.charge_ends_at = Some(t.saturating_add((m * 60_000.0) as i64));
    }
    for k in ["batteryChargeLevel", "electricRange", "chargingStatus"] {
        if let Some(f) = field(e, k) {
            stamp(f, &mut at);
        }
    }
    if let Some(loc) = data(&p.location)
        && let Some(c) = loc.pointer("/geometry/coordinates").and_then(Json::as_array)
    {
        s.longitude = num(c.first());
        s.latitude = num(c.get(1));
    }
    s.at = at;
    s
}

pub async fn read(s: &mut Session, c: &Client, car: &Car) -> Result<Read, ApiError> {
    let vin = &car.vin;
    let electric = car
        .extra
        .get("fuel")
        .and_then(Json::as_str)
        .is_none_or(|f| f.contains("ELECTRIC"));
    let mut p = Parts {
        doors: part(s, c, &format!("{CV}/{vin}/doors")).await?,
        windows: part(s, c, &format!("{CV}/{vin}/windows")).await?,
        odometer: part(s, c, &format!("{CV}/{vin}/odometer")).await?,
        statistics: part(s, c, &format!("{CV}/{vin}/statistics")).await?,
        location: part(s, c, &format!("/location/v1/vehicles/{vin}/location")).await?,
        ..Parts::default()
    };
    if electric {
        p.energy = part(s, c, &format!("/energy/v2/vehicles/{vin}/state")).await?;
        if p.energy.is_none() {
            p.fuel = part(s, c, &format!("{CV}/{vin}/fuel")).await?;
        }
    }
    Ok(Read {
        status: status(&p),
        online: None,
        extra: None,
    })
}

/// What `invokeStatus` means.
pub fn outcome(cmd: Cmd, v: &Json) -> Sent {
    let st = v
        .pointer("/data/invokeStatus")
        .and_then(Json::as_str)
        .unwrap_or("UNKNOWN");
    let fail = |why: &str| Sent::Done(OpState::Failed, why.to_owned());
    match st {
        "COMPLETED" | "SUCCESS" | "DELIVERED" | "RUNNING" | "WAITING" => {
            Sent::Accepted(format!("Volvo said the car took it ({st})"))
        }
        "UNABLE_TO_LOCK_DOOR_OPEN" => fail("The car could not lock: a door is open"),
        "VEHICLE_IN_SLEEP" => fail("The car is asleep and did not take it"),
        "CAR_OFFLINE" | "CONNECTION_FAILURE" => fail("The car could not be reached"),
        "TIMEOUT" => fail("The car did not answer Volvo in time"),
        "NOT_ALLOWED_PRIVACY_ENABLED" => fail("The car's privacy setting does not allow it"),
        "NOT_ALLOWED_WRONG_USAGE_MODE" => fail("The car does not allow it while in use"),
        "REJECTED" | "CAR_ERROR" => fail(&format!("The car refused it ({st})")),
        other => {
            let _ = cmd;
            fail(&format!("Volvo said: {other}"))
        }
    }
}

pub async fn command(
    s: &mut Session,
    c: &Client,
    car: &Car,
    cmd: Cmd,
    _until: Instant,
) -> Result<Sent, ApiError> {
    let name = match cmd {
        Cmd::Lock => "lock",
        Cmd::Unlock => "unlock",
        Cmd::ClimateOn => "climatization-start",
        Cmd::ClimateOff => "climatization-stop",
        _ => {
            return Ok(Sent::Done(OpState::Failed, "Volvo has no such command".into()));
        }
    };
    let mut req = Request::post(s.url(API, &format!("{CV}/{}/commands/{name}", car.vin)), LIMIT)
        .accept("application/json")
        .json(&json!({}));
    if let Some(k) = &s.reg.api_key {
        req = req.header("vcc-api-key", k.expose());
    }
    let v = s.json(c, req, Kind::Command).await?;
    Ok(outcome(cmd, &v))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn f(name: &str) -> Json {
        serde_json::from_str(match name {
            "vehicle" => include_str!("../fixtures/volvo/vehicle.json"),
            "commands" => include_str!("../fixtures/volvo/commands.json"),
            "doors" => include_str!("../fixtures/volvo/doors.json"),
            "windows" => include_str!("../fixtures/volvo/windows.json"),
            "odometer" => include_str!("../fixtures/volvo/odometer.json"),
            "statistics" => include_str!("../fixtures/volvo/statistics.json"),
            "location" => include_str!("../fixtures/volvo/location.json"),
            "energy" => include_str!("../fixtures/volvo/energy.json"),
            _ => include_str!("../fixtures/volvo/command.json"),
        })
        .unwrap()
    }

    fn all() -> Parts {
        Parts {
            doors: Some(f("doors")),
            windows: Some(f("windows")),
            odometer: Some(f("odometer")),
            statistics: Some(f("statistics")),
            location: Some(f("location")),
            energy: Some(f("energy")),
            fuel: None,
        }
    }

    #[test]
    fn the_answers_map_to_the_vehicle_values() {
        let s = status(&all());
        assert_eq!(s.locked, Some(false));
        assert_eq!(s.doors_open, Some(false));
        assert_eq!(s.windows_open, Some(true), "a window ajar is open");
        assert_eq!(s.odometer, Some(30_512_000.0));
        assert_eq!(s.charge_level, Some(38.0));
        assert_eq!(s.range, Some(220_000.0), "the energy state's range first");
        assert_eq!(s.charging, Some(ChargeState::Charging));
        assert_eq!(s.charge_power, Some(7400.0));
        assert_eq!(s.charge_limit, Some(90.0));
        assert_eq!(
            s.charge_ends_at,
            Some(car::instant(Some(&json!("2026-11-11T11:59:30Z"))).unwrap())
        );
        assert_eq!(s.latitude, Some(57.70887));
        assert_eq!(s.longitude, Some(11.97456));
        assert_eq!(s.climate, None, "Volvo gives no climate state");
        assert_eq!(s.at, car::instant(Some(&json!("2026-11-11T09:59:30Z"))));
        // Without the energy state: the range from the statistics, miles too.
        let mut p = all();
        p.energy = None;
        p.statistics = Some(json!({"data": {"distanceToEmptyTank": {"value": 100, "unit": "miles"}}}));
        let s = status(&p);
        assert_eq!(s.range, Some(160_934.4));
        assert_eq!(s.charging, None);
        let mut p = all();
        p.energy = Some(
            json!({"chargerConnectionStatus": {"status": "OK", "value": "DISCONNECTED"},
                               "chargingStatus": {"status": "OK", "value": "IDLE"},
                               "batteryChargeLevel": {"status": "ERROR", "code": "NOT_SUPPORTED"}}),
        );
        let s = status(&p);
        assert_eq!(s.charging, Some(ChargeState::Disconnected));
        assert_eq!(s.charge_level, None, "a field in error is not given");
    }

    #[test]
    fn details_commands_and_outcomes() {
        assert_eq!(
            details(&f("vehicle")),
            (Some("XC40".into()), Some("ELECTRIC".into()))
        );
        assert_eq!(features(Some(&f("commands"))), ["lock", "climate"]);
        assert_eq!(
            features(Some(&json!({"data": [{"command": "HONK"}]}))),
            Vec::<&str>::new()
        );
        assert!(matches!(outcome(Cmd::Lock, &f("command")), Sent::Accepted(_)));
        assert_eq!(
            outcome(
                Cmd::Lock,
                &json!({"data": {"invokeStatus": "UNABLE_TO_LOCK_DOOR_OPEN"}})
            ),
            Sent::Done(OpState::Failed, "The car could not lock: a door is open".into())
        );
    }
}
