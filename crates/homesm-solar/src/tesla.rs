//! A Tesla Powerwall 2 or Powerwall+ through its Backup Gateway's local API,
//! HTTPS on the home network with a certificate the gateway made itself: the
//! certificate shown at first contact is kept (its SHA-256 in the store) and
//! a changed one refused. Tesla documents none of this; the paths, fields,
//! units and signs are those the community's recorded answers show
//! (github.com/vloschiavo/powerwall2, the tesla_powerwall and pypowerwall
//! libraries):
//!
//! - `POST /api/login/Basic` with the customer password (`username`
//!   `customer`): a `token`, used as `Authorization: Bearer`, and the cookies
//!   `AuthCookie` and `UserRecord`, sent back; a refused password is HTTP
//!   401, too many sign-ins 429;
//! - `GET /api/meters/aggregates`, every read: `site`, `solar` and `battery`,
//!   each `instant_power` (W) and `energy_imported`, `energy_exported` (Wh):
//!   the site positive while the home draws, the solar while it produces,
//!   the battery while it discharges; the battery's imported its charge and
//!   exported its discharge; `load`, worked out by the gateway, is not
//!   taken;
//! - `GET /api/system_status/soe`, every read: `percentage`, which counts the
//!   5 % Tesla keeps back; shown as Tesla's app does, (p − 5) / 0.95;
//! - with the totals: `GET /api/operation` (`real_mode`,
//!   `backup_reserve_percent` on the same scale), `GET /api/system_status`
//!   (`nominal_full_pack_energy`, Wh, the usable 95 % of it the capacity;
//!   `battery_blocks`) and `GET /api/status` (`din`, `version`,
//!   `device_type`; no sign-in).
//!
//! A Powerwall 3 has no such API on the home network.

use homesm_modkit::local::{self, Call, Target, Trust};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use crate::model::{BATTERY, GRID, Ident, Kind, SOLAR, Thing, Values, percent, watts, wh};
use crate::source::Failure;

/// A Powerwall's one device: its site, solar and battery are its parts.
pub const KEY: &str = "powerwall";

pub const LOGIN: &str = "/api/login/Basic";
pub const AGGREGATES: &str = "/api/meters/aggregates";
pub const SOE: &str = "/api/system_status/soe";
pub const OPERATION: &str = "/api/operation";
pub const SYSTEM_STATUS: &str = "/api/system_status";
pub const STATUS: &str = "/api/status";
const LIMIT: usize = 256 * 1024;

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().chars().take(60).collect()
}

/// A level on the gateway's scale as Tesla's app shows it.
pub fn app(p: f64) -> Option<f64> {
    percent((p - 5.0) / 0.95).map(|x| (x * 10.0).round() / 10.0)
}

/// The site, the solar and the battery from the meters' aggregates, in
/// HomeSM's signs; the solar none where it never produced.
pub fn aggregates(v: &Value) -> Option<(Values, Option<Values>, Values)> {
    let part = |k: &str, turn: bool| {
        let m = &v[k];
        m.as_object()?;
        Some(Values {
            power: num(&m["instant_power"]).map(|w| watts(if turn { -w } else { w })),
            imported: num(&m["energy_imported"]).and_then(wh),
            exported: num(&m["energy_exported"]).and_then(wh),
            ..Default::default()
        })
    };
    let site = part("site", false)?;
    let battery = part("battery", true)?;
    let solar = part("solar", true)
        .filter(|s| s.exported.is_some_and(|e| e > 0.0) || s.power.is_some_and(|p| p != 0.0));
    Some((site, solar, battery))
}

/// What the module keeps between reads of the totals.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    pub gateway: Ident,
    pub capacity: Option<f64>,
    pub reserve: Option<f64>,
    pub mode: Option<String>,
}

/// `/api/status`: the gateway.
pub fn status(v: &Value) -> Ident {
    let model = match v["device_type"].as_str() {
        Some("teg") => "Backup Gateway 2",
        Some("hec") => "Backup Gateway",
        _ => "",
    };
    Ident {
        maker: "Tesla".into(),
        model: model.into(),
        serial: text(&v["din"]),
        version: text(&v["version"])
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned(),
    }
}

