//! The rain radar (docs/maps.md, "Rain radar"; decision A57): a national
//! weather service's own radar pictures, fetched by the core from four named
//! services and no other, kept in `map-radar/` in the data folder and passed
//! on as they came. Each home takes the first source whose area holds its
//! place (or the one chosen in `maps.radar`); the pictures cover the four
//! zoom-7 tiles around the home (a WMS source) or the source's own area
//! (ARSO). Nothing is fetched while no browser shows the radar and no rain
//! radar device reads it (`watch.rs`).

mod png;
#[cfg(test)]
mod tests;
mod watch;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body as AxBody;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use bytes::Bytes;
use homesm_base::time::{Civil, MINUTE, SECOND, format_rfc3339, now_ms, parse_rfc3339};
use homesm_modkit::https::{Client, Request};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::{Notify, Semaphore};

use crate::api::{ApiError, Auth, Body, R, ok};
use crate::core::{Core, lock};
use crate::model::Right;

pub use watch::{MODULE, start};

/// `maps.radar` when it was never set.
pub const AUTO: &str = "auto";
pub const OFF: &str = "off";

/// The only hosts the radar reaches.
const HOSTS: [&str; 4] = [
    "vreme.arso.gov.si",
    "maps.dwd.de",
    "opengeo.ncep.noaa.gov",
    "geo.weather.gc.ca",
];
/// How far back the pictures go.
const BACK: i64 = 2 * 3600 * SECOND;
/// Pictures are shown one per this much time: the first of each such slot.
const SLOT: i64 = 5 * MINUTE;
const SLOTS: i64 = BACK / SLOT;
pub const MAX_FRAMES: usize = SLOTS as usize;
/// The zoom of a WMS source's area, and its side in tiles.
const ZOOM: u32 = 7;
const SIDE: u32 = 2;
const PICTURE_PX: u32 = 256 * SIDE;
const STORE_MAX: u64 = 8 * 1024 * 1024;
const STORE_LOW: u64 = 6 * 1024 * 1024;
/// A picture older than this is not kept.
const KEEP: i64 = 3 * 3600 * SECOND;
const PICTURE_MAX: usize = 2 * 1024 * 1024;
const LIST_MAX: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const FETCHES: usize = 2;
/// The least time between two readings of a source's list.
const RELIST: i64 = MINUTE;
/// Lists kept, one per source and area.
const LISTS: usize = 8;
const BROWSER_CACHE: &str = "private, max-age=10800";

/// An area in degrees: south, west, north, east.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

const fn b(south: f64, west: f64, north: f64, east: f64) -> Bounds {
    Bounds {
        south,
        west,
        north,
        east,
    }
}

impl Bounds {
    fn holds(&self, lat: f64, lon: f64) -> bool {
        (self.south..=self.north).contains(&lat) && (self.west..=self.east).contains(&lon)
    }
    fn json(&self) -> Json {
        let r = |v: f64| (v * 1e4).round() / 1e4;
        json!({ "south": r(self.south), "west": r(self.west), "north": r(self.north), "east": r(self.east) })
    }
}

/// A WMS layer that draws the radar in Web Mercator.
pub struct Layer {
    /// Where this layer of the source is taken (NOAA's regions); any place
    /// when empty.
    covers: &'static [Bounds],
    /// The layer's own `GetCapabilities`, for its times.
    capabilities: &'static str,
    url: &'static str,
    layer: &'static str,
    format: &'static str,
}

