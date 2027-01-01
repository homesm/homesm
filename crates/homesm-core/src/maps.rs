//! Maps (`docs/maps.md`): the vector tiles and address searches the UI's
//! maps need. The core fetches them itself, from three named hosts and no
//! other, so the home's browsers never reach a map service; tiles are kept,
//! gzip-compressed, in `map-tiles/` in the data folder, at most 20 MiB.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use homesm_modkit::https::{Client, Get, Request, crc32, encode_component};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::Semaphore;

use crate::api::{ApiError, MaybeAuth, R, ok};
use crate::core::{Core, lock};

/// The tile sources, as `PATCH /system`'s `maps.source` names them.
pub const OPENFREEMAP: &str = "openfreemap";
pub const OPENSTREETMAP: &str = "openstreetmap";

const OPENFREEMAP_HOST: &str = "tiles.openfreemap.org";
/// The only hosts the core reaches.
const HOSTS: [&str; 3] = [OPENFREEMAP_HOST, "vector.openstreetmap.org", "photon.komoot.io"];
/// Vector tiles exist up to this zoom; the UI enlarges them above it.
pub const MAX_ZOOM: u8 = 14;
const STORE_MAX: u64 = 20 * 1024 * 1024;
const STORE_LOW: u64 = 16 * 1024 * 1024;
/// A tile as it comes, compressed; and unpacked, as its gzip trailer says.
const TILE_MAX: usize = 1024 * 1024;
const TILE_UNPACKED: usize = 4 * 1024 * 1024;
const TILE_TIMEOUT: Duration = Duration::from_secs(10);
const FETCHES: usize = 4;
/// A kept tile is fetched again once it is this old.
const REFRESH: Duration = Duration::from_secs(30 * 24 * 3600);
/// How long a source's tile address (from its TileJSON) is used before it is read again.
const TEMPLATE_TTL: Duration = Duration::from_secs(3600);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(5);
const SEARCH_GAP: Duration = Duration::from_secs(1);
const SEARCH_RESULTS: usize = 5;
/// Places asked of the search: a street in several pieces comes several
/// times, and only one of each title is shown.
const SEARCH_ASKED: usize = 10;
const QUERY_MAX: usize = 200;
const BROWSER_CACHE: &str = "private, max-age=604800";

/// Where a source's TileJSON and the address search are, so tests can point
/// them at a fake on this machine.
#[derive(Clone)]
pub struct Upstream {
    pub tilejson: HashMap<&'static str, String>,
    pub search: String,
    /// The reverse look-up of a place, for the holiday area's suggestion.
    pub reverse: String,
    pub hosts: Vec<String>,
    /// What answers in OpenFreeMap's place, for a demo ([`Maps::of_demo`]).
    pub stands_in: Option<String>,
}

impl Default for Upstream {
    fn default() -> Self {
        Upstream {
            tilejson: HashMap::from([
                (OPENFREEMAP, "https://tiles.openfreemap.org/planet".to_owned()),
                (
                    OPENSTREETMAP,
                    "https://vector.openstreetmap.org/shortbread_v1/tilejson.json".to_owned(),
                ),
            ]),
            search: "https://photon.komoot.io/api/".to_owned(),
            reverse: "https://photon.komoot.io/reverse".to_owned(),
            hosts: HOSTS.iter().map(|h| (*h).to_owned()).collect(),
            stands_in: None,
        }
    }
}

/// Where a demo's map comes from, as `--demo-map` names it: OpenFreeMap
/// itself, or what hands its tiles on from this machine.
pub fn demo_map(given: &str) -> Result<String, String> {
    let at = given.trim_end_matches('/');
    let here = at
        .strip_prefix("http://")
        .and_then(|a| a.rsplit_once(':'))
        .is_some_and(|(host, port)| host == "127.0.0.1" && port.parse::<u16>().is_ok_and(|p| p > 0));
    if here || at.strip_prefix("https://") == Some(OPENFREEMAP_HOST) {
        return Ok(at.to_owned());
    }
    Err(format!(
        "--demo-map is https://{OPENFREEMAP_HOST}, or http://127.0.0.1:<port> for what hands its tiles on"
    ))
}

