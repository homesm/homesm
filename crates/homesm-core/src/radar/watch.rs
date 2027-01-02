//! The rain radar device (docs/contracts/capabilities.md, "The rain radar"):
//! a device of a module named `radar` that has no process, at most one in a
//! home, added by a person. One task keeps every home's: it sleeps until
//! the next picture of the home's source is expected, then reads the pixels
//! within 25 km of the home's place in it and sends whether it rains within
//! 2 km and how far the nearest rain is. Without a rain radar device the
//! task waits and nothing is read.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol as proto;

use super::png::{Png, read};
use super::{Plan, Service};
use crate::api::ApiError;
use crate::core::{Core, lock};

pub const MODULE: &str = "radar";
const PART: &str = "main";
const CAP: &str = "rain_radar";
/// The window read around the home: half its side on the ground, and its
/// pixels (about 0.8 km each).
pub const REACH_M: f64 = 25_000.0;
pub const WINDOW_PX: u32 = 64;
const REACH_KM: f64 = 25.0;
/// Rain this close is rain at the home.
const HERE_KM: f64 = 2.0;
/// A source silent this long leaves the values unavailable.
const STALE: i64 = 30 * MINUTE;
/// The longest the task sleeps while there are devices: a place or a
/// setting changed elsewhere is seen within it.
const LONGEST: i64 = 30 * MINUTE;
/// A picture's outermost pixels are left out where a source draws its
/// area's edge (ARSO).
const EDGE: u32 = 3;

fn device_info(mid: &str, name: &str) -> proto::Device {
    proto::Device::new(
        mid.to_owned(),
        vec![proto::Identifier::new("vendor", format!("radar:{mid}"))],
        proto::Availability::Online,
        vec![proto::Part::new(PART, vec![proto::PartCapability::new(CAP)])],
    )
    .maker("homesm")
    .model("Rain radar")
    .kind("weather")
    .service(true)
    .suggested_name(name.to_owned())
}

/// Adds a home's rain radar device; the caller has checked the right, that
/// it has none and that it has a source.
pub fn add(core: &Arc<Core>, home: &str, name: &str) -> Result<String, ApiError> {
    let mid = format!("r{}", homesm_base::ids::random(8));
    lock(&core.adding).hint(MODULE, &mid, home);
    core.module_devices(MODULE, vec![device_info(&mid, name)], false);
    let id = lock(&core.model)
        .device_id_for(MODULE, &mid)
        .cloned()
        .ok_or_else(|| ApiError::internal("the rain radar was not added"))?;
    core.radar.wake.notify_one();
    Ok(id)
}

/// Is this pixel rain: at least half opaque and coloured; not grey, white
/// or black, nor DWD's magenta line where its radars' reach ends.
pub fn is_rain(p: [u8; 4], outline: bool) -> bool {
    let [r, g, b, a] = p;
    let chroma = r.max(g).max(b) - r.min(g).min(b);
    a >= 128 && chroma >= 40 && !(outline && r >= 160 && b >= 160 && g < 110)
}

/// Where the home is in a picture: its pixel (x, y, from the top left
/// corner), and the kilometres a pixel spans across and down.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    pub km_x: f64,
    pub km_y: f64,
    pub edge: u32,
}

/// The distance to the nearest rain within [`REACH_KM`] of the spot.
pub fn nearest(png: &Png, at: Spot, outline: bool) -> Result<Option<f64>, String> {
    let reach_rows = REACH_KM / at.km_y;
    let first = (at.y - reach_rows).floor().max(0.0) as u32;
    let last = ((at.y + reach_rows).ceil().max(0.0) as u32 + 1).min(png.height);
    let (w, h) = (png.width, png.height);
    let mut best: Option<f64> = None;
    png.rows(last, |y, row| {
        if y < first || y < at.edge || y + at.edge >= h {
            return;
        }
        let dy = (f64::from(y) + 0.5 - at.y) * at.km_y;
        for (x, p) in row.iter().enumerate() {
            let x = x as u32;
            if x < at.edge || x + at.edge >= w || !is_rain(*p, outline) {
                continue;
            }
            let dx = (f64::from(x) + 0.5 - at.x) * at.km_x;
            let d = (dx * dx + dy * dy).sqrt();
            if d <= REACH_KM && best.is_none_or(|b| d < b) {
                best = Some(d);
            }
        }
    })?;
    Ok(best)
}

/// Where the home is in a plan's picture for its device.
fn spot(plan: &Plan, png: &Png) -> Spot {
    match &plan.source.service {
        Service::Listed { bounds, .. } => {
            let (lat, lon) = plan.at;
            let (w, h) = (f64::from(png.width), f64::from(png.height));
            Spot {
                x: (lon - bounds.west) / (bounds.east - bounds.west) * w,
                y: (bounds.north - lat) / (bounds.north - bounds.south) * h,
                km_x: (bounds.east - bounds.west) / w * 111.32 * lat.to_radians().cos(),
                km_y: (bounds.north - bounds.south) / h * 110.57,
                edge: EDGE,
            }
        }
        Service::Wms(_) => {
            let km = 2.0 * REACH_M / 1000.0 / f64::from(WINDOW_PX);
            Spot {
                x: f64::from(png.width) / 2.0,
                y: f64::from(png.height) / 2.0,
                km_x: km,
                km_y: km,
                edge: 0,
            }
        }
    }
}