pub enum Service {
    Wms(&'static [Layer]),
    /// A list of the last pictures, each of the same area in degrees.
    Listed {
        list: &'static str,
        base: &'static str,
        bounds: Bounds,
    },
}

pub struct Source {
    pub id: &'static str,
    /// As the service's credit names it.
    pub name: &'static str,
    pub link: &'static str,
    /// How often the service makes a picture, and how long after its time
    /// one is ready, about.
    pub every: i64,
    ready: i64,
    pub service: Service,
    /// Its pictures draw a magenta line where its radars' reach ends (DWD).
    outline: bool,
}

/// The sources, in the order the automatic choice tries them.
pub static SOURCES: [Source; 4] = [
    Source {
        id: "noaa",
        name: "NOAA/NWS",
        link: "https://www.weather.gov/disclaimer",
        // A picture every 2 minutes, shown every 5.
        every: 5 * MINUTE,
        ready: 3 * MINUTE,
        service: Service::Wms(&[
            Layer {
                covers: &[b(24.0, -125.0, 49.0, -66.9)],
                capabilities: "https://opengeo.ncep.noaa.gov/geoserver/conus/conus_bref_qcd/ows?service=WMS&version=1.3.0&request=GetCapabilities",
                url: "https://opengeo.ncep.noaa.gov/geoserver/conus/conus_bref_qcd/ows",
                layer: "conus_bref_qcd",
                format: "image/png8",
            },
            Layer {
                covers: &[b(51.0, -170.0, 72.0, -141.0), b(54.5, -141.0, 60.0, -130.0)],
                capabilities: "https://opengeo.ncep.noaa.gov/geoserver/alaska/alaska_bref_qcd/ows?service=WMS&version=1.3.0&request=GetCapabilities",
                url: "https://opengeo.ncep.noaa.gov/geoserver/alaska/alaska_bref_qcd/ows",
                layer: "alaska_bref_qcd",
                format: "image/png8",
            },
            Layer {
                covers: &[b(18.5, -161.0, 22.5, -154.0)],
                capabilities: "https://opengeo.ncep.noaa.gov/geoserver/hawaii/hawaii_bref_qcd/ows?service=WMS&version=1.3.0&request=GetCapabilities",
                url: "https://opengeo.ncep.noaa.gov/geoserver/hawaii/hawaii_bref_qcd/ows",
                layer: "hawaii_bref_qcd",
                format: "image/png8",
            },
            Layer {
                covers: &[b(17.5, -68.0, 18.7, -65.0)],
                capabilities: "https://opengeo.ncep.noaa.gov/geoserver/carib/carib_bref_qcd/ows?service=WMS&version=1.3.0&request=GetCapabilities",
                url: "https://opengeo.ncep.noaa.gov/geoserver/carib/carib_bref_qcd/ows",
                layer: "carib_bref_qcd",
                format: "image/png8",
            },
            Layer {
                covers: &[b(13.0, 144.5, 14.0, 145.2)],
                capabilities: "https://opengeo.ncep.noaa.gov/geoserver/guam/guam_bref_qcd/ows?service=WMS&version=1.3.0&request=GetCapabilities",
                url: "https://opengeo.ncep.noaa.gov/geoserver/guam/guam_bref_qcd/ows",
                layer: "guam_bref_qcd",
                format: "image/png8",
            },
        ]),
        outline: false,
    },
    Source {
        id: "geomet",
        name: "Environment and Climate Change Canada",
        link: "https://eccc-msc.github.io/open-data/licence/readme_en/",
        every: 6 * MINUTE,
        ready: 4 * MINUTE,
        service: Service::Wms(&[Layer {
            covers: &[],
            capabilities: "https://geo.weather.gc.ca/geomet?service=WMS&version=1.3.0&request=GetCapabilities&layer=RADAR_1KM_RRAI",
            url: "https://geo.weather.gc.ca/geomet",
            layer: "RADAR_1KM_RRAI",
            format: "image/png",
        }]),
        outline: false,
    },
    Source {
        id: "dwd",
        name: "Deutscher Wetterdienst",
        link: "https://www.dwd.de/copyright",
        every: 5 * MINUTE,
        ready: 5 * MINUTE,
        service: Service::Wms(&[Layer {
            covers: &[],
            capabilities: "https://maps.dwd.de/geoserver/dwd/Niederschlagsradar/wms?service=WMS&version=1.3.0&request=GetCapabilities",
            url: "https://maps.dwd.de/geoserver/dwd/wms",
            layer: "dwd:Niederschlagsradar",
            format: "image/png8",
        }]),
        outline: true,
    },
    Source {
        id: "arso",
        name: "ARSO",
        link: "https://meteo.arso.gov.si/met/en/about/",
        every: 5 * MINUTE,
        ready: 9 * MINUTE,
        service: Service::Listed {
            list: "https://vreme.arso.gov.si/api/1.0/inca_precip_data/",
            base: "https://vreme.arso.gov.si",
            bounds: b(44.67, 12.1, 47.42, 17.44),
        },
        outline: false,
    },
];

/// Where the automatic choice takes each source, tried in this order
/// (docs/maps.md, "Which source a home has").
pub static AREAS: [(Bounds, &str); 13] = [
    // Canada south of the 49th parallel: Ontario's south, eastern Ontario
    // and Quebec, the Maritimes, Victoria.
    (b(42.6, -82.6, 45.0, -79.0), "geomet"),
    (b(45.0, -79.0, 49.0, -64.0), "geomet"),
    (b(43.3, -66.9, 49.0, -59.5), "geomet"),
    (b(48.2, -125.0, 49.0, -123.2), "geomet"),
    // The United States: the 48 states, Alaska, Hawaii, Puerto Rico, Guam.
    (b(24.0, -125.0, 49.0, -66.9), "noaa"),
    (b(51.0, -170.0, 72.0, -141.0), "noaa"),
    (b(54.5, -141.0, 60.0, -130.0), "noaa"),
    (b(18.5, -161.0, 22.5, -154.0), "noaa"),
    (b(17.5, -68.0, 18.7, -65.0), "noaa"),
    (b(13.0, 144.5, 14.0, 145.2), "noaa"),
    // The rest of Canada.
    (b(41.6, -141.0, 84.0, -52.0), "geomet"),
    // Central Europe: the smaller area before the larger one it meets.
    (b(45.0, 12.4, 47.2, 17.1), "arso"),
    (b(46.6, 5.4, 55.4, 15.4), "dwd"),
];

pub fn source(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|s| s.id == id)
}

