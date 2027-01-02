//! Škoda's public MyŠkoda API (public.api.connect.skoda-auto.cz, OpenAPI
//! 1.1.0).
//!
//! - **The key:** made by the person in the MyŠkoda app (Profile › Smart
//!   Home), for the cars they choose there; sent as `X-API-Key`. Škoda has
//!   no list of a key's cars, so the person enters the VINs. A key ends
//!   when Škoda says (`api-key-expired`): the person makes a new one.
//! - **Reading:** one request per car with every part (`include=`): the
//!   overall state (locked, doors, windows), the odometer, the parking
//!   place, the air conditioning, charging and fuel.
//! - **Commands:** start and stop charging, the charge limit (50 to 100 % in
//!   steps of 10), air conditioning on and off; Škoda answers 202 and the
//!   car's state read again shows whether it was done.
//! - **Limits:** 20 requests an hour for a car, as Škoda documents it for
//!   now.

use homesm_modkit::https::{Client, Method, Request, Response};
use homesm_protocol::OpState;
use serde_json::{Value as Json, json};
use tokio::time::Instant;

use crate::brands::{Found, Read, Sent};
use crate::car::{self, ChargeState, Cmd, KM, Status, num};
use crate::session::{ApiError, Kind, LIMIT, Session};
use crate::store::Car;

pub const API: &str = "https://public.api.connect.skoda-auto.cz";
/// The parts of a car read at once.
const PARTS: &str = "status,fuelStatus,odometer,parkingPosition,airConditioning,charging";

fn request(s: &Session, method: Method, path: &str, vin: &str) -> Result<Request, ApiError> {
    let key = s
        .keys
        .get(vin)
        .ok_or_else(|| ApiError::SignedOut(format!("HomeSM has no key for the car {vin}")))?;
    Ok(Request::new(method, s.url(API, path), LIMIT)
        .accept("application/json")
        .header("X-API-Key", key.expose()))
}

/// A refusal by the car itself (429 `vehicle-not-accepting-requests`) is
/// not a limit of requests: it is a refusal.
pub fn status_of(r: &Response) -> u16 {
    let problem = r
        .json()
        .and_then(|v| v.get("type").and_then(Json::as_str).map(str::to_owned))
        .unwrap_or_default();
    if r.status == 429 && problem.ends_with("/vehicle-not-accepting-requests") {
        409
    } else {
        r.status
    }
}

/// The model from the car's `info`.
pub fn model(v: &Json) -> Option<String> {
    [
        "/vehicle/info/specification/model",
        "/vehicle/info/model",
        "/vehicle/info/name",
    ]
    .iter()
    .find_map(|p| v.pointer(p).and_then(Json::as_str))
    .map(str::to_owned)
}

/// The features of a car: charging where it reports charging, climate
/// where it reports its air conditioning.
pub fn features(v: &Json) -> Vec<&'static str> {
    let mut f = Vec::new();
    if v.pointer("/vehicle/charging").is_some() {
        f.extend(["charging", "charge_limit"]);
    }
    if v.pointer("/vehicle/airConditioning/state")
        .and_then(Json::as_str)
        .is_some_and(|s| s != "UNSUPPORTED")
    {
        f.push("climate");
    }
    f
}

pub async fn list(s: &mut Session, c: &Client) -> Result<Vec<Found>, ApiError> {
    let vins: Vec<String> = s.keys.keys().cloned().collect();
    let mut out = Vec::new();
    for vin in vins {
        let path = format!("/api/v1/vehicles/{vin}?include=info%2Ccharging%2CairConditioning");
        let req = request(s, Method::GET, &path, &vin)?;
        let v = s.json(c, req, Kind::Data).await?;
        out.push(Found {
            maker_id: String::new(),
            maker: "Škoda".into(),
            model: model(&v),
            name: None,
            features: features(&v),
            extra: json!({ "limit_step": 10 }),
            vin,
        });
    }
    Ok(out)
}

fn stamp(o: Option<&Json>, at: &mut Option<i64>) {
    if let Some(t) = car::instant(o.and_then(|o| o.get("carCapturedTimestamp"))) {
        *at = Some(at.map_or(t, |a| a.max(t)));
    }
}

fn open(v: Option<&Json>) -> Option<bool> {
    match v?.as_str()? {
        "OPEN" => Some(true),
        "CLOSED" => Some(false),
        _ => None,
    }
}