pub struct Maps {
    up: Upstream,
    client: Client,
    dir: PathBuf,
    fetches: Semaphore,
    /// Each source's tile address with `{z}/{x}/{y}`, and when it was read.
    templates: Mutex<HashMap<&'static str, (String, Instant)>>,
    /// The bytes kept in `dir`, counted when it is first used. Held while a
    /// tile is written and the store trimmed, so one keep sees the others.
    stored: Arc<Mutex<Option<u64>>>,
    /// The store's size limit and the size it is trimmed to.
    store: (u64, u64),
    last_search: Mutex<Option<Instant>>,
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', ':']).unwrap_or(rest.len());
    rest.get(..end)
}

/// A fault of a map service, as the API says it.
fn unavailable(why: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable", why)
}

/// `data` as a gzip file, for a service that sends a tile uncompressed: a
/// kept tile is half its size and goes to the browser compressed.
pub(crate) fn gzip(data: &[u8]) -> Vec<u8> {
    let body = miniz_oxide::deflate::compress_to_vec(data, 6);
    let mut out = Vec::with_capacity(body.len() + 18);
    out.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// A compressed tile as a browser can take it: a gzip file whose trailer
/// gives at most [`TILE_UNPACKED`] bytes. Its contents are the browser's to
/// read; the core does not unpack it.
fn plausible_gzip(gz: &[u8]) -> Result<(), String> {
    if gz.len() < 18 || gz[..3] != [0x1f, 0x8b, 8] {
        return Err("the tile is not a gzip file".into());
    }
    let n = gz.len();
    let size = u32::from_le_bytes([gz[n - 4], gz[n - 3], gz[n - 2], gz[n - 1]]) as usize;
    if size > TILE_UNPACKED {
        return Err(format!(
            "the tile is larger than {} KiB unpacked",
            TILE_UNPACKED / 1024
        ));
    }
    Ok(())
}

/// A tile's coordinates, checked: zoom 0 to 14, x and y within it.
fn checked(z: u8, x: u32, y: u32) -> Result<(), ApiError> {
    if z > MAX_ZOOM {
        return Err(ApiError::invalid("/z", format!("0 to {MAX_ZOOM}")));
    }
    let n = 1u32 << z;
    if x >= n || y >= n {
        return Err(ApiError::invalid("/x", format!("0 to {} at zoom {z}", n - 1)));
    }
    Ok(())
}

/// Writes a tile through a temporary file and trims the store to `low` once
/// it passes `max` ([`STORE_LOW`] and [`STORE_MAX`]), the tiles fetched
/// longest ago first; gives the bytes kept. `known` is the count before,
/// when known.
pub(crate) fn keep_in(
    dir: &std::path::Path,
    path: &std::path::Path,
    gz: &[u8],
    known: Option<u64>,
    (max, low): (u64, u64),
) -> std::io::Result<u64> {
    std::fs::create_dir_all(dir)?;
    let mut total = match known {
        Some(t) => t,
        None => std::fs::read_dir(dir)?
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum(),
    };
    let old = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, gz)?;
    std::fs::rename(&tmp, path)?;
    total = total.saturating_sub(old) + gz.len() as u64;
    if total > max {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)?
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                m.is_file()
                    .then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()))
            })
            .collect();
        files.sort_by_key(|f| f.0);
        for (_, len, p) in files {
            if total <= low {
                break;
            }
            if p != path && std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
    Ok(total)
}

impl Maps {
    pub fn new(data_dir: &std::path::Path) -> Maps {
        Maps::with_upstream(data_dir, Upstream::default())
    }

