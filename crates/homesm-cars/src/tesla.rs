//! Tesla's Fleet API (developer.tesla.com/docs/fleet-api).
//!
//! - **Signing in:** the third-party token flow, on `auth.tesla.com`; the
//!   code is traded at `fleet-auth.prd.vn.cloud.tesla.com` with the
//!   client's secret and the region's address as `audience`. Refresh tokens
//!   are single-use: each renewal gives a new one, kept at once.
//! - **The region:** `GET /api/1/users/region` names the account's Fleet
//!   API address; every later request goes there.
//! - **Reading:** `GET /api/1/vehicles/{vin}` tells whether the car is
//!   online, asleep or offline; `vehicle_data` is asked only while it is
//!   online, so HomeSM never wakes a sleeping car to read it.
//! - **Commands:** the REST command endpoints; a sleeping car is woken
//!   (`wake_up`) first. A car that needs Tesla's signed Vehicle Command
//!   Protocol (`fleet_status`'s `vehicle_command_protocol_required`) is
//!   not sent one, and is told so.

use std::time::Duration;

use homesm_modkit::https::{Client, Request};
use homesm_oauth::oauth::{App, SecretIn, Tokens};
use homesm_protocol::OpState;
use serde_json::{Value as Json, json};
use tokio::time::Instant;

use crate::brands::{Found, Read, Sent};
use crate::car::{self, ChargeState, Cmd, MILE, Status, num, truth};
use crate::session::{ApiError, Kind, LIMIT, Session};
use crate::store::Car;

pub const AUTH: &str = "https://auth.tesla.com";
pub const TOKEN: &str = "https://fleet-auth.prd.vn.cloud.tesla.com";
pub const EUROPE: &str = "https://fleet-api.prd.eu.vn.cloud.tesla.com";
pub const NORTH_AMERICA: &str = "https://fleet-api.prd.na.vn.cloud.tesla.com";
pub const SCOPES: [&str; 6] = [
    "openid",
    "offline_access",
    "vehicle_device_data",
    "vehicle_location",
    "vehicle_cmds",
    "vehicle_charging_cmds",
];
/// What `vehicle_data` is asked for.
const ENDPOINTS: &str = "charge_state;climate_state;drive_state;location_data;vehicle_state";
/// The reason given for a car that needs signed commands.
pub const SIGNED: &str = "This car needs Tesla's signed commands, which HomeSM does not send yet";
/// How often a car being woken is asked whether it is awake.
const WAKE_ASK: Duration = Duration::from_secs(2);

/// The OAuth registration, for the sign-in page, the code's exchange and
/// renewals.
pub fn app(s: &Session) -> App {
    App {
        maker: "Tesla",
        client_id: s.reg.client_id.clone(),
        client_secret: s.reg.client_secret.clone(),
        secret_in: SecretIn::Body,
        authorize_url: s.url(AUTH, "/oauth2/v3/authorize"),
        token_url: s.url(TOKEN, "/oauth2/v3/token"),
        device_url: None,
        redirect_uri: s.redirect.clone(),
        scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// The Fleet API's address for the region the person chose (`eu`, `na`),
/// until the account's own is known.
pub fn region_base(region: &str) -> &'static str {
    match region {
        "na" => NORTH_AMERICA,
        _ => EUROPE,
    }
}

fn base(s: &Session) -> String {
    s.get("base").unwrap_or(EUROPE).to_owned()
}

fn api(s: &Session, path: &str) -> String {
    s.url(&base(s), path)
}

/// The request that trades the code for tokens: the PKCE exchange with the
/// region's address as `audience`, as Tesla asks.
pub fn exchange_request(s: &Session, code: &str, verifier: &homesm_oauth::Secret) -> Request {
    let mut req = app(s).exchange_request(code, verifier);
    if let Some((_, body)) = req.body.as_mut() {
        body.extend_from_slice(b"&");
        body.extend_from_slice(&homesm_oauth::form(&[("audience", &base(s))]));
    }
    req
}

pub async fn renew(s: &mut Session, c: &Client) -> Result<Tokens, ApiError> {
    let Some(r) = s.tokens.as_ref().and_then(|t| t.refresh.clone()) else {
        return Err(ApiError::SignedOut("Tesla gave no refresh token".into()));
    };
    Ok(app(s).refresh(c, &r).await?)
}

/// A Fleet API address from Tesla's answer: only Tesla's own hosts (or the
/// tests' fake) are taken, so that a token never goes elsewhere.
pub fn take_base(answer: &Json, over: Option<&str>) -> Option<String> {
    let url = answer.pointer("/response/fleet_api_base_url")?.as_str()?;
    let u = homesm_modkit::https::parse_url(url).ok()?;
    let ours = u.tls && (u.host.ends_with(".vn.cloud.tesla.com") || u.host.ends_with(".vn.cloud.tesla.cn"));
    (ours || over.is_some_and(|o| url.starts_with(o))).then(|| url.trim_end_matches('/').to_owned())
}

/// The account's region: its own Fleet API address.
pub async fn prepare(s: &mut Session, c: &Client) -> Result<(), ApiError> {
    let v = s
        .json(c, Request::get(api(s, "/api/1/users/region"), LIMIT), Kind::Data)
        .await?;
    if let Some(b) = take_base(&v, s.over.as_deref()) {
        s.set("base", Json::String(b));
    }
    Ok(())
}

/// The model from the VIN's fourth character.
pub fn model(vin: &str) -> Option<&'static str> {
    Some(match vin.as_bytes().get(3)? {
        b'S' => "Model S",
        b'3' => "Model 3",
        b'X' => "Model X",
        b'Y' => "Model Y",
        b'C' => "Cybertruck",
        b'R' => "Roadster",
        _ => return None,
    })
}