/// Whether `v` is a value of `maps.radar`.
pub fn valid_setting(v: &str) -> bool {
    v == AUTO || v == OFF || source(v).is_some()
}

/// What a home's radar draws: its source, the layer and the area.
#[derive(Clone)]
pub struct Plan {
    pub source: &'static Source,
    layer: Option<&'static Layer>,
    /// As addresses name it: `7-<x>-<y>` (the area's top-left tile), or `all`.
    pub area: String,
    pub bounds: Bounds,
    /// The area in Web Mercator metres, for a WMS source.
    mercator: Option<[f64; 4]>,
    /// The home's place.
    pub at: (f64, f64),
}

/// Why a home has no radar, as `Radar.none` says it.
#[derive(Debug, PartialEq)]
pub enum None_ {
    Off,
    NoPlace,
    NotCovered,
}

impl None_ {
    pub fn code(&self) -> &'static str {
        match self {
            None_::Off => "off",
            None_::NoPlace => "no_place",
            None_::NotCovered => "not_covered",
        }
    }
}

const EARTH: f64 = 6_378_137.0;

/// Web Mercator metres of a place.
fn mercator(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-85.0511, 85.0511).to_radians();
    (
        EARTH * lon.to_radians(),
        EARTH * (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln(),
    )
}

/// The latitude of a tile row's top edge.
fn tile_lat(y: f64, n: f64) -> f64 {
    (std::f64::consts::PI * (1.0 - 2.0 * y / n))
        .sinh()
        .atan()
        .to_degrees()
}

/// The four zoom-7 tiles whose shared corner is nearest the place.
fn wms_area(lat: f64, lon: f64) -> (String, Bounds, [f64; 4]) {
    let n = f64::from(1u32 << ZOOM);
    let (mx, my) = mercator(lat, lon);
    let world = 2.0 * std::f64::consts::PI * EARTH;
    let fx = (mx / world + 0.5) * n;
    let fy = (0.5 - my / world) * n;
    let max = f64::from((1u32 << ZOOM) - SIDE);
    let tx = (fx.round() - 1.0).clamp(0.0, max);
    let ty = (fy.round() - 1.0).clamp(0.0, max);
    let side = f64::from(SIDE);
    let tile = world / n;
    let half = world / 2.0;
    let m = [
        tx * tile - half,
        half - (ty + side) * tile,
        (tx + side) * tile - half,
        half - ty * tile,
    ];
    let bounds = b(
        tile_lat(ty + side, n),
        tx / n * 360.0 - 180.0,
        tile_lat(ty, n),
        (tx + side) / n * 360.0 - 180.0,
    );
    (format!("{ZOOM}-{}-{}", tx as u32, ty as u32), bounds, m)
}

