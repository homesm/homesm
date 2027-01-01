//! The small demo home built into the program: made from the description in
//! `demo/home.json`, in the API's own requests, when no story is there
//! (demo/story.rs), with a past of a few hours drawn around what its devices
//! read now.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{HOUR, MINUTE, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::when::minutes;
use super::{Demo, MODULE, MODULE_WAIT, adopt, ask, device, mark, named, resolve, wait};
use crate::core::{Core, lock};
use crate::history::StatKind;
use crate::model::{FIRST_HOME, ValueNames};

/// How long its devices' first values are waited for before the history is written.
const VALUES_WAIT: Duration = Duration::from_secs(10);
/// The demo home's past is written this far back at most, a point every
/// [`STEP_MS`]; readings are written to the files every [`BATCH`] points.
pub(super) const MAX_HOURS: i64 = 72;
pub(super) const STEP_MS: i64 = 5 * MINUTE;
const BATCH: usize = 4_000;
/// Requests in the description, and times a device was switched on in a day.
pub(super) const MAX_REQUESTS: usize = 200;
pub(super) const MAX_INTERVALS: usize = 8;

/// The description the demo home is made from.
pub(super) const HOME: &str = include_str!("home.json");

#[derive(Deserialize)]
pub(super) struct Description {
    pub(super) format: u32,
    /// The first run's request, without the password.
    pub(super) first_run: Json,
    /// The rooms, made before the simulated devices arrive, which then find theirs.
    pub(super) rooms: Vec<String>,
    /// Devices of the simulated module's demo home that the rest names.
    pub(super) devices: Vec<String>,
    /// Requests to the API, in order, as the resident. In a body and as a
    /// segment of a path, `sim:<id>` stands for the device the simulated
    /// module calls `<id>`, and `machine:this` for the machine HomeSM runs on.
    pub(super) requests: Vec<Asked>,
    pub(super) history: Past,
}

#[derive(Deserialize)]
pub(super) struct Asked {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) body: Json,
}

/// The home's past, written once: readings of the last hours, and lights
/// and plugs switched at the same times every day.
#[derive(Deserialize)]
pub(super) struct Past {
    pub(super) hours: i64,
    pub(super) series: Vec<Series>,
    pub(super) switched: Vec<Switched>,
}

