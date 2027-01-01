//! BMW Group's CarData (bmw-cardata.bmwgroup.com), for BMW and MINI cars:
//! the owner's own client id, made in the MyBMW (or MINI) portal's CarData
//! section and subscribed there to the CarData API.
//!
//! - **Signing in:** OAuth's device flow with PKCE, which BMW requires
//!   (`customer.bmwgroup.com/gcdm/oauth`): a code the person enters at
//!   BMW's page; `authorization_pending` comes as a 403. Access tokens last
//!   an hour, refresh tokens two weeks and rotate.
//! - **Reading:** a "container" of the technical descriptors HomeSM reads
//!   is made once; each car's telematic data is read through it. Only the
//!   cars the account is the primary user of can be read. Read-only: BMW
//!   gives no commands.
//! - **The limit:** 50 requests a day for the account, from midnight UTC;
//!   a car is read every 30 minutes at most, less often with more cars, so
//!   that the day's reads fit.

use homesm_modkit::https::{Client, Request, Response};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{App, SecretIn, Tokens};
use homesm_protocol::OpState;
use serde_json::{Value as Json, json};
use tokio::time::Instant;

use crate::brands::{Found, Read, Sent};
use crate::car::{self, ChargeState, Cmd, Status, length, num, truth};
use crate::session::{ApiError, Kind, LIMIT, Session};
use crate::store::Car;

pub const AUTH: &str = "https://customer.bmwgroup.com";
pub const API: &str = "https://api-cardata.bmwgroup.com";
pub const SCOPES: [&str; 4] = [
    "authenticate_user",
    "openid",
    "cardata:api:read",
    "cardata:streaming:read",
];
/// The container HomeSM makes, by its name.
const CONTAINER: &str = "homesm";

const SOC: &str = "vehicle.drivetrain.batteryManagement.header";
const SOC_DISPLAYED: &str = "vehicle.powertrain.electric.battery.stateOfCharge.displayed";
const RANGE_E: &str = "vehicle.drivetrain.electricEngine.kombiRemainingElectricRange";
const RANGE_E2: &str = "vehicle.drivetrain.electricEngine.remainingElectricRange";
const RANGE: &str = "vehicle.drivetrain.totalRemainingRange";
const FUEL: &str = "vehicle.drivetrain.fuelSystem.level";
const HV_STATUS: &str = "vehicle.drivetrain.electricEngine.charging.hvStatus";
const PORT: &str = "vehicle.body.chargingPort.status";
const POWER: &str = "vehicle.powertrain.electric.battery.charging.power";
const TARGET: &str = "vehicle.powertrain.electric.battery.stateOfCharge.target";
const REMAINING: &str = "vehicle.drivetrain.electricEngine.charging.timeRemaining";
const LAT: &str = "vehicle.cabin.infotainment.navigation.currentLocation.latitude";
const LON: &str = "vehicle.cabin.infotainment.navigation.currentLocation.longitude";
const LOCK: &str = "vehicle.cabin.door.lock.status";
const DOORS: [&str; 5] = [
    "vehicle.cabin.door.row1.driver.isOpen",
    "vehicle.cabin.door.row1.passenger.isOpen",
    "vehicle.cabin.door.row2.driver.isOpen",
    "vehicle.cabin.door.row2.passenger.isOpen",
    "vehicle.body.trunk.door.isOpen",
];
const WINDOWS: [&str; 4] = [
    "vehicle.cabin.window.row1.driver.status",
    "vehicle.cabin.window.row1.passenger.status",
    "vehicle.cabin.window.row2.driver.status",
    "vehicle.cabin.window.row2.passenger.status",
];
const COMFORT: &str = "vehicle.cabin.hvac.preconditioning.status.comfortState";
const ODOMETER: &str = "vehicle.vehicle.travelledDistance";