/// The vehicle values of a car's answer: km to metres, kW to W.
pub fn status(v: &Json) -> Status {
    let car = v.get("vehicle").unwrap_or(v);
    let mut at = None;
    for p in [
        "status",
        "odometer",
        "parkingPosition",
        "airConditioning",
        "charging",
        "fuelStatus",
    ] {
        stamp(car.get(p), &mut at);
    }
    let p = |path: &str| car.pointer(path);
    let cs = |k: &str| p(&format!("/charging/status/{k}"));
    let plug = cs("plugConnectionState")
        .or_else(|| p("/charging/plugConnectionState"))
        .and_then(Json::as_str);
    let charging = match (cs("state").and_then(Json::as_str), plug) {
        (_, Some("DISCONNECTED")) | (Some("CONNECT_CABLE"), _) => Some(ChargeState::Disconnected),
        (Some("CHARGING"), _) => Some(ChargeState::Charging),
        (Some("CONSERVING"), _) => Some(ChargeState::Complete),
        (Some("CHARGING_INTERRUPTED"), _) => Some(ChargeState::Stopped),
        (Some("READY_FOR_CHARGING" | "DISCHARGING"), _) | (_, Some("CONNECTED")) => {
            Some(ChargeState::Plugged)
        }
        _ => None,
    };
    let ends = car::instant(cs("fullyChargedAt")).or_else(|| {
        let m = num(cs("remainingTimeToFullyChargedInMinutes")).filter(|m| *m > 0.0)?;
        Some(car::instant(p("/charging/carCapturedTimestamp"))?.saturating_add((m * 60_000.0) as i64))
    });
    let ac = p("/airConditioning/state").and_then(Json::as_str);
    let parked = p("/parkingPosition/state").and_then(Json::as_str) != Some("IN_MOTION");
    Status {
        charge_level: num(cs("battery").and_then(|b| b.get("stateOfChargeInPercent"))),
        fuel_level: num(p("/fuelStatus/primaryEngineRange/currentFuelLevelInPercent")),
        range: num(cs("battery").and_then(|b| b.get("remainingCruisingRangeInMeters")))
            .or_else(|| num(p("/fuelStatus/totalRangeInKm")).map(|k| k * KM)),
        charge_power: num(cs("chargePowerInKw")).map(|kw| kw * 1000.0),
        charge_limit: num(p("/charging/settings/targetStateOfChargeInPercent")),
        charge_ends_at: ends.filter(|_| charging == Some(ChargeState::Charging)),
        charging,
        latitude: parked
            .then(|| num(p("/parkingPosition/gpsCoordinates/latitude")))
            .flatten(),
        longitude: parked
            .then(|| num(p("/parkingPosition/gpsCoordinates/longitude")))
            .flatten(),
        locked: match p("/status/overall/locked").and_then(Json::as_str) {
            Some("YES") => Some(true),
            Some("NO") => Some(false),
            _ => None,
        },
        doors_open: open(p("/status/overall/doors")),
        windows_open: open(p("/status/overall/windows")),
        climate: match ac {
            Some("OFF" | "COMPLETED") => Some(false),
            Some("COOLING" | "HEATING" | "HEATING_AUXILIARY" | "VENTILATION") => Some(true),
            _ => None,
        },
        odometer: num(p("/odometer/mileageInKm")).map(|k| k * KM),
        at,
        ..Status::default()
    }
}

pub async fn read(s: &mut Session, c: &Client, car: &Car) -> Result<Read, ApiError> {
    let path = format!(
        "/api/v1/vehicles/{}?include={}",
        car.vin,
        PARTS.replace(',', "%2C")
    );
    let req = request(s, Method::GET, &path, &car.vin)?;
    let v = s.json(c, req, Kind::Data).await?;
    Ok(Read {
        status: status(&v),
        online: None,
        extra: None,
    })
}