/// Every value `capability.value` of a simulated device: its reading now,
/// moved over the day by `swing` (highest at `peak_hour`), with `noise`.
#[derive(Deserialize)]
pub(super) struct Series {
    pub(super) capability: String,
    pub(super) value: String,
    pub(super) swing: f64,
    pub(super) peak_hour: f64,
    pub(super) noise: f64,
    pub(super) step: f64,
    pub(super) min: Option<f64>,
    pub(super) max: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct Switched {
    pub(super) device: String,
    pub(super) capability: String,
    pub(super) value: String,
    /// When it was on, in the home's time: `["06:40", "07:25"]`.
    pub(super) on: Vec<(String, String)>,
    /// The rules that switched it on and off; the resident where left out.
    pub(super) on_by_rule: Option<String>,
    pub(super) off_by_rule: Option<String>,
}

/// Makes the demo home from its description: the first run, the rooms, the
/// simulated module with its demo home, the description's requests, and
/// the past, its requests sent through `app`, the program's one service.
/// The folder's mark, which says that the home is being made ([`claim`]),
/// names the resident once it is finished.
pub(super) async fn make_home<S>(core: &Arc<Core>, demo: &Demo, app: &S) -> Result<(), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    let d: Description =
        serde_json::from_str(HOME).map_err(|e| format!("the demo home's description: {e}"))?;
    if d.format != 1 || d.requests.len() > MAX_REQUESTS {
        return Err("the demo home's description is not of format 1".into());
    }
    // The resident never signs in: the password is made here and kept nowhere.
    let mut first = d.first_run.clone();
    first["person"]["password"] = json!(homesm_base::ids::secret(43));
    let session = ask(app, "POST", "/system/setup", &first).await?;
    let person = session["person"]["id"]
        .as_str()
        .ok_or("the demo home's first run named no person")?
        .to_owned();
    adopt(core, demo, &person).await?;
    // The demo shows Energy: on in its home (energy/switch.rs).
    ask(app, "PATCH", "/system", &json!({ "energy_on": true })).await?;
    for room in &d.rooms {
        let body = json!({ "name": room, "type": "room", "parent": FIRST_HOME });
        ask(app, "POST", "/places", &body).await?;
    }
    ask(
        app,
        "PATCH",
        &format!("/modules/{MODULE}"),
        &json!({ "enabled": true }),
    )
    .await?;
    wait("the simulated module did not start", MODULE_WAIT, || {
        core.host.is_running(MODULE)
    })
    .await?;
    ask(
        app,
        "POST",
        &format!("/modules/{MODULE}/setup"),
        &json!({ "flow": "demo" }),
    )
    .await?;
    wait(
        "the simulated module did not list its demo home",
        MODULE_WAIT,
        || d.devices.iter().all(|id| device(core, id).is_some()),
    )
    .await?;
    for r in &d.requests {
        let mut body = r.body.clone();
        resolve(core, &mut body)?;
        // A device named in the path, as one of its segments.
        let mut path = String::new();
        for seg in r.path.split('/').skip(1) {
            path.push('/');
            path.push_str(&named(core, seg)?.unwrap_or_else(|| seg.to_owned()));
        }
        ask(app, &r.method, &path, &body).await?;
    }
    // The past is drawn around what the devices read now.
    let _ = wait("", VALUES_WAIT, || {
        d.history.series.iter().all(|s| !readings(core, s).is_empty())
    })
    .await;
    write_past(core, &d.history, &person).await?;
    core.flush(false).await;
    mark(core, &person).await?;
    tracing::info!("the demo home was made");
    Ok(())
}

// ------------------------------------------------------------------ the past

/// The values a series is for, each with its reading now and how its
/// summaries are kept.
fn readings(core: &Core, s: &Series) -> Vec<(i64, f64, Option<StatKind>)> {
    let stat = Catalogue::get()
        .capability(&s.capability)
        .and_then(|c| c.value(&s.value))
        .and_then(|v| match v.statistics.as_deref() {
            Some("measurement") => Some(StatKind::Measurement),
            _ => None,
        });
    let m = lock(&core.model);
    m.values
        .iter()
        .filter(|(k, _)| {
            k.2 == s.capability && k.3 == s.value && m.devices.get(&k.0).is_some_and(|d| d.module == MODULE)
        })
        .filter_map(|(k, v)| match v.data {
            Data::Number(n) => Some((*m.value_ids.get(k)?, n, stat)),
            _ => None,
        })
        .collect()
}