/// A home's radar from the setting and its place.
pub fn plan_for(setting: &str, place: Option<(f64, f64)>) -> Result<Plan, None_> {
    if setting == OFF {
        return Err(None_::Off);
    }
    let (lat, lon) = place.ok_or(None_::NoPlace)?;
    let source = match source(setting) {
        Some(s) => s,
        None => AREAS
            .iter()
            .find(|(a, _)| a.holds(lat, lon))
            .and_then(|(_, id)| source(id))
            .ok_or(None_::NotCovered)?,
    };
    Ok(match &source.service {
        Service::Wms(layers) => {
            let layer = layers
                .iter()
                .find(|l| l.covers.iter().any(|c| c.holds(lat, lon)))
                .or_else(|| layers.first());
            let (area, bounds, m) = wms_area(lat, lon);
            Plan {
                source,
                layer,
                area,
                bounds,
                mercator: Some(m),
                at: (lat, lon),
            }
        }
        Service::Listed { bounds, .. } => Plan {
            source,
            layer: None,
            area: "all".into(),
            bounds: *bounds,
            mercator: None,
            at: (lat, lon),
        },
    })
}

/// The installation's `maps.radar`.
pub fn setting(core: &Core) -> String {
    lock(&core.model)
        .meta
        .map_radar
        .clone()
        .filter(|v| valid_setting(v))
        .unwrap_or_else(|| AUTO.to_owned())
}

/// A home's radar now.
pub fn plan(core: &Core, home: &str) -> Result<Plan, None_> {
    let place = lock(&core.model).location_of(home);
    plan_for(&setting(core), place)
}

/// `20261111T231000Z`: a picture's time in its address and file name.
pub fn stamp(ms: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

fn unstamp(s: &str) -> Option<i64> {
    let s = s.strip_suffix(".png").unwrap_or(s);
    let b = s.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let iso = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[9..11],
        &s[11..13],
        &s[13..15]
    );
    parse_rfc3339(&iso)
}

/// `2026-11-11T23:10:00Z`, as a WMS takes a time.
fn iso(ms: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// An ISO 8601 period of hours, minutes and seconds, in ms (`PT5M`).
fn period(p: &str) -> Option<i64> {
    let mut rest = p.strip_prefix("PT")?;
    let mut ms = 0i64;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        let n: i64 = rest[..end].parse().ok()?;
        let unit = rest[end..].chars().next()?;
        ms += n * match unit {
            'H' => 3600 * SECOND,
            'M' => MINUTE,
            'S' => SECOND,
            _ => return None,
        };
        rest = &rest[end + 1..];
    }
    (ms > 0).then_some(ms)
}