pub async fn command(
    s: &mut Session,
    c: &Client,
    car: &Car,
    cmd: Cmd,
    _until: Instant,
) -> Result<Sent, ApiError> {
    let vin = &car.vin;
    let (method, path, body) = match cmd {
        Cmd::StartCharging => (Method::POST, "charging/start", None),
        Cmd::StopCharging => (Method::POST, "charging/stop", None),
        Cmd::SetChargeLimit(n) if n % 10 != 0 => {
            return Ok(Sent::Done(
                OpState::Failed,
                "Škoda takes the charge limit in steps of 10 %: 50, 60, 70, 80, 90 or 100".into(),
            ));
        }
        Cmd::SetChargeLimit(n) => (
            Method::PUT,
            "charging/limit",
            Some(json!({ "targetStateOfChargeInPercent": n })),
        ),
        Cmd::ClimateOn => (Method::POST, "air-conditioning/start", None),
        Cmd::ClimateOff => (Method::POST, "air-conditioning/stop", None),
        Cmd::Lock | Cmd::Unlock => {
            return Ok(Sent::Done(
                OpState::Failed,
                "Škoda's public API does not lock or unlock".into(),
            ));
        }
    };
    let mut req = request(s, method, &format!("/api/v1/vehicles/{vin}/{path}"), vin)?;
    if let Some(b) = body {
        req = req.json(&b);
    }
    s.send(c, req, Kind::Command).await?;
    Ok(Sent::Accepted("Škoda took it".into()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn f(name: &str) -> Json {
        serde_json::from_str(match name {
            "vehicle" => include_str!("../fixtures/skoda/vehicle.json"),
            "combustion" => include_str!("../fixtures/skoda/combustion.json"),
            "declined" => include_str!("../fixtures/skoda/declined.json"),
            _ => include_str!("../fixtures/skoda/expired.json"),
        })
        .unwrap()
    }

    #[test]
    fn an_electric_car_maps_to_the_vehicle_values() {
        let s = status(&f("vehicle"));
        assert_eq!(s.charge_level, Some(56.0));
        assert_eq!(s.range, Some(245_000.0), "already in metres");
        assert_eq!(s.charging, Some(ChargeState::Charging));
        assert_eq!(s.charge_power, Some(10_800.0));
        assert_eq!(s.charge_limit, Some(80.0));
        assert_eq!(
            s.charge_ends_at,
            car::instant(Some(&json!("2026-11-11T12:10:00Z")))
        );
        assert_eq!((s.latitude, s.longitude), (Some(50.41281), Some(14.90763)));
        assert_eq!(s.locked, Some(true));
        assert_eq!(s.doors_open, Some(false));
        assert_eq!(s.windows_open, Some(false));
        assert_eq!(s.climate, Some(false));
        assert_eq!(s.inside_temperature, None, "Škoda gives only the target");
        assert_eq!(s.odometer, Some(23_874_000.0));
        assert_eq!(s.at, car::instant(Some(&json!("2026-11-11T09:55:00Z"))));
        assert_eq!(model(&f("vehicle")).as_deref(), Some("Enyaq"));
        assert_eq!(features(&f("vehicle")), ["charging", "charge_limit", "climate"]);
    }

    #[test]
    fn a_combustion_car_and_the_charging_states() {
        let s = status(&f("combustion"));
        assert_eq!(s.fuel_level, Some(71.0));
        assert_eq!(s.range, Some(640_000.0));
        assert_eq!(s.locked, Some(false));
        assert_eq!(s.doors_open, Some(true));
        assert_eq!(s.windows_open, None);
        assert_eq!(s.latitude, None, "no place while it moves");
        assert_eq!(s.charging, None);
        assert_eq!(features(&f("combustion")), Vec::<&str>::new());
        let st = |state: &str, plug: &str| {
            status(
                &json!({"vehicle": {"charging": {"status": {"state": state, "plugConnectionState": plug}}}}),
            )
            .charging
        };
        assert_eq!(st("CONSERVING", "CONNECTED"), Some(ChargeState::Complete));
        assert_eq!(st("READY_FOR_CHARGING", "CONNECTED"), Some(ChargeState::Plugged));
        assert_eq!(
            st("CHARGING_INTERRUPTED", "CONNECTED"),
            Some(ChargeState::Stopped)
        );
        assert_eq!(
            st("READY_FOR_CHARGING", "DISCONNECTED"),
            Some(ChargeState::Disconnected)
        );
    }

    #[test]
    fn a_car_that_declines_is_not_a_limit() {
        let r = |v: Json, status: u16| Response {
            status,
            headers: vec![],
            body: v.to_string().into_bytes(),
        };
        assert_eq!(status_of(&r(f("declined"), 429)), 409);
        assert_eq!(
            status_of(&r(
                json!({"type": "https://public.api.connect.skoda-auto.cz/problems/rate-limit-exceeded"}),
                429
            )),
            429
        );
        assert_eq!(status_of(&r(f("expired"), 401)), 401);
    }
}