/// A number between -1 and 1 that is the same for the same `seed` and `n`.
pub(super) fn noise(seed: i64, n: i64) -> f64 {
    let mut x = (seed as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((n as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    x ^= x >> 31;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 29;
    (x % 20_001) as f64 / 10_000.0 - 1.0
}

/// How far a value that is highest at `peak_hour` is from its middle at `t`,
/// between -1 and 1.
fn wave(tz: &TimeZone, t: i64, peak_hour: f64) -> f64 {
    let c = tz.civil(t);
    let hour = f64::from(c.hour) + f64::from(c.minute) / 60.0;
    ((hour - peak_hour) / 24.0 * std::f64::consts::TAU).cos()
}

/// A series' points from `from` to just before `now`, ending at `base`.
pub(super) fn points(
    s: &Series,
    tz: &TimeZone,
    seed: i64,
    base: f64,
    from: i64,
    now: i64,
) -> Vec<(i64, f64)> {
    let at_now = wave(tz, now, s.peak_hour);
    let step = if s.step > 0.0 { s.step } else { 1.0 };
    let mut out = Vec::new();
    let mut t = from - from.rem_euclid(STEP_MS);
    while t < now {
        let mut v = base + s.swing * (wave(tz, t, s.peak_hour) - at_now) + s.noise * noise(seed, t / STEP_MS);
        if let Some(min) = s.min {
            v = v.max(min);
        }
        if let Some(max) = s.max {
            v = v.min(max);
        }
        // To the step, without the digits a multiplication leaves behind.
        out.push((t, ((v / step).round() * step * 1e6).round() / 1e6));
        t += STEP_MS;
    }
    out
}

/// When a thing that is on at `on` each day was switched, from `from` to
/// `now`: (when, on). One still on at `now` was not switched on that last time.
pub(super) fn switches(on: &[(i64, i64)], tz: &TimeZone, from: i64, now: i64) -> Vec<(i64, bool)> {
    let is_on = |t: i64| {
        let c = tz.civil(t);
        let m = i64::from(c.hour) * 60 + i64::from(c.minute);
        on.iter().any(|(a, b)| (*a..*b).contains(&m))
    };
    let mut out = Vec::new();
    let mut t = from - from.rem_euclid(MINUTE);
    let mut was = is_on(t);
    while t < now {
        t += MINUTE;
        let now_on = is_on(t);
        if now_on != was {
            out.push((t, now_on));
            was = now_on;
        }
    }
    if out.last().is_some_and(|(_, on)| *on) {
        out.pop();
    }
    out
}

/// Writes the demo home's past into its history: readings, state changes
/// and the activity log, as if the home had run for the hours before now.
async fn write_past(core: &Arc<Core>, past: &Past, person: &str) -> Result<(), String> {
    let now = now_ms();
    let from = now - past.hours.clamp(1, MAX_HOURS) * HOUR;
    let tz = core.home_time_zone(FIRST_HOME);
    let mut pending = 0;
    for s in &past.series {
        for (value_id, base, stat) in readings(core, s) {
            let pts = points(s, &tz, value_id, base, from, now);
            pending += pts.len();
            {
                let mut h = lock(&core.history);
                // The devices' readings of now opened periods of now: the
                // past would be older than them, and dropped.
                if stat.is_some() {
                    h.drop_running(value_id);
                }
                for (t, v) in pts {
                    h.number(value_id, t, Some(v), stat);
                }
            }
            if pending >= BATCH {
                core.flush(false).await;
                pending = 0;
            }
        }
    }
    for s in &past.switched {
        let id = s.device.strip_prefix("sim:").unwrap_or(&s.device);
        let did = device(core, id).ok_or_else(|| format!("the demo home has no simulated device {id}"))?;
        let key: ValueNames = (did.clone(), "main".into(), s.capability.clone(), s.value.clone());
        let Some(value_id) = lock(&core.model).value_ids.get(&key).copied() else {
            continue;
        };
        let on: Vec<(i64, i64)> =
            s.on.iter()
                .take(MAX_INTERVALS)
                .filter_map(|(a, b)| Some((minutes(a)?, minutes(b)?)))
                .collect();
        let cause = |rule: &Option<String>| match rule {
            Some(rule) => Cause {
                by: CauseBy::Rule,
                id: Some(rule.clone()),
                parent: None,
            },
            None => Cause {
                by: CauseBy::Person,
                id: Some(person.to_owned()),
                parent: None,
            },
        };
        let (by_on, by_off) = (cause(&s.on_by_rule), cause(&s.off_by_rule));
        let mut h = lock(&core.history);
        for (t, on) in switches(&on, &tz, from, now) {
            h.state(value_id, t, i64::from(on), None);
            h.activity(
                t,
                "change",
                (Some(&did), Some("main"), Some(&s.capability), Some(&s.value)),
                Some(&json!(on)),
                None,
                Some(if on { &by_on } else { &by_off }),
                None,
                FIRST_HOME,
            );
        }
    }
    lock(&core.history).order_recent();
    Ok(())
}