    /// A demo's maps (demo.rs): the tiles come from `map` ([`demo_map`]) and
    /// nothing else is reached, no address search either. Without one no
    /// host is one HomeSM reaches, so every fetch ends in
    /// [`Maps::allowed`] before it is sent.
    pub fn of_demo(data_dir: &std::path::Path, map: Option<&str>) -> Maps {
        let mut up = Upstream {
            hosts: map.and_then(host_of).map(str::to_owned).into_iter().collect(),
            stands_in: map.map(str::to_owned),
            ..Upstream::default()
        };
        if let Some(at) = map {
            up.tilejson = HashMap::from([(OPENFREEMAP, format!("{at}/planet"))]);
        }
        Maps::with_upstream(data_dir, up)
    }

    /// Whether any map service is reached: a demo's page draws ground of its
    /// own where none is.
    pub fn has_tiles(&self) -> bool {
        !self.up.hosts.is_empty()
    }

    pub fn with_upstream(data_dir: &std::path::Path, up: Upstream) -> Maps {
        Maps {
            client: Client::new(up.hosts.clone()),
            up,
            dir: data_dir.join("map-tiles"),
            fetches: Semaphore::new(FETCHES),
            templates: Mutex::new(HashMap::new()),
            stored: Arc::new(Mutex::new(None)),
            store: (STORE_MAX, STORE_LOW),
            last_search: Mutex::new(None),
        }
    }

    fn allowed(&self, url: &str) -> Result<(), String> {
        match host_of(url) {
            Some(h) if self.up.hosts.iter().any(|a| a == h) => Ok(()),
            Some(h) => Err(format!("{h} is not a map service HomeSM reaches")),
            None => Err(format!("{url} is not an address")),
        }
    }

    async fn get(
        &self,
        url: String,
        limit: usize,
        timeout: Duration,
    ) -> Result<homesm_modkit::https::Response, String> {
        self.allowed(&url)?;
        let mut req = Get::new(url, limit);
        req.timeout = timeout;
        self.client.get(&req).await
    }

    /// The source's tile address, from its TileJSON, read again every hour.
    async fn template(&self, source: &'static str) -> Result<String, String> {
        if let Some((t, at)) = self.templates.lock().ok().and_then(|m| m.get(source).cloned())
            && at.elapsed() < TEMPLATE_TTL
        {
            return Ok(t);
        }
        let url = self
            .up
            .tilejson
            .get(source)
            .cloned()
            .ok_or("unknown map source")?;
        let res = self.get(url, 64 * 1024, TILE_TIMEOUT).await?;
        if res.status != 200 {
            return Err(format!("the map service answered {}", res.status));
        }
        let j: Json =
            serde_json::from_slice(&res.body).map_err(|e| format!("the map service's TileJSON: {e}"))?;
        let mut t = j["tiles"][0]
            .as_str()
            .ok_or("the map service's TileJSON names no tiles")?
            .to_owned();
        // What hands the tiles on passes the TileJSON as it is, with
        // OpenFreeMap's own address in it.
        if let Some(at) = &self.up.stands_in
            && let Some(path) = t.strip_prefix(&format!("https://{OPENFREEMAP_HOST}/"))
        {
            t = format!("{at}/{path}");
        }
        self.allowed(&t)?;
        if let Ok(mut m) = self.templates.lock() {
            m.insert(source, (t.clone(), Instant::now()));
        }
        Ok(t)
    }

    fn file(&self, source: &str, z: u8, x: u32, y: u32) -> PathBuf {
        self.dir.join(format!("{source}-{z}-{x}-{y}.mvt.gz"))
    }