/// A WMS dimension's text and its default, by its name in any case.
fn dimension<'a>(caps: &'a str, name: &str) -> Option<(&'a str, Option<&'a str>)> {
    let mut from = 0;
    while let Some(i) = caps[from..].find("<Dimension") {
        let at = from + i;
        let open_end = at + caps[at..].find('>')?;
        let tag = &caps[at..open_end];
        let close = open_end + caps[open_end..].find("</Dimension>")?;
        let named = tag
            .split("name=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .is_some_and(|n| n.eq_ignore_ascii_case(name));
        if named {
            let default = tag.split("default=\"").nth(1).and_then(|r| r.split('"').next());
            return Some((caps[open_end + 1..close].trim(), default));
        }
        from = close;
    }
    None
}

/// The times a WMS layer has from `lo` to `hi`, oldest first: its time
/// dimension's instants and intervals (`start/end/PT5M`).
fn wms_times(dim: &str, lo: i64, hi: i64) -> Vec<i64> {
    let mut out = Vec::new();
    for item in dim.split(',').map(str::trim) {
        let mut p = item.split('/');
        match (p.next(), p.next(), p.next()) {
            (Some(t), None, None) => {
                if let Some(t) = parse_rfc3339(t).filter(|t| (lo..=hi).contains(t)) {
                    out.push(t);
                }
            }
            (Some(a), Some(z), Some(step)) => {
                let (Some(a), Some(z), Some(step)) = (parse_rfc3339(a), parse_rfc3339(z), period(step))
                else {
                    continue;
                };
                let first = if a >= lo {
                    a
                } else {
                    a + (lo - a + step - 1) / step * step
                };
                let mut t = first;
                while t <= z.min(hi) {
                    out.push(t);
                    t += step;
                }
            }
            _ => {}
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The times shown, oldest first: the first of each 5-minute slot (so a
/// source with a picture every 2 minutes shows one about every 5, and the
/// same ones at every reading, which a browser keeps), in the last
/// [`SLOTS`] slots: two hours, [`MAX_FRAMES`] at most.
fn thin(times: &[i64]) -> Vec<i64> {
    let mut kept: Vec<i64> = Vec::new();
    for &t in times {
        if kept
            .last()
            .is_none_or(|&l| t.div_euclid(SLOT) > l.div_euclid(SLOT))
        {
            kept.push(t);
        }
    }
    // The last two hours' slots, the newest's included.
    let newest = kept.last().map_or(0, |t| t.div_euclid(SLOT));
    kept.retain(|t| t.div_euclid(SLOT) > newest - SLOTS);
    // A slot the list starts inside has a late first picture: left out when
    // it is close to the next.
    if kept.len() > 1 && kept[1] - kept[0] < SLOT / 2 {
        kept.remove(0);
    }
    kept
}

/// ARSO's list: each picture's time and its path on the host.
fn listed(j: &Json) -> Vec<(i64, String)> {
    j.as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|e| e["mode"].as_str().is_none_or(|m| m == "ANL"))
        .filter_map(|e| {
            let t = parse_rfc3339(e["valid"].as_str()?)?;
            let path = e["path"].as_str()?;
            let fine = path.starts_with('/')
                && path.ends_with(".png")
                && !path.contains("..")
                && path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/._-+".contains(&c));
            fine.then(|| (t, path.to_owned()))
        })
        .collect()
}

/// A source's pictures for one area, as last read.
#[derive(Clone, Default)]
pub struct Listing {
    /// Oldest first; a listed source's path for each.
    pub frames: Vec<(i64, Option<String>)>,
    /// When the next picture is expected.
    pub next: i64,
    read_at: i64,
    pub problem: Option<String>,
}

pub struct Radar {
    client: Client,
    /// Tests send every request to a fake on this machine:
    /// `https://<host>/<path>` becomes `<base>/<host>/<path>`.
    rewrite: Option<String>,
    dir: PathBuf,
    fetches: Semaphore,
    /// One source's list is read at a time.
    reading: tokio::sync::Mutex<()>,
    lists: Mutex<HashMap<(&'static str, String), Listing>>,
    stored: Arc<Mutex<Option<u64>>>,
    store: (u64, u64),
    /// Wakes the rain radar devices' task: a device was added, or a setting
    /// or a place changed.
    pub wake: Notify,
    /// Reaches no service (a demo, demo.rs).
    closed: bool,
}

impl Radar {
    pub fn new(data_dir: &std::path::Path) -> Radar {
        Radar::with(data_dir, HOSTS.iter().map(|h| (*h).to_owned()).collect(), None)
    }

    pub fn with(data_dir: &std::path::Path, hosts: Vec<String>, rewrite: Option<String>) -> Radar {
        Radar {
            client: Client::new(hosts),
            rewrite,
            dir: data_dir.join("map-radar"),
            fetches: Semaphore::new(FETCHES),
            reading: tokio::sync::Mutex::new(()),
            lists: Mutex::new(HashMap::new()),
            stored: Arc::new(Mutex::new(None)),
            store: (STORE_MAX, STORE_LOW),
            wake: Notify::new(),
            closed: false,
        }
    }

    /// A radar that reaches no service (a demo, demo.rs): every fetch ends
    /// in [`Radar::fetch`] before it is sent.
    pub fn closed(data_dir: &std::path::Path) -> Radar {
        Radar {
            closed: true,
            ..Radar::new(data_dir)
        }
    }

    fn url(&self, u: &str) -> String {
        match &self.rewrite {
            Some(base) => format!("{base}/{}", u.trim_start_matches("https://")),
            None => u.to_owned(),
        }
    }

    async fn fetch(
        &self,
        url: &str,
        limit: usize,
        accept: &'static str,
    ) -> Result<homesm_modkit::https::Response, String> {
        if self.closed {
            return Err("a demo reaches no radar service".into());
        }
        let req = Request::get(self.url(url), limit).timeout(TIMEOUT).accept(accept);
        let res = self.client.send(&req).await?;
        tracing::debug!(
            "the rain radar fetched {} B from {}",
            res.body.len(),
            homesm_modkit::https::parse_url(url)
                .map(|u| u.host)
                .unwrap_or_default()
        );
        if res.status != 200 {
            return Err(format!("the radar service answered {}", res.status));
        }
        Ok(res)
    }

    /// The pictures of a plan, read from the service when the newest known
    /// is past `next` and the last reading at least a minute ago.
    pub async fn listing(&self, plan: &Plan, now: i64) -> Listing {
        let key = (plan.source.id, plan.area.clone());
        let had = lock(&self.lists).get(&key).cloned();
        if let Some(l) = &had
            && (now < l.next || now - l.read_at < RELIST)
        {
            return l.clone();
        }
        let _one = self.reading.lock().await;
        // Another reading may have finished meanwhile.
        if let Some(l) = lock(&self.lists).get(&key)
            && now - l.read_at < RELIST
        {
            return l.clone();
        }
        let mut l = had.unwrap_or_default();
        l.read_at = now;
        match self.read_list(plan, now).await {
            Ok(frames) => {
                let newest = frames.last().map(|f| f.0);
                l.problem = None;
                l.frames = frames;
                l.next = match newest {
                    Some(t) if t + plan.source.every + plan.source.ready > now => {
                        t + plan.source.every + plan.source.ready
                    }
                    _ => now + RELIST,
                };
            }
            Err(e) => {
                tracing::debug!("the rain radar's list from {}: {e}", plan.source.id);
                l.problem = Some(e);
                l.next = now + RELIST;
            }
        }
        let mut lists = lock(&self.lists);
        if lists.len() >= LISTS && !lists.contains_key(&key) {
            let oldest = lists
                .iter()
                .min_by_key(|(_, v)| v.read_at)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                lists.remove(&k);
            }
        }
        lists.insert(key, l.clone());
        l
    }

    async fn read_list(&self, plan: &Plan, now: i64) -> Result<Vec<(i64, Option<String>)>, String> {
        match (&plan.source.service, plan.layer) {
            (Service::Wms(_), Some(layer)) => {
                let res = self
                    .fetch(layer.capabilities, LIST_MAX, "application/xml, text/xml, */*")
                    .await?;
                let caps = String::from_utf8_lossy(&res.body);
                let (dim, _) = dimension(&caps, "time").ok_or("the radar service lists no times")?;
                // A nowcast's times go ahead of its newest analysis.
                let analysed = dimension(&caps, "reference_time")
                    .and_then(|(_, d)| d)
                    .and_then(parse_rfc3339);
                let hi = analysed.map_or(now, |a| a.min(now));
                let times = wms_times(dim, now - BACK - 15 * MINUTE, hi);
                Ok(thin(&times).into_iter().map(|t| (t, None)).collect())
            }
            (Service::Listed { list, .. }, _) => {
                let res = self.fetch(list, LIST_MAX, "application/json").await?;
                let j: Json =
                    serde_json::from_slice(&res.body).map_err(|e| format!("the radar's list: {e}"))?;
                let all = listed(&j);
                let times: Vec<i64> = all.iter().map(|f| f.0).filter(|t| *t <= now + MINUTE).collect();
                let kept = thin(&times);
                Ok(all
                    .into_iter()
                    .filter(|(t, _)| kept.contains(t))
                    .map(|(t, p)| (t, Some(p)))
                    .collect())
            }
            _ => Err("the source has no layer".into()),
        }
    }

    fn file(&self, plan: &Plan, at: i64) -> PathBuf {
        self.dir
            .join(format!("{}-{}-{}.png", plan.source.id, plan.area, stamp(at)))
    }

    /// The address of a WMS picture of `bbox` (Web Mercator metres).
    fn getmap(layer: &Layer, bbox: [f64; 4], px: u32, at: i64) -> String {
        format!(
            "{}?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS={}&STYLES=&CRS=EPSG:3857&BBOX={:.1},{:.1},{:.1},{:.1}&WIDTH={px}&HEIGHT={px}&FORMAT={}&TRANSPARENT=TRUE&TIME={}",
            layer.url,
            layer.layer,
            bbox[0],
            bbox[1],
            bbox[2],
            bbox[3],
            layer.format.replace('/', "%2F"),
            iso(at)
        )
    }

    /// A PNG from the service, checked: a service may answer an error as XML.
    async fn png(&self, url: &str) -> Result<Vec<u8>, String> {
        let _turn = self.fetches.acquire().await.map_err(|e| e.to_string())?;
        let res = self.fetch(url, PICTURE_MAX, "image/png").await?;
        let typed = res
            .header("content-type")
            .is_some_and(|t| t.to_ascii_lowercase().starts_with("image/png"));
        if !typed || res.body.get(..4) != Some(&[0x89, b'P', b'N', b'G']) {
            return Err("the radar service did not answer with a picture".into());
        }
        Ok(res.body)
    }

    /// One picture of a plan: kept, else fetched and kept. Only a listed
    /// time is fetched.
    pub async fn picture(&self, plan: &Plan, at: i64, listing: &Listing) -> Result<Bytes, ApiError> {
        let path = self.file(plan, at);
        if let Ok(b) = tokio::fs::read(&path).await {
            return Ok(Bytes::from(b));
        }
        let Some((_, listed)) = listing.frames.iter().find(|f| f.0 == at) else {
            return Err(ApiError::not_found("radar picture"));
        };
        let url = match (&plan.source.service, plan.layer, plan.mercator) {
            (Service::Wms(_), Some(layer), Some(m)) => Radar::getmap(layer, m, PICTURE_PX, at),
            (Service::Listed { base, .. }, _, _) => {
                format!("{base}{}", listed.as_deref().unwrap_or_default())
            }
            _ => return Err(ApiError::internal("the radar's plan has no layer")),
        };
        let png = self
            .png(&url)
            .await
            .map_err(|e| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable", e))?;
        let png = Bytes::from(png);
        self.keep(path, png.clone()).await;
        Ok(png)
    }

    /// A small picture of the 50 km around the home, for its rain radar
    /// device: read and not kept.
    async fn window(&self, plan: &Plan, at: i64) -> Result<Vec<u8>, String> {
        let layer = plan.layer.ok_or("the source has no layer")?;
        let (mx, my) = mercator(plan.at.0, plan.at.1);
        let half = watch::REACH_M / plan.at.0.to_radians().cos().max(0.05);
        let bbox = [mx - half, my - half, mx + half, my + half];
        self.png(&Radar::getmap(layer, bbox, watch::WINDOW_PX, at)).await
    }

    async fn keep(&self, path: PathBuf, png: Bytes) {
        let dir = self.dir.clone();
        let stored = self.stored.clone();
        let limits = self.store;
        let result = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let mut known = stored.lock().unwrap_or_else(|e| e.into_inner());
            // Pictures past their time go first; the store is counted again.
            if let Ok(list) = std::fs::read_dir(&dir) {
                let old = std::time::SystemTime::now() - Duration::from_millis(KEEP as u64);
                for e in list.flatten() {
                    if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < old)
                        && std::fs::remove_file(e.path()).is_ok()
                    {
                        *known = None;
                    }
                }
            }
            let r = crate::maps::keep_in(&dir, &path, &png, *known, limits);
            *known = r.as_ref().ok().copied();
            r.map(|_| ())
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("a radar picture could not be kept: {e}"),
            Err(e) => tracing::warn!("a radar picture could not be kept: {e}"),
        }
    }
}

// ------------------------------------------------------------------ the API

type St = State<Arc<Core>>;

/// The home's rain radar device, when it has one.
pub fn device_of(core: &Core, home: &str) -> Option<String> {
    lock(&core.model)
        .devices
        .values()
        .find(|d| d.module == MODULE && d.home == home)
        .map(|d| d.id.clone())
}

async fn get_radar(State(core): St, Auth(p): Auth) -> R {
    let mut v = json!({ "setting": setting(&core) });
    match plan(&core, &p.home) {
        Err(none) => v["none"] = json!(none.code()),
        Ok(plan) => {
            let l = core.radar.listing(&plan, now_ms()).await;
            let s = plan.source;
            v["source"] = json!({ "id": s.id, "name": s.name, "link": s.link, "every_s": s.every / SECOND });
            v["area"] = json!(plan.area);
            v["bounds"] = plan.bounds.json();
            v["frames"] = json!(
                l.frames
                    .iter()
                    .map(|(t, _)| json!({
                        "at": format_rfc3339(*t),
                        "url": format!("/maps/radar/{}/{}/{}.png", s.id, plan.area, stamp(*t)),
                    }))
                    .collect::<Vec<_>>()
            );
            v["next"] = json!(format_rfc3339(l.next));
            if let Some(e) = l.problem {
                v["problem"] = json!(e);
            }
        }
    }
    if let Some(d) = device_of(&core, &p.home)
        && p.device_right(&lock(&core.model), &d) >= Right::See
    {
        v["device"] = json!(d);
    }
    ok(v)
}

async fn get_picture(
    State(core): St,
    Auth(p): Auth,
    Path((asked, area, frame)): Path<(String, String, String)>,
) -> R {
    if source(&asked).is_none() {
        return Err(ApiError::invalid("/source", "noaa, geomet, dwd or arso"));
    }
    let at =
        unstamp(&frame).ok_or_else(|| ApiError::invalid("/frame", "a time such as 20261111T231000Z.png"))?;
    let plan = plan(&core, &p.home)
        .map_err(|n| ApiError::conflict(format!("the home has no rain radar ({})", n.code())))?;
    if asked != plan.source.id {
        return Err(ApiError::conflict(format!(
            "the home's rain radar is {}",
            plan.source.id
        )));
    }
    if area != plan.area {
        return Err(ApiError::conflict(format!(
            "the home's radar area is {}",
            plan.area
        )));
    }
    let l = core.radar.listing(&plan, now_ms()).await;
    let png = core.radar.picture(&plan, at, &l).await?;
    let mut r = Response::new(AxBody::from(png));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(BROWSER_CACHE));
    Ok(r)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceNew {
    name: String,
}

async fn post_device(State(core): St, Auth(p): Auth, Body(b): Body<DeviceNew>) -> R {
    let name = b.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::invalid("/name", "a name of 1 to 60 characters"));
    }
    if !p.is_admin() && p.rights.home < Right::Configure {
        return Err(ApiError::forbidden("you may not add devices to this home"));
    }
    crate::building::room(&lock(&core.model), &p.home)?;
    if device_of(&core, &p.home).is_some() {
        return Err(ApiError::conflict("the home has a rain radar already"));
    }
    plan(&core, &p.home)
        .map_err(|n| ApiError::conflict(format!("the home has no rain radar ({})", n.code())))?;
    let id = watch::add(&core, &p.home, &name)?;
    let (id2, by) = (id.clone(), p.person.clone());
    core.db
        .call(move |dbs| crate::changes::record(&dbs.home, Some(&by), "device.added", &id2, None))
        .await?;
    let j = {
        let m = lock(&core.model);
        let d = m
            .devices
            .get(&id)
            .ok_or_else(|| ApiError::internal("the rain radar was not added"))?;
        crate::api::device_json(&m, &p, d)
    };
    crate::api::created(j)
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/maps/radar", get(get_radar))
        .route("/maps/radar/device", post(post_device))
        .route("/maps/radar/{source}/{area}/{frame}", get(get_picture))
}