/// Every descriptor the container holds.
pub fn descriptors() -> Vec<&'static str> {
    let mut d = vec![
        SOC,
        SOC_DISPLAYED,
        RANGE_E,
        RANGE_E2,
        RANGE,
        FUEL,
        HV_STATUS,
        PORT,
        POWER,
        TARGET,
        REMAINING,
        LAT,
        LON,
        LOCK,
    ];
    d.extend(DOORS);
    d.extend(WINDOWS);
    d.extend([COMFORT, ODOMETER]);
    d
}

pub fn app(s: &Session) -> App {
    App {
        maker: "BMW",
        client_id: s.reg.client_id.clone(),
        client_secret: None,
        secret_in: SecretIn::Body,
        authorize_url: String::new(),
        token_url: s.url(AUTH, "/gcdm/oauth/token"),
        device_url: Some(s.url(AUTH, "/gcdm/oauth/device/code")),
        redirect_uri: String::new(),
        scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// The request for a device code, with the PKCE challenge BMW requires.
pub fn device_start_request(s: &Session, verifier: &Secret) -> Request {
    let a = app(s);
    let challenge = homesm_oauth::oauth::challenge(verifier.expose());
    Request::post(a.device_url.unwrap_or_default(), LIMIT).body(
        "application/x-www-form-urlencoded",
        homesm_oauth::form(&[
            ("client_id", &a.client_id),
            ("response_type", "device_code"),
            ("scope", &SCOPES.join(" ")),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]),
    )
}

/// The request that asks once whether the person entered the code.
pub fn device_ask_request(s: &Session, device_code: &Secret, verifier: &Secret) -> Request {
    let a = app(s);
    Request::post(a.token_url, LIMIT).body(
        "application/x-www-form-urlencoded",
        homesm_oauth::form(&[
            ("client_id", &a.client_id),
            ("device_code", device_code.expose()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("code_verifier", verifier.expose()),
        ]),
    )
}

/// BMW's page with the code filled in, as its guide gives it.
pub fn page(verification_uri: &str, user_code: &str) -> String {
    homesm_oauth::oauth::with_query(verification_uri, &[("user_code", user_code)])
}

pub async fn renew(s: &mut Session, c: &Client) -> Result<Tokens, ApiError> {
    let Some(r) = s.tokens.as_ref().and_then(|t| t.refresh.clone()) else {
        return Err(ApiError::SignedOut("BMW gave no refresh token".into()));
    };
    Ok(app(s).refresh(c, &r).await?)
}

/// CarData's error `CU-429` is its daily limit, whatever the status.
pub fn status_of(r: &Response) -> u16 {
    let id = r
        .json()
        .and_then(|v| v.get("exveErrorId").and_then(Json::as_str).map(str::to_owned));
    if id.as_deref() == Some("CU-429") {
        429
    } else {
        r.status
    }
}

/// A limit reached without `Retry-After` holds until midnight UTC, when
/// BMW's day starts again.
pub fn hold_until_midnight(now: i64) -> i64 {
    const DAY: i64 = 24 * 3600 * 1000;
    DAY - now.rem_euclid(DAY)
}

fn get(s: &Session, path: &str) -> Request {
    Request::get(s.url(API, path), LIMIT)
        .accept("application/json")
        .header("x-version", "v1")
}

/// The id of the container named HomeSM in `GET /customers/containers`.
pub fn ours(v: &Json) -> Option<String> {
    v.get("containers")
        .and_then(Json::as_array)?
        .iter()
        .find(|c| {
            c.get("name").and_then(Json::as_str) == Some(CONTAINER)
                && c.get("state")
                    .and_then(Json::as_str)
                    .is_none_or(|s| s == "ACTIVE")
        })
        .and_then(|c| c.get("containerId")?.as_str().map(str::to_owned))
}

/// The container to read through: the one HomeSM made before, or a new one.
pub async fn prepare(s: &mut Session, c: &Client) -> Result<(), ApiError> {
    let req = get(s, "/customers/containers");
    if let Some(id) = ours(&s.json(c, req, Kind::Data).await?) {
        s.set("container", json!(id));
        return Ok(());
    }
    let body = json!({
        "name": CONTAINER,
        "purpose": "HomeSM reads the car's charge, range, place, locks, doors and windows",
        "technicalDescriptors": descriptors(),
    });
    let req = Request::post(s.url(API, "/customers/containers"), LIMIT)
        .accept("application/json")
        .header("x-version", "v1")
        .json(&body);
    let v = s.json(c, req, Kind::Data).await?;
    let id = v
        .get("containerId")
        .and_then(Json::as_str)
        .ok_or_else(|| ApiError::Failed("BMW made no container".into()))?;
    s.set("container", json!(id));
    Ok(())
}

/// The cars the account is the primary user of: the answer is a list (or,
/// as BMW's specification has it, one mapping).
pub fn primary(v: &Json) -> Vec<String> {
    let list = match v {
        Json::Array(a) => a.clone(),
        Json::Object(o) => o
            .get("mappings")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_else(|| vec![v.clone()]),
        _ => Vec::new(),
    };
    list.iter()
        .filter(|m| m.get("mappingType").and_then(Json::as_str) == Some("PRIMARY"))
        .filter_map(|m| car::vin(m.get("vin")?.as_str()?))
        .collect()
}

/// The maker and model of `basicData`.
pub fn basic(v: &Json) -> (String, Option<String>) {
    let brand = match v.get("brand").and_then(Json::as_str) {
        Some("MINI") => "MINI",
        _ => "BMW",
    };
    (
        brand.to_owned(),
        v.get("modelName").and_then(Json::as_str).map(str::to_owned),
    )
}

pub async fn list(s: &mut Session, c: &Client) -> Result<Vec<Found>, ApiError> {
    let req = get(s, "/customers/vehicles/mappings");
    let vins = primary(&s.json(c, req, Kind::Data).await?);
    let mut out = Vec::new();
    for vin in vins {
        let req = get(s, &format!("/customers/vehicles/{vin}/basicData"));
        let (maker, model) = match s.json(c, req, Kind::Data).await {
            Ok(v) => basic(&v),
            Err(ApiError::Refused { .. }) => ("BMW".to_owned(), None),
            Err(e) => return Err(e),
        };
        out.push(Found {
            maker_id: String::new(),
            maker,
            model,
            name: None,
            features: Vec::new(),
            extra: json!({}),
            vin,
        });
    }
    Ok(out)
}

/// The vehicle values of `telematicData`: km to metres.
pub fn status(v: &Json) -> Status {
    let t = v.get("telematicData").unwrap_or(v);
    let mut at = None;
    let d = |k: &str| t.get(k).filter(|x| x.get("value").is_some_and(|v| !v.is_null()));
    let mut seen = |k: &str| {
        if let Some(ts) = car::instant(d(k).and_then(|x| x.get("timestamp"))) {
            at = Some(at.map_or(ts, |a: i64| a.max(ts)));
        }
    };
    for k in descriptors() {
        seen(k);
    }
    let n = |k: &str| num(d(k).and_then(|x| x.get("value")));
    let w = |k: &str| {
        d(k).and_then(|x| x.get("value"))
            .and_then(Json::as_str)
            .map(str::to_owned)
    };
    let km = |k: &str| {
        let x = d(k)?;
        let unit = x
            .get("unit")
            .and_then(Json::as_str)
            .filter(|u| !u.is_empty())
            .unwrap_or("km");
        length(num(x.get("value"))?, unit)
    };
    let port = w(PORT);
    let charging = match (w(HV_STATUS).as_deref(), port.as_deref()) {
        (Some("CHARGING"), _) => Some(ChargeState::Charging),
        (Some("ERROR"), _) => Some(ChargeState::Error),
        (_, Some("DISCONNECTED")) => Some(ChargeState::Disconnected),
        (Some("FINISHED_FULLY_CHARGED"), _) => Some(ChargeState::Complete),
        (Some("FINISHED_NOT_FULL"), _) => Some(ChargeState::Stopped),
        (_, Some("CONNECTED")) => Some(ChargeState::Plugged),
        _ => None,
    };
    let ends = match (
        charging,
        n(REMAINING),
        car::instant(d(REMAINING).and_then(|x| x.get("timestamp"))),
    ) {
        (Some(ChargeState::Charging), Some(m), Some(t)) if m > 0.0 => {
            Some(t.saturating_add((m * 60_000.0) as i64))
        }
        _ => None,
    };
    let mut doors = None;
    for k in DOORS {
        match truth(d(k).and_then(|x| x.get("value"))) {
            Some(true) => doors = Some(true),
            Some(false) if doors.is_none() => doors = Some(false),
            _ => {}
        }
    }
    let mut windows = None;
    for k in WINDOWS {
        match w(k).as_deref() {
            Some("OPEN" | "INTERMEDIATE") => windows = Some(true),
            Some("CLOSED") if windows.is_none() => windows = Some(false),
            _ => {}
        }
    }
    Status {
        charge_level: n(SOC).or_else(|| n(SOC_DISPLAYED)),
        fuel_level: n(FUEL),
        range: km(RANGE).or_else(|| km(RANGE_E)).or_else(|| km(RANGE_E2)),
        charging,
        charge_power: n(POWER),
        charge_limit: n(TARGET),
        charge_ends_at: ends,
        latitude: n(LAT),
        longitude: n(LON),
        locked: match w(LOCK).as_deref() {
            Some("SECURED" | "LOCKED") => Some(true),
            Some("UNLOCKED" | "SELECTIVE-LOCKED") => Some(false),
            _ => None,
        },
        doors_open: doors,
        windows_open: windows,
        climate: match w(COMFORT).as_deref() {
            Some("NOT_ACTIVE") => Some(false),
            Some("COMFORT_HEATING" | "COMFORT_COOLING" | "COMFORT_VENTILATION" | "DEFROST") => Some(true),
            _ => None,
        },
        odometer: km(ODOMETER),
        at,
        ..Status::default()
    }
}

pub async fn read(s: &mut Session, c: &Client, car: &Car) -> Result<Read, ApiError> {
    for attempt in 0..2 {
        if s.get("container").is_none() {
            prepare(s, c).await?;
        }
        let container = s.get("container").unwrap_or_default().to_owned();
        let path = format!(
            "/customers/vehicles/{}/telematicData{}",
            car.vin,
            homesm_oauth::oauth::with_query("", &[("containerId", &container)])
        );
        let req = get(s, &path);
        match s.json(c, req, Kind::Data).await {
            Ok(v) => {
                return Ok(Read {
                    status: status(&v),
                    online: None,
                    extra: None,
                });
            }
            // The container is gone (BMW deletes one left unused): made
            // again, once.
            Err(ApiError::Refused { status: 404, .. }) if attempt == 0 => s.set("container", Json::Null),
            Err(e) => return Err(e),
        }
    }
    Err(ApiError::Failed("BMW's container could not be read".into()))
}

pub async fn command(
    _s: &mut Session,
    _c: &Client,
    _car: &Car,
    _cmd: Cmd,
    _until: Instant,
) -> Result<Sent, ApiError> {
    Ok(Sent::Done(
        OpState::Failed,
        "BMW's CarData gives no direct access to the car: it only reads".into(),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::brands::Brand;
    use crate::session::Reg;

    fn f(name: &str) -> Json {
        serde_json::from_str(match name {
            "mappings" => include_str!("../fixtures/bmw/mappings.json"),
            "basic" => include_str!("../fixtures/bmw/basic_data.json"),
            "container" => include_str!("../fixtures/bmw/container.json"),
            "limited" => include_str!("../fixtures/bmw/rate_limited.json"),
            _ => include_str!("../fixtures/bmw/telematic.json"),
        })
        .unwrap()
    }

    #[test]
    fn telematic_data_maps_to_the_vehicle_values() {
        let s = status(&f("telematic"));
        assert_eq!(s.charge_level, Some(63.5));
        assert_eq!(s.range, Some(287_000.0));
        assert_eq!(s.charging, Some(ChargeState::Charging));
        assert_eq!(s.charge_power, Some(7200.0));
        assert_eq!(s.charge_limit, Some(80.0));
        assert_eq!(
            s.charge_ends_at,
            Some(car::instant(Some(&json!("2026-11-11T09:41:12Z"))).unwrap() + 85 * 60_000)
        );
        assert_eq!((s.latitude, s.longitude), (Some(48.17712), Some(11.55663)));
        assert_eq!(s.locked, Some(true), "SECURED is locked");
        assert_eq!(s.doors_open, Some(false));
        assert_eq!(s.windows_open, Some(true), "a window part open");
        assert_eq!(s.climate, Some(false));
        assert_eq!(s.odometer, Some(12_873_400.0), "km without a unit");
        assert_eq!(s.inside_temperature, None);
        assert_eq!(s.at, car::instant(Some(&json!("2026-11-11T09:41:12Z"))));
        let s = status(&json!({"telematicData": {
            HV_STATUS: {"value": "NOT_CHARGING"}, PORT: {"value": "DISCONNECTED"},
            FUEL: {"value": "44", "unit": "%"}, LOCK: {"value": "SELECTIVE-LOCKED"}, SOC: {"value": null}}}));
        assert_eq!(s.charging, Some(ChargeState::Disconnected));
        assert_eq!(s.fuel_level, Some(44.0));
        assert_eq!(s.locked, Some(false));
        assert_eq!(s.charge_level, None);
    }

    #[test]
    fn mappings_basic_data_and_containers() {
        assert_eq!(
            primary(&f("mappings")),
            ["WBY71AW060FP00001"],
            "only the primary user's cars"
        );
        assert_eq!(
            primary(&json!({"vin": "WBY71AW060FP00001", "mappingType": "PRIMARY"})),
            ["WBY71AW060FP00001"]
        );
        assert_eq!(basic(&f("basic")), ("BMW".into(), Some("iX1 xDrive30".into())));
        assert_eq!(
            basic(&json!({"brand": "MINI", "modelName": "Cooper SE"})).0,
            "MINI"
        );
        assert_eq!(
            ours(&json!({"containers": [f("container")]})).as_deref(),
            Some("c-0f3a9b")
        );
        assert_eq!(
            ours(&json!({"containers": [{"containerId": "x", "name": "other"}]})),
            None
        );
        assert!(descriptors().len() <= 50);
    }

    #[test]
    fn the_device_flow_takes_pkce_and_the_limit_is_bmws() {
        let s = Session::new(
            Brand::Bmw,
            None,
            String::new(),
            Reg {
                client_id: "my-client".into(),
                ..Reg::default()
            },
        );
        let v = Secret::new("verifier");
        let r = device_start_request(&s, &v);
        assert_eq!(r.url, "https://customer.bmwgroup.com/gcdm/oauth/device/code");
        let body = String::from_utf8(r.body.unwrap().1).unwrap();
        assert!(body.contains("response_type=device_code"));
        assert!(
            body.contains("scope=authenticate_user+openid+cardata%3Aapi%3Aread+cardata%3Astreaming%3Aread")
        );
        assert!(body.contains(&format!(
            "code_challenge={}",
            homesm_oauth::oauth::challenge("verifier")
        )));
        let r = device_ask_request(&s, &Secret::new("dc"), &v);
        let body = String::from_utf8(r.body.unwrap().1).unwrap();
        assert!(body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
        assert!(body.contains("code_verifier=verifier"));
        assert_eq!(
            page("https://customer.bmwgroup.com/oneid/link", "AB-12"),
            "https://customer.bmwgroup.com/oneid/link?user_code=AB-12"
        );
        let r = Response {
            status: 403,
            headers: vec![],
            body: f("limited").to_string().into_bytes(),
        };
        assert_eq!(status_of(&r), 429);
        assert_eq!(
            hold_until_midnight(24 * 3600 * 1000 * 5 + 1000),
            24 * 3600 * 1000 - 1000
        );
    }
}