    /// A tile, gzip-compressed (empty where the map has nothing): kept, else
    /// fetched and kept; a kept one past its refresh is fetched again, and
    /// served as it is when the service cannot be reached.
    pub async fn tile(&self, source: &'static str, z: u8, x: u32, y: u32) -> Result<Bytes, ApiError> {
        checked(z, x, y)?;
        let path = self.file(source, z, x, y);
        let kept = tokio::fs::read(&path).await.ok().map(Bytes::from);
        let fresh = tokio::fs::metadata(&path)
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < REFRESH);
        if let Some(k) = &kept
            && fresh
        {
            return Ok(k.clone());
        }
        let fetched = {
            let _turn = self
                .fetches
                .acquire()
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
            self.fetch(source, z, x, y).await
        };
        match fetched {
            Ok(gz) => {
                let gz = Bytes::from(gz);
                self.keep(path, gz.clone()).await;
                Ok(gz)
            }
            Err(why) => match kept {
                Some(k) => Ok(k),
                None => Err(unavailable(why)),
            },
        }
    }

    async fn fetch(&self, source: &'static str, z: u8, x: u32, y: u32) -> Result<Vec<u8>, String> {
        let t = self.template(source).await?;
        let url = t
            .replace("{z}", &z.to_string())
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string());
        self.allowed(&url)?;
        let host = host_of(&url).unwrap_or_default().to_owned();
        // A compressed tile is kept and passed on as it came: the core
        // neither unpacks nor packs it again.
        let req = Request::get(url, TILE_MAX)
            .timeout(TILE_TIMEOUT)
            .accept("application/vnd.mapbox-vector-tile, application/x-protobuf, */*")
            .packed();
        let res = self.client.send(&req).await?;
        match res.status {
            200 if res.body.is_empty() => Ok(Vec::new()),
            200 if res
                .header("content-encoding")
                .is_some_and(|e| e.eq_ignore_ascii_case("gzip")) =>
            {
                plausible_gzip(&res.body).map_err(|e| format!("{host}: {e}"))?;
                Ok(res.body)
            }
            200 => Ok(gzip(&res.body)),
            // Nothing on the map there.
            204 | 404 => Ok(Vec::new()),
            s => Err(format!("the map service answered {s}")),
        }
    }

    /// Keeps a tile in the store; a failure is logged, and the tile is
    /// served all the same.
    async fn keep(&self, path: PathBuf, gz: Bytes) {
        let dir = self.dir.clone();
        let stored = self.stored.clone();
        let limits = self.store;
        let result = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // One tile is kept at a time: tiles fetched together would each
            // see the store full and each trim it.
            let mut known = stored.lock().unwrap_or_else(|e| e.into_inner());
            let r = keep_in(&dir, &path, &gz, *known, limits);
            // Counted again next time when something went wrong.
            *known = r.as_ref().ok().copied();
            r.map(|_| ())
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("a map tile could not be kept: {e}"),
            Err(e) => tracing::warn!("a map tile could not be kept: {e}"),
        }
    }

    /// One search a second for the installation, typed or reverse.
    fn one_a_second(&self) -> Result<(), ApiError> {
        let mut last = self
            .last_search
            .lock()
            .map_err(|e| ApiError::internal(e.to_string()))?;
        if last.is_some_and(|at| at.elapsed() < SEARCH_GAP) {
            let mut e = ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "one address search a second: try again in a moment",
            );
            e.retry_after_s = Some(1);
            return Err(e);
        }
        *last = Some(Instant::now());
        Ok(())
    }

    /// What the reverse look-up names a place by: its country's code and
    /// name, its state, county and town, each where the service has it, in
    /// `lang` where it has that (`{}` when it knows no place there).
    pub async fn reverse(&self, latitude: f64, longitude: f64, lang: &str) -> Result<Json, ApiError> {
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return Err(ApiError::invalid("/location", "a latitude and a longitude"));
        }
        self.one_a_second()?;
        let url = format!(
            "{}?lat={latitude}&lon={longitude}&limit=1{}",
            self.up.reverse,
            lang_param(lang)
        );
        let res = self
            .get(url, 64 * 1024, SEARCH_TIMEOUT)
            .await
            .map_err(unavailable)?;
        if res.status != 200 {
            return Err(unavailable(format!("the address search answered {}", res.status)));
        }
        let j: Json =
            serde_json::from_slice(&res.body).map_err(|e| unavailable(format!("the address search: {e}")))?;
        let p = &j["features"][0]["properties"];
        let mut out = serde_json::Map::new();
        for (ours, theirs) in [
            ("country_code", "countrycode"),
            ("country", "country"),
            ("state", "state"),
            ("county", "county"),
            ("city", "city"),
        ] {
            if let Some(s) = p[theirs]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 100)
            {
                out.insert(ours.into(), json!(s));
            }
        }
        Ok(Json::Object(out))
    }

    /// Up to 5 places for a typed address, in `lang` where the service has it.
    pub async fn search(&self, q: &str, lang: &str) -> Result<Json, ApiError> {
        let q = q.trim();
        if q.is_empty() || q.chars().count() > QUERY_MAX {
            return Err(ApiError::invalid("/q", format!("1 to {QUERY_MAX} characters")));
        }
        self.one_a_second()?;
        let lang = lang_param(lang);
        let url = format!(
            "{}?q={}&limit={SEARCH_ASKED}{lang}",
            self.up.search,
            encode_component(q)
        );
        let res = self
            .get(url, 256 * 1024, SEARCH_TIMEOUT)
            .await
            .map_err(unavailable)?;
        if res.status != 200 {
            return Err(unavailable(format!("the address search answered {}", res.status)));
        }
        let j: Json =
            serde_json::from_slice(&res.body).map_err(|e| unavailable(format!("the address search: {e}")))?;
        Ok(places(&j))
    }
}