/// `/api/system_status`: the usable capacity.
pub fn system_status(v: &Value) -> Option<f64> {
    num(&v["nominal_full_pack_energy"])
        .filter(|c| *c > 0.0)
        .and_then(|c| wh(c * 0.95))
}

/// `/api/operation`: the reserve as the app shows it, and the mode.
pub fn operation(v: &Value) -> (Option<f64>, Option<String>) {
    let reserve = num(&v["backup_reserve_percent"]).and_then(app);
    let mode = v["real_mode"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(|m| m.chars().take(40).collect());
    (reserve, mode)
}

/// The things of one read: the Powerwall as one device, known by its
/// gateway, with the site (`grid`, the gateway's meter at the grid point),
/// the solar (where it ever produced) and the battery as its parts; of kind
/// `solar_inverter` with its solar, `home_battery` without.
pub fn things(agg: &Value, soe: Option<&Value>, kept: &Kept) -> Option<Vec<Thing>> {
    let (site, solar, mut battery) = aggregates(agg)?;
    battery.level = soe.and_then(|s| num(&s["percentage"])).and_then(app);
    battery.capacity = kept.capacity;
    battery.reserve = kept.reserve;
    battery.mode.clone_from(&kept.mode);
    let kind = if solar.is_some() {
        Kind::Inverter
    } else {
        Kind::Battery
    };
    let mut t = Thing::new(KEY, kind).with(GRID, Kind::Grid, site);
    if let Some(s) = solar {
        t = t.with(SOLAR, Kind::Inverter, s);
    }
    t = t.with(BATTERY, Kind::Battery, battery);
    t.ident = kept.gateway.clone();
    Some(vec![t])
}

/// One gateway on the home network.
pub struct Reader {
    target: Target,
    password: String,
    /// The certificate seen while it is added.
    learned: Option<Arc<Mutex<Option<String>>>>,
    token: Option<String>,
    cookies: Option<String>,
    kept: Kept,
}

impl Reader {
    /// A gateway with its certificate kept, or, with none, one being added:
    /// its certificate is learned.
    pub fn new(host: &str, port: u16, password: &str, certificate: Option<&str>) -> Reader {
        let (trust, learned) = match certificate {
            Some(c) => (Trust::Pin(c.to_owned()), None),
            None => {
                let (t, slot) = Trust::learn();
                (t, Some(slot))
            }
        };
        Reader {
            target: Target::secure(host.to_owned(), port, trust),
            password: password.to_owned(),
            learned,
            token: None,
            cookies: None,
            kept: Kept::default(),
        }
    }

    /// The certificate learned while it was added.
    pub fn certificate(&self) -> Option<String> {
        self.learned
            .as_ref()
            .and_then(|s| s.lock().ok().and_then(|g| g.clone()))
    }

    fn failed(&self, e: &std::io::Error) -> Failure {
        let at = self.target.authority();
        if local::is_other_certificate(e) {
            Failure::Certificate(format!(
                "the Powerwall at {at} shows another certificate than when it was added, so it is not trusted: if its gateway was replaced or reset, remove it here and add it again"
            ))
        } else {
            Failure::Unreachable(format!("nothing answers as a Powerwall at {at}: {e}"))
        }
    }

    async fn login(&mut self) -> Result<(), Failure> {
        let at = self.target.authority();
        let body =
            json!({"username": "customer", "password": self.password, "email": "", "force_sm_off": false});
        let a = local::send(&self.target, &Call::post(LOGIN, LIMIT).json(&body))
            .await
            .map_err(|e| self.failed(&e))?;
        match a.status {
            200 => {}
            400 | 401 | 403 => {
                return Err(Failure::Refused(format!(
                    "the Powerwall at {at} refused the password, the customer password set in the gateway's own page (often the last five characters of the password on the gateway's sticker); it is tried again in 30 minutes, or at once when it is added once more with \"Add a solar inverter or battery\" and the right password"
                )));
            }
            429 => {
                // Its own wait, where it says one (`Retry-After`, seconds).
                let wait = a
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .map(std::time::Duration::from_secs);
                return Err(Failure::Locked(
                    format!(
                        "the Powerwall at {at} is locked out by too many sign-ins; it is tried again in {} minutes",
                        crate::source::locked_wait(wait).as_secs().div_ceil(60)
                    ),
                    wait,
                ));
            }
            // A server error is a missed read: the gateway busy for a moment.
            s if s >= 500 => {
                return Err(Failure::Unreachable(format!(
                    "the Powerwall at {at} answered its sign-in with HTTP {s}"
                )));
            }
            s => {
                return Err(Failure::NotThis(format!(
                    "{at} answered HTTP {s} to a Powerwall's sign-in"
                )));
            }
        }
        if a.body.iter().all(u8::is_ascii_whitespace) {
            return Err(Failure::Unreachable(format!(
                "the Powerwall at {at} answered its sign-in with nothing"
            )));
        }
        let token = a
            .json()
            .and_then(|v| v["token"].as_str().map(str::to_owned))
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                Failure::NotThis(format!("{at} answered a sign-in, but not as a Powerwall does"))
            })?;
        let cookies: Vec<String> = ["AuthCookie", "UserRecord"]
            .iter()
            .filter_map(|n| a.cookie(n).map(|v| format!("{n}={v}")))
            .collect();
        self.token = Some(token);
        self.cookies = (!cookies.is_empty()).then(|| cookies.join("; "));
        Ok(())
    }

    async fn get(&mut self, path: &str, signed: bool) -> Result<Value, Failure> {
        let at = self.target.authority();
        for attempt in 0..2 {
            if signed && self.token.is_none() {
                self.login().await?;
            }
            let mut call = Call::get(path, LIMIT);
            if signed {
                if let Some(t) = &self.token {
                    call = call.header("Authorization", format!("Bearer {t}"));
                }
                if let Some(c) = &self.cookies {
                    call = call.header("Cookie", c.clone());
                }
            }
            let a = local::send(&self.target, &call)
                .await
                .map_err(|e| self.failed(&e))?;
            match a.status {
                // An empty answer is a missed read.
                200 if a.body.iter().all(u8::is_ascii_whitespace) => {
                    return Err(Failure::Unreachable(format!(
                        "the Powerwall at {at} answered {path} with nothing"
                    )));
                }
                200 => {
                    return a.json().ok_or_else(|| {
                        Failure::NotThis(format!("{at} answered {path}, but not as a Powerwall does"))
                    });
                }
                // A sign-in that ran out: once more with a new one.
                401 | 403 if signed && attempt == 0 => self.token = None,
                401 | 403 if signed => break,
                s => {
                    return Err(Failure::Unreachable(format!(
                        "the Powerwall at {at} answered {path} with HTTP {s}"
                    )));
                }
            }
        }
        Err(Failure::Refused(format!(
            "the Powerwall at {at} takes the password but refuses what it is asked with it"
        )))
    }

    pub async fn read(&mut self, totals: bool) -> Result<Vec<Thing>, Failure> {
        let at = self.target.authority();
        if totals {
            let gateway = self.get(STATUS, false).await?;
            let (reserve, mode) = operation(&self.get(OPERATION, true).await?);
            let capacity = system_status(&self.get(SYSTEM_STATUS, true).await?);
            self.kept = Kept {
                gateway: status(&gateway),
                capacity,
                reserve,
                mode,
            };
        }
        let agg = self.get(AGGREGATES, true).await?;
        let soe = self.get(SOE, true).await.ok();
        things(&agg, soe.as_ref(), &self.kept)
            .ok_or_else(|| Failure::NotThis(format!("{at} answers, but gives no meters as a Powerwall does")))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "aggregates" => include_str!("../tests/fixtures/tesla/aggregates.json"),
            "soe" => include_str!("../tests/fixtures/tesla/soe.json"),
            "operation" => include_str!("../tests/fixtures/tesla/operation.json"),
            "system_status" => include_str!("../tests/fixtures/tesla/system_status.json"),
            "status" => include_str!("../tests/fixtures/tesla/status.json"),
            _ => panic!("{name}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn kept() -> Kept {
        let (reserve, mode) = operation(&fixture("operation"));
        Kept {
            gateway: status(&fixture("status")),
            capacity: system_status(&fixture("system_status")),
            reserve,
            mode,
        }
    }

    /// A part of the Powerwall's one device.
    fn part<'a>(t: &'a [Thing], name: &str) -> &'a Values {
        t[0].stream(name).unwrap()
    }

    /// A day as the community's capture of firmware 21.44 recorded it (its
    /// serial numbers replaced): drawing 72 W, the panels giving 1,144 W,
    /// the battery charging with 60 W; its totals; the charge and the
    /// reserve as Tesla's app shows them; the capacity.
    #[test]
    fn a_day_as_recorded() {
        let t = things(&fixture("aggregates"), Some(&fixture("soe")), &kept()).unwrap();
        // One device, its site, solar and battery parts of it, each of its
        // own kind: the gateway's site meter is the grid's.
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].key.as_str(), t[0].kind.kind()),
            ("powerwall", "solar_inverter")
        );
        let parts: Vec<(&str, &str)> = t[0].parts().iter().map(|(p, k, _)| (*p, k.kind())).collect();
        assert_eq!(
            parts,
            [
                ("grid", "grid_meter"),
                ("solar", "solar_inverter"),
                ("battery", "home_battery")
            ]
        );
        let g = part(&t, "grid");
        assert_eq!(
            (g.power, g.imported, g.exported),
            (Some(72.0), Some(752_046.0), Some(348_464.0))
        );
        assert_eq!(t[0].ident.serial, "1232100-00-E--TG1210000000XY");
        assert_eq!(t[0].ident.model, "Backup Gateway 2");
        assert_eq!(t[0].ident.version, "21.44");
        let s = part(&t, "solar");
        assert_eq!(
            (s.power, s.exported, s.imported),
            (Some(-1144.0), Some(1_269_176.0), Some(2655.0))
        );
        let b = part(&t, "battery");
        assert_eq!(b.power, Some(60.0));
        // Charged in, discharged out, as the gateway's own battery block says.
        assert_eq!((b.imported, b.exported), (Some(642_500.0), Some(567_740.0)));
        // 42.415 % on the gateway's scale is 39.4 % in the app.
        assert_eq!(b.level, Some(39.4));
        // 30 % on the gateway's scale, 26.3 % in the app.
        assert_eq!(b.reserve, Some(26.3));
        assert_eq!(b.mode.as_deref(), Some("autonomous"));
        assert_eq!(b.capacity, Some(13_358.0));
    }

    /// Returning to the grid by day and discharging at night, built from the
    /// recorded answer; the app's scale at its ends.
    #[test]
    fn exporting_by_day_and_discharging_at_night() {
        let mut v = fixture("aggregates");
        v["site"]["instant_power"] = (-2500).into();
        v["solar"]["instant_power"] = 4200.into();
        v["battery"]["instant_power"] = (-1500).into();
        let t = things(&v, None, &Kept::default()).unwrap();
        assert_eq!(part(&t, "grid").power, Some(-2500.0));
        assert_eq!(part(&t, "solar").power, Some(-4200.0));
        assert_eq!(part(&t, "battery").power, Some(1500.0));
        v["site"]["instant_power"] = 300.into();
        v["solar"]["instant_power"] = 0.into();
        v["battery"]["instant_power"] = 900.into();
        let t = things(&v, Some(&json!({"percentage": 5.0})), &Kept::default()).unwrap();
        assert_eq!(part(&t, "battery").power, Some(-900.0));
        assert_eq!(part(&t, "battery").level, Some(0.0));
        assert_eq!(app(100.0), Some(100.0));
        assert_eq!(app(2.0), Some(0.0));
        // A Powerwall without panels: no solar, a battery of its kind.
        v["solar"]["energy_exported"] = 0.into();
        let t = things(&v, None, &Kept::default()).unwrap();
        assert_eq!(t[0].kind.kind(), "home_battery");
        let names: Vec<&str> = t[0].parts().iter().map(|(p, _, _)| *p).collect();
        assert_eq!(names, ["grid", "battery"]);
        // Not a Powerwall's answer.
        assert!(things(&json!({"site": 1}), None, &Kept::default()).is_none());
        // A total missing is none.
        v["site"]["energy_imported"] = Value::Null;
        assert_eq!(
            part(&things(&v, None, &Kept::default()).unwrap(), "grid").imported,
            None
        );
    }
}