pub const FEATURES: [&str; 4] = ["lock", "charging", "charge_limit", "climate"];

/// The cars of `GET /api/1/vehicles`.
pub fn cars(v: &Json) -> Vec<Found> {
    v.get("response")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let vin = car::vin(c.get("vin")?.as_str()?)?;
                    Some(Found {
                        maker_id: c
                            .get("id_s")
                            .and_then(Json::as_str)
                            .map(str::to_owned)
                            .unwrap_or_default(),
                        maker: "Tesla".into(),
                        model: model(&vin).map(str::to_owned),
                        name: c
                            .get("display_name")
                            .and_then(Json::as_str)
                            .map(str::trim)
                            .filter(|n| !n.is_empty())
                            .map(|n| n.chars().take(60).collect()),
                        features: FEATURES.to_vec(),
                        extra: json!({}),
                        vin,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `fleet_status` says the car needs signed commands.
pub fn signed(v: &Json, vin: &str) -> Option<bool> {
    v.pointer(&format!(
        "/response/vehicle_info/{vin}/vehicle_command_protocol_required"
    ))
    .and_then(Json::as_bool)
}

pub async fn list(s: &mut Session, c: &Client) -> Result<Vec<Found>, ApiError> {
    let v = s
        .json(c, Request::get(api(s, "/api/1/vehicles"), LIMIT), Kind::Data)
        .await?;
    let mut found = cars(&v);
    if !found.is_empty() {
        let vins: Vec<&str> = found.iter().map(|f| f.vin.as_str()).collect();
        let req = Request::post(api(s, "/api/1/vehicles/fleet_status"), LIMIT).json(&json!({ "vins": vins }));
        // Without the answer, a command is sent and Tesla's refusal says why.
        if let Ok(st) = s.json(c, req, Kind::Data).await {
            for f in &mut found {
                if let Some(b) = signed(&st, &f.vin) {
                    f.extra = json!({ "signed": b });
                }
            }
        }
    }
    Ok(found)
}

fn opened(v: Option<&Json>) -> Option<bool> {
    num(v).map(|n| n != 0.0)
}

fn any(vals: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut seen = None;
    for v in vals.into_iter().flatten() {
        if v {
            return Some(true);
        }
        seen = Some(false);
    }
    seen
}

/// The values of `vehicle_data`: miles to metres, kW to W.
pub fn status(v: &Json) -> Status {
    let r = v.get("response").unwrap_or(v);
    let cs = r.get("charge_state");
    let cl = r.get("climate_state");
    let ds = r.get("drive_state");
    let vs = r.get("vehicle_state");
    let g = |o: Option<&Json>, k: &str| o.and_then(|o| o.get(k)).cloned();
    let charging = g(cs, "charging_state").and_then(|c| {
        Some(match c.as_str()? {
            "Charging" | "Starting" => ChargeState::Charging,
            "Complete" => ChargeState::Complete,
            "Stopped" => ChargeState::Stopped,
            "Disconnected" => ChargeState::Disconnected,
            "NoPower" => ChargeState::Error,
            _ => return None,
        })
    });
    let at = num(g(vs, "timestamp").as_ref())
        .or_else(|| num(g(cs, "timestamp").as_ref()))
        .map(|t| t as i64);
    let minutes = num(g(cs, "minutes_to_full_charge").as_ref()).filter(|m| *m > 0.0);
    Status {
        charge_level: num(g(cs, "battery_level").as_ref()),
        range: num(g(cs, "battery_range").as_ref()).map(|m| m * MILE),
        charge_power: num(g(cs, "charger_power").as_ref()).map(|kw| kw * 1000.0),
        charge_limit: num(g(cs, "charge_limit_soc").as_ref()),
        charge_ends_at: match (charging, minutes, at) {
            (Some(ChargeState::Charging), Some(m), Some(t)) => Some(t.saturating_add((m * 60_000.0) as i64)),
            _ => None,
        },
        charging,
        latitude: num(g(ds, "latitude").as_ref()),
        longitude: num(g(ds, "longitude").as_ref()),
        locked: truth(g(vs, "locked").as_ref()),
        doors_open: any(["df", "dr", "pf", "pr", "ft", "rt"].map(|k| opened(g(vs, k).as_ref()))),
        windows_open: any(
            ["fd_window", "fp_window", "rd_window", "rp_window"].map(|k| opened(g(vs, k).as_ref()))
        ),
        climate: truth(g(cl, "is_climate_on").as_ref()),
        inside_temperature: num(g(cl, "inside_temp").as_ref()),
        odometer: num(g(vs, "odometer").as_ref()).map(|m| m * MILE),
        at,
        ..Status::default()
    }
}

/// The car's state: `online`, `asleep`, `offline`.
async fn state(s: &mut Session, c: &Client, vin: &str) -> Result<String, ApiError> {
    let v = s
        .json(
            c,
            Request::get(api(s, &format!("/api/1/vehicles/{vin}")), LIMIT),
            Kind::Data,
        )
        .await?;
    Ok(v.pointer("/response/state")
        .and_then(Json::as_str)
        .unwrap_or("unknown")
        .to_owned())
}

pub async fn read(s: &mut Session, c: &Client, car: &Car) -> Result<Read, ApiError> {
    match state(s, c, &car.vin).await?.as_str() {
        "online" => {}
        "offline" => {
            return Ok(Read {
                online: Some(false),
                ..Read::default()
            });
        }
        // Asleep: what it said last stands; it is not woken.
        _ => {
            return Ok(Read {
                online: Some(true),
                ..Read::default()
            });
        }
    }
    let url = api(s, &format!("/api/1/vehicles/{}/vehicle_data", car.vin));
    let req = Request::get(
        format!("{url}?endpoints={}", ENDPOINTS.replace(';', "%3B")),
        LIMIT,
    );
    match s.json(c, req, Kind::Data).await {
        Ok(v) => Ok(Read {
            status: status(&v),
            online: Some(true),
            extra: None,
        }),
        // Fallen asleep since.
        Err(ApiError::Offline(_)) => Ok(Read {
            online: Some(true),
            ..Read::default()
        }),
        Err(e) => Err(e),
    }
}

/// The command's endpoint and body.
pub fn endpoint(cmd: Cmd) -> (&'static str, Json) {
    match cmd {
        Cmd::Lock => ("door_lock", json!({})),
        Cmd::Unlock => ("door_unlock", json!({})),
        Cmd::StartCharging => ("charge_start", json!({})),
        Cmd::StopCharging => ("charge_stop", json!({})),
        Cmd::SetChargeLimit(p) => ("set_charge_limit", json!({ "percent": p })),
        Cmd::ClimateOn => ("auto_conditioning_start", json!({})),
        Cmd::ClimateOff => ("auto_conditioning_stop", json!({})),
    }
}

/// What a command's answer means: taken, or refused in Tesla's words.
pub fn outcome(cmd: Cmd, v: &Json) -> Result<Sent, ApiError> {
    let r = v.get("response");
    if r.and_then(|r| r.get("result")).and_then(Json::as_bool) == Some(true) {
        return Ok(Sent::Accepted("Tesla accepted it".into()));
    }
    let reason = r
        .and_then(|r| r.get("reason"))
        .and_then(Json::as_str)
        .unwrap_or_default();
    match (cmd, reason) {
        // Already as asked: the read shows it.
        (_, "already_set") | (Cmd::StartCharging, "is_charging") | (Cmd::StopCharging, "not_charging") => {
            Ok(Sent::Accepted(format!("Tesla said it was already so ({reason})")))
        }
        (Cmd::StartCharging, "complete") => Ok(Sent::Done(
            OpState::Failed,
            "The battery is charged to its limit already".into(),
        )),
        (Cmd::StartCharging, "disconnected") => {
            Ok(Sent::Done(OpState::Failed, "The car is not plugged in".into()))
        }
        (_, "") => Ok(Sent::Done(OpState::Failed, "Tesla did not carry it out".into())),
        (_, r) => Ok(Sent::Done(OpState::Failed, format!("Tesla said: {r}"))),
    }
}

/// A refusal that means the car takes signed commands only.
fn needs_signing(e: &ApiError) -> bool {
    matches!(e, ApiError::Refused { text, .. } if text.contains("Command Protocol required"))
}

pub async fn command(
    s: &mut Session,
    c: &Client,
    car: &Car,
    cmd: Cmd,
    until: Instant,
) -> Result<Sent, ApiError> {
    if car.extra.get("signed").and_then(Json::as_bool) == Some(true) {
        return Ok(Sent::Done(OpState::Failed, SIGNED.into()));
    }
    let vin = car.vin.clone();
    if state(s, c, &vin).await? != "online" {
        let wake = Request::post(api(s, &format!("/api/1/vehicles/{vin}/wake_up")), LIMIT).json(&json!({}));
        s.send(c, wake, Kind::Wake).await?;
        loop {
            if state(s, c, &vin).await? == "online" {
                break;
            }
            if Instant::now() + WAKE_ASK >= until {
                return Ok(Sent::Done(
                    OpState::Failed,
                    "The car did not wake up before the deadline".into(),
                ));
            }
            tokio::time::sleep(WAKE_ASK).await;
        }
    }
    let (name, body) = endpoint(cmd);
    let req = Request::post(api(s, &format!("/api/1/vehicles/{vin}/command/{name}")), LIMIT).json(&body);
    match s.json(c, req, Kind::Command).await {
        Ok(v) => outcome(cmd, &v),
        Err(e) if needs_signing(&e) => Ok(Sent::Done(OpState::Failed, SIGNED.into())),
        Err(ApiError::Offline(_)) => Ok(Sent::Done(
            OpState::Failed,
            "The car could not be reached; it may be out of coverage".into(),
        )),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::brands::Brand;
    use crate::session::Reg;
    use homesm_oauth::Secret;

    fn fixture(name: &str) -> Json {
        let s = match name {
            "vehicles" => include_str!("../fixtures/tesla/vehicles.json"),
            "vehicle_data" => include_str!("../fixtures/tesla/vehicle_data.json"),
            "region" => include_str!("../fixtures/tesla/region.json"),
            "fleet_status" => include_str!("../fixtures/tesla/fleet_status.json"),
            _ => include_str!("../fixtures/tesla/command.json"),
        };
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn vehicle_data_maps_to_the_vehicle_values() {
        let s = status(&fixture("vehicle_data"));
        assert_eq!(s.charge_level, Some(42.0));
        assert_eq!(s.range.map(f64::round), Some(215_636.0), "133.99 miles");
        assert_eq!(s.charging, Some(ChargeState::Charging));
        assert_eq!(s.charge_power, Some(11_000.0));
        assert_eq!(s.charge_limit, Some(80.0));
        assert_eq!(s.charge_ends_at, Some(1_794_391_200_000 + 95 * 60_000));
        assert_eq!(s.latitude, Some(51.5110833));
        assert_eq!(s.locked, Some(false));
        assert_eq!(s.doors_open, Some(true), "the boot (rt) is open");
        assert_eq!(s.windows_open, Some(false));
        assert_eq!(s.climate, Some(false));
        assert_eq!(s.inside_temperature, Some(18.4));
        assert_eq!(s.odometer.map(f64::round), Some(25_300_175.0), "15,720.8 miles");
        assert_eq!(s.at, Some(1_794_391_200_000));
        assert_eq!(s.fuel_level, None);
        let stopped = status(
            &json!({"response": {"charge_state": {"charging_state": "Stopped", "minutes_to_full_charge": 30, "timestamp": 1}}}),
        );
        assert_eq!(stopped.charging, Some(ChargeState::Stopped));
        assert_eq!(stopped.charge_ends_at, None, "an end only while charging");
    }

    #[test]
    fn the_list_the_region_and_signed_commands() {
        let f = cars(&fixture("vehicles"));
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].vin, "5YJ3E1EA7KF317000");
        assert_eq!(f[0].maker_id, "100021");
        assert_eq!(f[0].model.as_deref(), Some("Model 3"));
        assert_eq!(f[0].name.as_deref(), Some("Silver bullet"));
        assert_eq!(f[1].model.as_deref(), Some("Model Y"));
        assert_eq!(f[1].name, None);
        assert_eq!(
            take_base(&fixture("region"), None).as_deref(),
            Some("https://fleet-api.prd.eu.vn.cloud.tesla.com")
        );
        assert_eq!(
            take_base(
                &json!({"response": {"fleet_api_base_url": "https://evil.example.com"}}),
                None
            ),
            None,
            "a token goes to Tesla's hosts only"
        );
        let st = fixture("fleet_status");
        assert_eq!(signed(&st, "5YJ3E1EA7KF317000"), Some(false));
        assert_eq!(signed(&st, "7SAYGDEE5PF000001"), Some(true));
    }

    #[test]
    fn commands_and_their_answers() {
        assert_eq!(
            endpoint(Cmd::SetChargeLimit(70)),
            ("set_charge_limit", json!({"percent": 70}))
        );
        assert_eq!(endpoint(Cmd::ClimateOn).0, "auto_conditioning_start");
        assert!(matches!(
            outcome(Cmd::Lock, &fixture("command")),
            Ok(Sent::Accepted(_))
        ));
        let no = |r: &str| json!({"response": {"result": false, "reason": r}});
        assert!(matches!(
            outcome(Cmd::StartCharging, &no("is_charging")),
            Ok(Sent::Accepted(_))
        ));
        assert_eq!(
            outcome(Cmd::StartCharging, &no("disconnected")),
            Ok(Sent::Done(OpState::Failed, "The car is not plugged in".into()))
        );
        assert_eq!(
            outcome(Cmd::Lock, &no("user_present")),
            Ok(Sent::Done(OpState::Failed, "Tesla said: user_present".into()))
        );
        assert!(needs_signing(&ApiError::Refused {
            status: 403,
            text:
                "Tesla said: Tesla Vehicle Command Protocol required in order to interact with the devices."
                    .into()
        }));
    }

    #[test]
    fn the_code_is_traded_with_the_audience() {
        let mut s = Session::new(
            Brand::Tesla,
            None,
            "https://home-sm.com/signed-in/".into(),
            Reg {
                client_id: "cid".into(),
                client_secret: Some(Secret::new("cs")),
                api_key: None,
                own: false,
            },
        );
        s.set("base", json!(EUROPE));
        let r = exchange_request(&s, "c0de", &Secret::new("v"));
        assert_eq!(r.url, "https://fleet-auth.prd.vn.cloud.tesla.com/oauth2/v3/token");
        let body = String::from_utf8(r.body.unwrap().1).unwrap();
        assert!(body.contains("grant_type=authorization_code&code=c0de&"));
        assert!(body.contains("client_id=cid&client_secret=cs"));
        assert!(body.ends_with("&audience=https%3A%2F%2Ffleet-api.prd.eu.vn.cloud.tesla.com"));
        let started = app(&s).start(&[]);
        assert!(
            started
                .url
                .starts_with("https://auth.tesla.com/oauth2/v3/authorize?response_type=code&client_id=cid")
        );
        assert!(
            started
                .url
                .contains("scope=openid+offline_access+vehicle_device_data")
        );
        assert_eq!(model("LRWYGCEK1PC000001"), Some("Model Y"));
    }
}