/// Reads one picture of a plan: the distance to the nearest rain.
async fn rain(core: &Core, plan: &Plan, at: i64, l: &super::Listing) -> Result<Option<f64>, String> {
    let bytes = match &plan.source.service {
        Service::Wms(_) => core.radar.window(plan, at).await?,
        Service::Listed { .. } => core
            .radar
            .picture(plan, at, l)
            .await
            .map_err(|e| e.message)?
            .to_vec(),
    };
    let png = read(&bytes)?;
    nearest(&png, spot(plan, &png), plan.source.outline)
}

/// The values to send: rain here, the nearest rain and the picture's time;
/// all unavailable without a reading.
fn readings(mid: &str, got: Option<(Option<f64>, i64)>, now: i64) -> Vec<proto::Reading> {
    let r = |value: &str, data: Data, q: Quality| {
        proto::Reading::new(mid, PART, CAP, value, data)
            .quality(q)
            .at(now)
    };
    match got {
        Some((d, frame)) => vec![
            r(
                "rain",
                Data::Bool(d.is_some_and(|d| d <= HERE_KM)),
                Quality::Fresh,
            ),
            match d {
                Some(d) => r("distance", Data::Number(d.round()), Quality::Fresh),
                None => r("distance", Data::Null, Quality::Unknown),
            },
            r("frame", Data::Text(format_rfc3339(frame)), Quality::Fresh),
        ],
        None => ["rain", "distance", "frame"]
            .iter()
            .map(|v| r(v, Data::Null, Quality::Unavailable))
            .collect(),
    }
}

/// What the task keeps of each device: the picture it read last, and
/// whether its values are unavailable now.
#[derive(Default)]
struct Seen {
    frame: Option<i64>,
    gone: bool,
}

/// Leaves a device's values unavailable, once.
fn gone(core: &Arc<Core>, mid: &str, seen: &mut Seen, now: i64) {
    if !seen.gone {
        core.module_readings(MODULE, readings(mid, None, now));
        seen.gone = true;
        seen.frame = None;
    }
}

/// Brings one device up to date; answers when it needs the task next.
async fn one(core: &Arc<Core>, home: &str, mid: &str, seen: &mut Seen, now: i64) -> Option<i64> {
    let Ok(plan) = super::plan(core, home) else {
        gone(core, mid, seen, now);
        return None;
    };
    let l = core.radar.listing(&plan, now).await;
    let Some(&(newest, _)) = l.frames.last() else {
        gone(core, mid, seen, now);
        return Some(l.next);
    };
    if now - newest > STALE {
        gone(core, mid, seen, now);
        return Some(l.next);
    }
    if seen.frame == Some(newest) {
        return Some(l.next);
    }
    match rain(core, &plan, newest, &l).await {
        Ok(d) => {
            core.module_readings(MODULE, readings(mid, Some((d, newest)), now));
            seen.frame = Some(newest);
            seen.gone = false;
            Some(l.next)
        }
        Err(e) => {
            tracing::debug!("the rain radar of {home}: {e}");
            Some(now + MINUTE)
        }
    }
}

/// Starts the task that keeps every home's rain radar device.
pub fn start(core: &Arc<Core>) {
    let core = core.clone();
    tokio::spawn(async move { run(core).await });
}

async fn run(core: Arc<Core>) {
    let mut seen: HashMap<String, Seen> = HashMap::new();
    loop {
        let now = now_ms();
        let devices: Vec<(String, String, String)> = lock(&core.model)
            .devices
            .values()
            .filter(|d| d.module == MODULE)
            .map(|d| (d.id.clone(), d.home.clone(), d.module_device.clone()))
            .collect();
        seen.retain(|id, _| devices.iter().any(|d| &d.0 == id));
        let mut wake: Option<i64> = None;
        for (id, home, mid) in &devices {
            let s = seen.entry(id.clone()).or_default();
            let next = one(&core, home, mid, s, now).await.unwrap_or(now + LONGEST);
            wake = Some(wake.map_or(next, |w| w.min(next)));
        }
        let sleep = wake.map(|w| (w - now_ms()).clamp(MINUTE / 6, LONGEST));
        tokio::select! {
            _ = async {
                match sleep {
                    Some(ms) => tokio::time::sleep(Duration::from_millis(ms as u64)).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
            _ = core.radar.wake.notified() => {}
            _ = core.stop.notified() => return,
        }
    }
}