/// The language asked of the service, where it has it.
fn lang_param(lang: &str) -> String {
    match homesm_words::known(lang) {
        Some(l @ ("de" | "fr" | "it" | "en")) => format!("&lang={l}"),
        _ => String::new(),
    }
}

/// Photon's GeoJSON as `[{title, latitude, longitude}]`.
fn places(j: &Json) -> Json {
    let mut titles: Vec<String> = Vec::new();
    let list: Vec<Json> = j["features"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|f| {
            let c = f["geometry"]["coordinates"].as_array()?;
            let (lon, lat) = (c.first()?.as_f64()?, c.get(1)?.as_f64()?);
            let p = &f["properties"];
            let s = |k: &str| p[k].as_str().unwrap_or_default().trim().to_owned();
            let street = [s("street"), s("housenumber")]
                .iter()
                .filter(|x| !x.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let town = [s("postcode"), s("city")]
                .iter()
                .filter(|x| !x.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let mut parts: Vec<String> = Vec::new();
            for part in [s("name"), street, town, s("state"), s("country")] {
                if !part.is_empty() && !parts.contains(&part) {
                    parts.push(part);
                }
            }
            let title = parts.join(", ");
            if title.is_empty() || titles.contains(&title) {
                return None;
            }
            titles.push(title.clone());
            Some(json!({ "title": title, "latitude": lat, "longitude": lon }))
        })
        .take(SEARCH_RESULTS)
        .collect();
    json!(list)
}

/// The installation's map settings: the source and whether search is on.
pub fn settings(core: &Core) -> (&'static str, bool) {
    let m = lock(&core.model);
    let source = match m.meta.map_source.as_deref() {
        Some(OPENSTREETMAP) => OPENSTREETMAP,
        _ => OPENFREEMAP,
    };
    (source, m.meta.map_search.unwrap_or(true))
}

/// A signed-in person, or anyone before the first run is finished.
fn may_see(core: &Core, signed_in: bool) -> Result<(), ApiError> {
    if signed_in || !lock(&core.model).meta.setup_done {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}

type St = State<Arc<Core>>;

/// The tile's address names its source, so a browser never keeps one
/// source's tile for the other's; only the installation's is served.
async fn get_tile(
    State(core): St,
    MaybeAuth(p): MaybeAuth,
    Path((asked, z, x, y)): Path<(String, u8, u32, u32)>,
) -> R {
    may_see(&core, p.is_some())?;
    let (source, _) = settings(&core);
    if asked != OPENFREEMAP && asked != OPENSTREETMAP {
        return Err(ApiError::invalid("/source", "openfreemap or openstreetmap"));
    }
    if asked != source {
        return Err(ApiError::conflict(format!("the map's source is {source}")));
    }
    let body = core.maps.tile(source, z, x, y).await?;
    let empty = body.is_empty();
    let mut r = Response::new(Body::from(body));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.mapbox-vector-tile"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(BROWSER_CACHE));
    if !empty {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Ok(r)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    lang: String,
}

async fn get_search(State(core): St, MaybeAuth(p): MaybeAuth, Query(sq): Query<SearchQuery>) -> R {
    may_see(&core, p.is_some())?;
    let (_, on) = settings(&core);
    if !on {
        return Err(ApiError::forbidden(
            "address search is turned off in Settings › Home › Map",
        ));
    }
    ok(core.maps.search(&sq.q, &sq.lang).await?)
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/maps/tiles/{source}/{z}/{x}/{y}", get(get_tile))
        .route("/maps/search", get(get_search))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;
    use axum::routing::get as aget;

    #[test]
    fn gzip_is_a_valid_gzip_file() {
        let data = b"a vector tile, more or less".repeat(20);
        let gz = gzip(&data);
        assert_eq!(&gz[..3], &[0x1f, 0x8b, 8]);
        let inner = &gz[10..gz.len() - 8];
        let back = miniz_oxide::inflate::decompress_to_vec(inner).unwrap();
        assert_eq!(back, data);
        let n = gz.len();
        assert_eq!(
            u32::from_le_bytes(gz[n - 8..n - 4].try_into().unwrap()),
            crc32(&data)
        );
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn tile_coordinates_are_checked() {
        assert!(checked(0, 0, 0).is_ok());
        assert!(checked(14, 16_383, 16_383).is_ok());
        assert!(checked(15, 0, 0).is_err());
        assert!(checked(2, 4, 0).is_err());
        assert!(checked(2, 0, 4).is_err());
    }

    #[test]
    fn hosts_are_read_from_addresses() {
        assert_eq!(
            host_of("https://tiles.openfreemap.org/planet/1/2/3.pbf"),
            Some("tiles.openfreemap.org")
        );
        assert_eq!(host_of("http://127.0.0.1:8080/x"), Some("127.0.0.1"));
        assert_eq!(host_of("https://photon.komoot.io?x"), Some("photon.komoot.io"));
        assert_eq!(host_of("ftp://x"), None);
    }

    #[test]
    fn a_demos_map_is_openfreemap_or_what_hands_it_on_here() {
        for (given, at) in [
            ("https://tiles.openfreemap.org", "https://tiles.openfreemap.org"),
            ("https://tiles.openfreemap.org/", "https://tiles.openfreemap.org"),
            ("http://127.0.0.1:8091", "http://127.0.0.1:8091"),
        ] {
            assert_eq!(demo_map(given).as_deref(), Ok(at));
        }
        for given in [
            "",
            "http://tiles.openfreemap.org",
            "https://tiles.openfreemap.org.example.com",
            "https://example.com",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:8091/x",
            "http://192.168.1.2:8091",
        ] {
            assert!(demo_map(given).is_err(), "{given}");
        }
    }

    #[tokio::test]
    async fn a_demos_tiles_come_from_what_stands_in_and_nothing_else_does() {
        let (base, hits) = fake().await;
        let dir = std::env::temp_dir().join(format!("homesm-maps-demo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = Maps::of_demo(&dir, Some(&base));
        assert!(m.has_tiles());
        assert!(!m.tile(OPENFREEMAP, 3, 7, 2).await.unwrap().is_empty());
        assert_eq!(*hits.lock().unwrap(), 1);
        assert!(m.tile(OPENSTREETMAP, 3, 7, 2).await.is_err());
        let e = m.search("London", "en").await.unwrap_err();
        assert!(
            e.message.contains("photon.komoot.io is not a map service"),
            "{}",
            e.message
        );
        let none = Maps::of_demo(&dir.join("none"), None);
        assert!(!none.has_tiles() && none.tile(OPENFREEMAP, 3, 7, 2).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn photon_places_get_a_title() {
        let j = json!({ "features": [
            { "geometry": { "coordinates": [-0.1342, 51.5169] },
              "properties": { "name": "London", "city": "London", "country": "United Kingdom" } },
            { "geometry": { "coordinates": [-0.14, 51.51] },
              "properties": { "street": "Regent Street", "housenumber": "1", "postcode": "W1B 5AH", "city": "London", "country": "United Kingdom" } },
            { "geometry": { "coordinates": [-0.13, 51.52] },
              "properties": { "street": "Regent Street", "housenumber": "1", "postcode": "W1B 5AH", "city": "London", "country": "United Kingdom" } },
            { "geometry": { "coordinates": [] }, "properties": {} }
        ]});
        let p = places(&j);
        assert_eq!(p[0]["title"], "London, United Kingdom");
        assert_eq!(p[1]["title"], "Regent Street 1, W1B 5AH London, United Kingdom");
        assert_eq!(p[1]["latitude"], 51.51);
        assert_eq!(p.as_array().unwrap().len(), 2, "one of each title");
    }

    /// A fake map service and address search on this machine.
    async fn fake() -> (String, Arc<Mutex<usize>>) {
        let hits = Arc::new(Mutex::new(0usize));
        let h2 = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let b2 = base.clone();
        let app = axum::Router::new()
            .route(
                "/tilejson",
                aget(move || {
                    let b = b2.clone();
                    async move { axum::Json(json!({ "tiles": [format!("{b}/t/{{z}}/{{x}}/{{y}}.pbf")] })) }
                }),
            )
            // As what hands OpenFreeMap on passes it: with the service's own address.
            .route(
                "/planet",
                aget(async || {
                    axum::Json(json!({ "tiles": ["https://tiles.openfreemap.org/t/{z}/{x}/{y}.pbf"] }))
                }),
            )
            .route(
                "/t/{z}/{x}/{y}",
                aget(move |Path((z, x, y)): Path<(u8, u32, String)>| {
                    let h = h2.clone();
                    async move {
                        *h.lock().unwrap() += 1;
                        let body = format!("tile {z}").repeat(100).into_bytes();
                        let plain = [(header::CONTENT_TYPE, "application/x-protobuf")];
                        if y.starts_with('9') {
                            return (StatusCode::NOT_FOUND, plain, Vec::new()).into_response();
                        }
                        let packed = [(header::CONTENT_ENCODING, "gzip")];
                        match x {
                            7 => (StatusCode::OK, packed, gzip(&body)).into_response(),
                            8 => {
                                let mut gz = gzip(&body);
                                let n = gz.len();
                                gz[n - 4..].copy_from_slice(&(5u32 << 20).to_le_bytes());
                                (StatusCode::OK, packed, gz).into_response()
                            }
                            _ => (StatusCode::OK, plain, body).into_response(),
                        }
                    }
                }),
            )
            .route(
                "/search",
                aget(|| async {
                    axum::Json(json!({ "features": [
                        { "geometry": { "coordinates": [1.0, 2.0] }, "properties": { "name": "Here" } }
                    ]}))
                }),
            )
            .route(
                "/reverse",
                aget(|| async {
                    axum::Json(json!({ "features": [
                        { "geometry": { "coordinates": [10.9, 48.37] }, "properties": {
                            "countrycode": "DE", "country": "Deutschland", "state": "Bayern", "county": "Schwaben", "city": "Augsburg", "name": "Here" } }
                    ]}))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (base, hits)
    }

    fn maps_at(dir: &std::path::Path, base: &str) -> Maps {
        Maps::with_upstream(
            dir,
            Upstream {
                tilejson: HashMap::from([(OPENFREEMAP, format!("{base}/tilejson"))]),
                search: format!("{base}/search"),
                reverse: format!("{base}/reverse"),
                hosts: vec!["127.0.0.1".into()],
                stands_in: None,
            },
        )
    }

    #[tokio::test]
    async fn tiles_are_fetched_once_kept_gzipped_and_empty_where_the_map_is() {
        let (base, hits) = fake().await;
        let dir = std::env::temp_dir().join(format!("homesm-maps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = maps_at(&dir, &base);
        let a = m.tile(OPENFREEMAP, 3, 1, 2).await.unwrap();
        let b = m.tile(OPENFREEMAP, 3, 1, 2).await.unwrap();
        assert_eq!(a, b);
        assert_eq!(*hits.lock().unwrap(), 1, "the second came from the store");
        let raw = miniz_oxide::inflate::decompress_to_vec(&a[10..a.len() - 8]).unwrap();
        assert_eq!(raw, "tile 3".repeat(100).into_bytes());
        assert!(m.tile(OPENFREEMAP, 4, 1, 9).await.unwrap().is_empty());
        assert!(m.tile(OPENFREEMAP, 15, 0, 0).await.is_err());
        // A compressed tile is kept and passed on as the service sent it.
        let packed = m.tile(OPENFREEMAP, 4, 7, 1).await.unwrap();
        assert_eq!(packed, gzip(&"tile 4".repeat(100).into_bytes()));
        let e = m.tile(OPENFREEMAP, 4, 8, 1).await.unwrap_err();
        assert_eq!(e.code, "service_unavailable");
        assert!(e.message.contains("unpacked"), "{}", e.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tiles are written on blocking threads, side by side.
    #[tokio::test]
    async fn tiles_kept_together_trim_the_store_once() {
        let dir = std::env::temp_dir().join(format!("homesm-maps-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = Maps::new(&dir);
        m.store = (1000, 800);
        let m = Arc::new(m);
        let tile = Bytes::from(vec![7u8; 100]);
        let mut all = Vec::new();
        for i in 0..24 {
            let (m, tile) = (m.clone(), tile.clone());
            all.push(tokio::spawn(async move {
                m.keep(m.file(OPENFREEMAP, 14, i, 0), tile).await;
            }));
        }
        for h in all {
            h.await.unwrap();
        }
        let kept: u64 = std::fs::read_dir(m.dir.clone())
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!((800..=1000).contains(&kept), "{kept} bytes kept");
        assert_eq!(*m.stored.lock().unwrap(), Some(kept));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_host_that_is_not_a_map_service_is_refused() {
        let dir = std::env::temp_dir().join(format!("homesm-maps-refused-{}", std::process::id()));
        let m = Maps::with_upstream(
            &dir,
            Upstream {
                tilejson: HashMap::from([(OPENFREEMAP, "http://example.com/tilejson".to_owned())]),
                search: "http://example.com/search".to_owned(),
                reverse: "http://example.com/reverse".to_owned(),
                hosts: vec!["127.0.0.1".into()],
                stands_in: None,
            },
        );
        let e = m.tile(OPENFREEMAP, 0, 0, 0).await.unwrap_err();
        assert_eq!(e.code, "service_unavailable");
        assert!(e.message.contains("example.com"));
    }

    #[tokio::test]
    async fn searches_are_one_a_second() {
        let (base, _) = fake().await;
        let dir = std::env::temp_dir().join(format!("homesm-maps-search-{}", std::process::id()));
        let m = maps_at(&dir, &base);
        let r = m.search("here", "en").await.unwrap();
        assert_eq!(r[0]["title"], "Here");
        assert_eq!(r[0]["latitude"], 2.0);
        let e = m.search("again", "en").await.unwrap_err();
        assert_eq!(e.code, "too_many_attempts");
        assert!(m.search("", "en").await.is_err());
    }

    #[tokio::test]
    async fn a_reverse_look_up_names_the_places_state_and_town() {
        let (base, _) = fake().await;
        let dir = std::env::temp_dir().join(format!("homesm-maps-reverse-{}", std::process::id()));
        let m = maps_at(&dir, &base);
        let r = m.reverse(48.37, 10.9, "de").await.unwrap();
        assert_eq!(
            r,
            json!({ "country_code": "DE", "country": "Deutschland", "state": "Bayern", "county": "Schwaben", "city": "Augsburg" })
        );
        // It counts against the same one a second as a search.
        assert_eq!(
            m.search("here", "en").await.unwrap_err().code,
            "too_many_attempts"
        );
        assert!(m.reverse(91.0, 0.0, "en").await.is_err());
    }
}
