//! One export's task. It reads the home through the core's API with the
//! export's HomeSM token, as any tool does: the catalogue (each value's
//! unit and kind of statistics), the devices and places (names and rooms),
//! and the event connection's readings (`values:all`, or each device the
//! token may see). Readings are written to the database in batches; when it
//! cannot be reached they wait, and what a full buffer drops is read again
//! from the built-in history once it answers. Each hour's statistics come
//! from the built-in history too.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::Data;
use homesm_base::time::{format_rfc3339, now_ms, parse_rfc3339};
use homesm_modkit::Notifier;
use homesm_modkit::https::{Client, Request, Response, encode_component};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode, header};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::line::{self, Field, Tags};
use crate::store::{self, Export, Kept, Named, Written};

/// Lines in one write.
pub const BATCH: usize = 5_000;
/// A batch is written at most this long after its first line.
pub const WAIT: Duration = Duration::from_secs(10);
/// Lines held while the database cannot be reached; past them the oldest
/// are dropped and read again from the built-in history later.
pub const BUFFER: usize = 20_000;
/// How far back an export catches up: what the built-in history keeps by
/// default.
pub const BACK_MS: i64 = 10 * DAY;
/// Series an export follows at most.
pub const MAX_SERIES: usize = 5_000;
/// Waits after a failure: the first, the longest.
pub const RETRY: (Duration, Duration) = (Duration::from_secs(10), Duration::from_secs(300));
/// Each hour's statistics are read this long after the hour ends, when the
/// core has made them.
pub const AFTER_HOUR: i64 = 2 * MINUTE;
/// How far back the core spreads a meter's energy over a gap without
/// readings, into hours that ended: a total's hours written before the
/// end of a gap are read again at most this far back ([`read_from`]).
pub const SPREAD_BACK: i64 = 7 * DAY;
/// Names and rooms are read again at most this often when a reading names
/// a device not known yet.
const NAMES_EVERY: Duration = Duration::from_secs(60);
/// How far the live readings are written goes to `state.json` at most this
/// often, and when the module stops. What a crash loses of it is read again
/// from the built-in history, and the database keeps each point once.
const KEEP_EVERY: Duration = Duration::from_secs(60);
/// The largest answer from the core and from the database.
const CORE_LIMIT: usize = 16 * 1024 * 1024;
const FRAME: usize = 4 * 1024 * 1024;
/// Points in one answer of `/history/samples`.
const SAMPLES: usize = 10_000;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// What every export shares.
pub struct Shared {
    /// The core's API, such as `http://127.0.0.1:8080`.
    pub core: String,
    pub client: Arc<Client>,
    pub notifier: Notifier,
    pub dir: PathBuf,
    pub kept: Arc<Mutex<BTreeMap<String, Kept>>>,
    /// Whether `state.json` lacks something of `kept`, and when it was last
    /// written.
    pub unsaved: Mutex<(bool, Option<Instant>)>,
    /// The names and rooms each export wrote its hours with.
    pub named: Arc<Mutex<BTreeMap<String, Written>>>,
    /// An export's problem, or `None` when it has none again.
    pub problems: mpsc::Sender<(String, Option<String>)>,
    /// [`WAIT`] and the first of [`RETRY`], shorter in the tests.
    pub wait: Duration,
    pub retry: Duration,
}

impl Shared {
    fn kept(&self, id: &str) -> Kept {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    /// Keeps how far an export has written, on disk at once.
    fn keep(&self, id: &str, k: Kept) {
        self.keep_soon(id, k);
        self.save_kept();
    }

    /// Keeps how far an export has written, on disk within [`KEEP_EVERY`] as
    /// long as it goes on writing.
    fn keep_soon(&self, id: &str, k: Kept) {
        let mut g = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(id.to_owned(), k);
        drop(g);
        let mut unsaved = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        unsaved.0 = true;
        let due = unsaved.1.is_none_or(|at| at.elapsed() >= KEEP_EVERY);
        drop(unsaved);
        if due {
            self.save_kept();
        }
    }

    /// Writes `state.json` when it lacks something.
    pub fn save_kept(&self) {
        let mut unsaved = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        if !unsaved.0 {
            return;
        }
        let g = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        *unsaved = (false, Some(Instant::now()));
        if let Err(e) = store::save_state(&self.dir, &g) {
            tracing::warn!("writing {} failed: {e}", store::STATE);
            unsaved.0 = true;
        }
    }

    fn named(&self, id: &str) -> Written {
        self.named
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    fn keep_named(&self, id: &str, w: &Written) {
        let mut g = self.named.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(id.to_owned(), w.clone());
        if let Err(e) = store::save_names(&self.dir, &g) {
            tracing::warn!("writing {} failed: {e}", store::NAMES);
        }
    }
}

/// The export's state, its device's value `state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Writing,
    CatchingUp,
    Waiting,
    Refused,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Writing => "writing",
            State::CatchingUp => "catching_up",
            State::Waiting => "waiting",
            State::Refused => "refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Series {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    Bool,
    Text,
}

/// What the catalogue says of a value.
#[derive(Debug, Clone, Default)]
struct Def {
    unit: Option<String>,
    /// `measurement` (mean, lowest, highest) or `total` (a sum).
    statistics: Option<String>,
}

#[derive(Debug, Default)]
struct Names {
    /// Per device, its name and its room's.
    devices: HashMap<String, (String, Option<String>)>,
    defs: HashMap<(String, String), Def>,
}

impl Names {
    fn tags(&self, s: &Series) -> Tags {
        let (name, room) = self
            .devices
            .get(&s.device)
            .cloned()
            .unwrap_or_else(|| (s.device.clone(), None));
        Tags {
            device: s.device.clone(),
            name,
            room,
            part: s.part.clone(),
            capability: s.capability.clone(),
            value: s.value.clone(),
            unit: self
                .defs
                .get(&(s.capability.clone(), s.value.clone()))
                .and_then(|d| d.unit.clone()),
        }
    }

    /// The tags of a series' hour `t`. An hour before `before` was written
    /// before, with the name and room its device had then (`written`): it
    /// keeps them, so a device renamed or moved is a new series only from
    /// the next hour on, and a query by its id counts each hour once.
    fn hour_tags(&self, s: &Series, t: i64, written: &Written, before: i64) -> Tags {
        let mut tags = self.tags(s);
        if t < before
            && let Some(n) = written
                .get(&s.device)
                .and_then(|v| v.iter().rev().find(|n| n.from <= t))
        {
            tags.name = n.name.clone();
            tags.room = n.room.clone();
        }
        tags
    }

    fn statistics(&self, s: &Series) -> Option<&str> {
        self.defs
            .get(&(s.capability.clone(), s.value.clone()))
            .and_then(|d| d.statistics.as_deref())
    }
}

/// Why a session with the core ended.
enum Ended {
    /// The core refused the token, or the person may no longer read.
    Refused(String),
    Lost(String),
}

fn core_get(sh: &Shared, e: &Export, path: &str) -> Request {
    Request::get(format!("{}/api/v1{path}", sh.core), CORE_LIMIT)
        .header("authorization", format!("Bearer {}", e.token.0))
        .private()
}

async fn core_json(sh: &Shared, e: &Export, path: &str) -> Result<Value, Ended> {
    let r = sh
        .client
        .send(&core_get(sh, e, path))
        .await
        .map_err(|why| Ended::Lost(format!("HomeSM's API cannot be reached: {why}")))?;
    match r.status {
        200 => r
            .json()
            .ok_or_else(|| Ended::Lost(format!("HomeSM's API answered {path} with no JSON"))),
        401 => Err(Ended::Refused(
            "HomeSM refused the export's token (401): make a new one and add the export again".into(),
        )),
        403 => Err(Ended::Refused(format!(
            "the export's token may not read {path} (403)"
        ))),
        s => Err(Ended::Lost(format!("HomeSM's API answered {path} with HTTP {s}"))),
    }
}

async fn names(sh: &Shared, e: &Export) -> Result<Names, Ended> {
    let mut n = Names::default();
    let cat = core_json(sh, e, "/catalogue").await?;
    for c in cat["capabilities"].as_array().into_iter().flatten() {
        let cap = c["id"].as_str().unwrap_or_default();
        for v in c["values"].as_array().into_iter().flatten() {
            n.defs.insert(
                (cap.to_owned(), v["id"].as_str().unwrap_or_default().to_owned()),
                Def {
                    unit: v["unit"].as_str().map(str::to_owned),
                    statistics: v["statistics"].as_str().map(str::to_owned),
                },
            );
        }
    }
    let places = core_json(sh, e, "/places").await?;
    let place_names: HashMap<&str, &str> = places
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?)))
        .collect();
    let devices = core_json(sh, e, "/devices").await?;
    for d in devices.as_array().into_iter().flatten() {
        let Some(id) = d["id"].as_str() else { continue };
        let room = d["place"]
            .as_str()
            .and_then(|p| place_names.get(p))
            .map(|s| (*s).to_owned());
        n.devices
            .insert(id.to_owned(), (d["name"].as_str().unwrap_or(id).to_owned(), room));
    }
    Ok(n)
}

type Events = tokio_tungstenite::WebSocketStream<TcpStream>;

/// `127.0.0.1:8080` of `http://127.0.0.1:8080`.
fn authority(core: &str) -> &str {
    core.trim_start_matches("http://").trim_end_matches('/')
}

async fn events(sh: &Shared, e: &Export) -> Result<Events, Ended> {
    let addr = authority(&sh.core);
    let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr))
        .await
        .map_err(|_| Ended::Lost("HomeSM's API did not answer".into()))?
        .map_err(|e| Ended::Lost(format!("HomeSM's API cannot be reached: {e}")))?;
    let mut req = format!("ws://{addr}/ws/v1/events")
        .into_client_request()
        .map_err(|e| Ended::Lost(e.to_string()))?;
    let auth = HeaderValue::from_str(&format!("Bearer {}", e.token.0))
        .map_err(|_| Ended::Refused("the export's token cannot be sent".into()))?;
    req.headers_mut().insert(header::AUTHORIZATION, auth);
    let config = WebSocketConfig::default()
        .max_message_size(Some(FRAME))
        .max_frame_size(Some(FRAME));
    match tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::client_async_with_config(req, stream, Some(config)),
    )
    .await
    {
        Err(_) => Err(Ended::Lost("HomeSM's event connection did not open".into())),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(WsError::Http(res))) if res.status() == StatusCode::UNAUTHORIZED => Err(Ended::Refused(
            "HomeSM refused the export's token (401): make a new one and add the export again".into(),
        )),
        Ok(Err(WsError::Http(res))) => Err(Ended::Lost(format!(
            "HomeSM's event connection answered HTTP {}",
            res.status().as_u16()
        ))),
        Ok(Err(e)) => Err(Ended::Lost(format!("HomeSM's event connection: {e}"))),
    }
}

/// A reading's line, or nothing for one without a value.
fn reading_line(names: &Names, r: &Value) -> Option<(Series, Kind, String, i64)> {
    let s = Series {
        device: r["device"].as_str()?.to_owned(),
        part: r["part"].as_str()?.to_owned(),
        capability: r["capability"].as_str()?.to_owned(),
        value: r["value"].as_str()?.to_owned(),
    };
    let at = parse_rfc3339(r["at"].as_str()?)?;
    let (kind, field) = match &r["data"] {
        Value::Number(n) => (Kind::Number, Field::Number(n.as_f64().filter(|x| x.is_finite())?)),
        Value::Bool(b) => (Kind::Bool, Field::Bool(*b)),
        Value::String(t) => (Kind::Text, Field::Text(t.clone())),
        // A colour: its parts as numbers would be four series; it is left out.
        _ => return None,
    };
    let text = line::reading(&names.tags(&s), &field, at);
    Some((s, kind, text, at))
}

/// Writes lines in batches; the database's own words on a refusal.
async fn write(sh: &Shared, e: &Export, lines: &[String]) -> Result<(), String> {
    for chunk in lines.chunks(BATCH) {
        let req = line::write(&e.url, &e.target, &e.secret.0, chunk)
            .private()
            .timeout(Duration::from_secs(30));
        let r = sh
            .client
            .send(&req)
            .await
            .map_err(|why| format!("the database cannot be reached: {why}"))?;
        if !(200..300).contains(&r.status) {
            return Err(refusal(&r));
        }
    }
    Ok(())
}

fn refusal(r: &Response) -> String {
    let said = r
        .json()
        .and_then(|v| {
            let words = v["message"].as_str().or_else(|| v["error"].as_str())?.to_owned();
            // InfluxDB 3 says which line it refused and why.
            Some(match v["data"][0]["error_message"].as_str() {
                Some(why) => format!("{words} ({why})"),
                None => words,
            })
        })
        .or_else(|| {
            let t = String::from_utf8_lossy(&r.body).trim().to_owned();
            (!t.is_empty()).then_some(t)
        })
        .map(|s| format!(": {}", s.chars().take(200).collect::<String>()))
        .unwrap_or_default();
    match r.status {
        401 | 403 => format!(
            "the database refused the export's credentials (HTTP {}){said}",
            r.status
        ),
        404 => format!("the database has no such database or bucket (404){said}"),
        s => format!("the database answered HTTP {s}{said}"),
    }
}

/// A series' readings between two times from the built-in history, as
/// lines, a page at a time.
async fn history_lines(
    sh: &Shared,
    e: &Export,
    names: &Names,
    s: &Series,
    kind: Kind,
    from: i64,
    to: i64,
) -> Result<Vec<String>, String> {
    let tags = names.tags(s);
    let mut out = Vec::new();
    let mut from = from;
    loop {
        let path = format!(
            "/history/samples?device={}&part={}&capability={}&value={}&from={}&to={}&resolution=raw",
            encode_component(&s.device),
            encode_component(&s.part),
            encode_component(&s.capability),
            encode_component(&s.value),
            encode_component(&format_rfc3339(from)),
            encode_component(&format_rfc3339(to)),
        );
        let v = core_json(sh, e, &path).await.map_err(|e| match e {
            Ended::Refused(w) | Ended::Lost(w) => w,
        })?;
        let points = v["points"].as_array().cloned().unwrap_or_default();
        let mut last = None;
        for p in &points {
            let Some(t) = p[0].as_i64().or_else(|| p[0].as_f64().map(|f| f as i64)) else {
                continue;
            };
            last = Some(t);
            let field = match (kind, &p[1]) {
                (Kind::Number, Value::Number(n)) => match n.as_f64().filter(|x| x.is_finite()) {
                    Some(x) => Field::Number(x),
                    None => continue,
                },
                (Kind::Bool, Value::Bool(b)) => Field::Bool(*b),
                _ => continue,
            };
            out.push(line::reading(&tags, &field, t));
        }
        match last {
            Some(t) if points.len() >= SAMPLES && t + 1 < to => from = t + 1,
            _ => return Ok(out),
        }
    }
}

/// Where a job's hours get their names: those before `before`, written
/// before, keep the names they were written with (`written`).
#[derive(Clone, Copy)]
struct HourNames<'a> {
    names: &'a Names,
    written: &'a Written,
    before: i64,
}

/// The hours' statistics of a series from the built-in history, and of a
/// total the newest hour with a row: a meter's energy over a gap is spread
/// back over hours that ended, up to [`SPREAD_BACK`].
async fn hourly_lines(
    sh: &Shared,
    e: &Export,
    hn: HourNames<'_>,
    s: &Series,
    from: i64,
    to: i64,
) -> Result<(Vec<String>, Option<i64>), String> {
    if hn.names.statistics(s).is_none() {
        return Ok((Vec::new(), None));
    }
    let path = format!(
        "/history/samples?device={}&part={}&capability={}&value={}&from={}&to={}&resolution=1h",
        encode_component(&s.device),
        encode_component(&s.part),
        encode_component(&s.capability),
        encode_component(&s.value),
        encode_component(&format_rfc3339(from)),
        encode_component(&format_rfc3339(to)),
    );
    let v = core_json(sh, e, &path).await.map_err(|e| match e {
        Ended::Refused(w) | Ended::Lost(w) => w,
    })?;
    Ok(points_lines(hn, s, &v["points"], to))
}

/// The lines of a series' hours (`points`, as `/history/samples` gives
/// them), and of a total the newest hour with a row.
fn points_lines(hn: HourNames<'_>, s: &Series, points: &Value, to: i64) -> (Vec<String>, Option<i64>) {
    let total = hn.names.statistics(s) == Some("total");
    let num = |x: &Value| x.as_f64().unwrap_or(f64::NAN);
    let mut seen: Option<i64> = None;
    let lines = points
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let t = p[0].as_i64().or_else(|| p[0].as_f64().map(|f| f as i64))?;
            if t >= to {
                return None;
            }
            let tags = hn.names.hour_tags(s, t, hn.written, hn.before);
            if total {
                seen = Some(seen.map_or(t, |b| b.max(t)));
                line::hourly(&tags, &[("sum", num(&p[1]))], t)
            } else {
                line::hourly(
                    &tags,
                    &[("mean", num(&p[1])), ("min", num(&p[2])), ("max", num(&p[3]))],
                    t,
                )
            }
        })
        .collect();
    (lines, seen)
}

/// The names and rooms a job wrote its hours from `from` on with
/// (`devices`), after those before (`written`): whether they changed. A
/// device seen first keeps its name back to its oldest hour. Names no job
/// writes with again are let go: of devices no longer listed, and those
/// before the oldest hour a job may read ([`BACK_MS`] and [`SPREAD_BACK`]
/// before `now`).
fn record_names(
    written: &mut Written,
    from: i64,
    devices: &HashMap<String, (String, Option<String>)>,
    now: i64,
) -> bool {
    let listed = written.len();
    written.retain(|d, _| devices.contains_key(d));
    let mut changed = written.len() != listed;
    let oldest = now - BACK_MS - SPREAD_BACK - HOUR;
    for (d, (name, room)) in devices {
        let v = written.entry(d.clone()).or_default();
        if v.last().is_none_or(|n| n.name != *name || n.room != *room) {
            v.push(Named {
                from: if v.is_empty() { i64::MIN } else { from },
                name: name.clone(),
                room: room.clone(),
            });
            changed = true;
        }
        let gone = v.iter().skip(1).take_while(|n| n.from <= oldest).count();
        if gone > 0 {
            v.drain(..gone);
            changed = true;
        }
    }
    changed
}

/// From when a job whose first hour is `from` reads a total's hours. When
/// the reading that ends a gap comes, the core spreads the gap's energy over
/// its whole hours without a reading and the hour of the reading before,
/// whether or not the silence had a cause: hours written before, empty or
/// with less. The newest hour written with a row (`known`) is that hour of
/// the reading before, so a job reads from it, at most [`SPREAD_BACK`]
/// before `from`, and writes it again with the hours after it; the cost is
/// that hour once a job. With none written since the module started, what
/// was written before is not known, and a gap that ends after the start
/// may have spread its energy back over any of the hours a job may reach:
/// every job reads from [`SPREAD_BACK`] before `from` until one has a row
/// (of a new export, which wrote nothing before `since`, from then).
fn read_from(known: Option<i64>, since: Option<i64>, from: i64) -> i64 {
    let back = from - SPREAD_BACK;
    known.or(since).map_or(back, |k| k.clamp(back, from))
}

/// A series' hours of a job from `from` to `to`, read by `read`
/// ([`hourly_lines`]): a measurement's from `from`, a total's from
/// [`read_from`]; and the newest hour of a total written with a row after
/// it (`known` before, which stays when the job reads none).
async fn series_hours<F, Fut>(
    read: F,
    total: bool,
    known: Option<i64>,
    since: Option<i64>,
    from: i64,
    to: i64,
) -> Result<(Vec<String>, Option<i64>), String>
where
    F: Fn(i64, i64) -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<String>, Option<i64>), String>>,
{
    let start = if total {
        read_from(known, since, from)
    } else {
        from
    };
    let (lines, seen) = read(start, to).await?;
    Ok((lines, seen.or(known)))
}

/// What a background job of the export read and wrote.
enum Job {
    /// Readings up to this time are in the database.
    CaughtUp(i64),
    /// Hours' statistics from `from` to `to` are in the database, written
    /// with the devices' names and rooms then (`devices`), and the newest
    /// hour of each total written with a row.
    Hours {
        from: i64,
        to: i64,
        rows_to: Vec<(Series, i64)>,
        devices: HashMap<String, (String, Option<String>)>,
    },
}

pub struct Exporter {
    sh: Arc<Shared>,
    e: Export,
    kept: Kept,
    names: Names,
    names_at: Option<Instant>,
    series: BTreeMap<Series, Kind>,
    buffer: Vec<(String, i64)>,
    first: Option<Instant>,
    /// Lines a full buffer dropped: read again from the history.
    gap: bool,
    /// A write failed: the next is tried at this time.
    retry_at: Option<Instant>,
    retry: Duration,
    state: Option<State>,
    written: u64,
    problem: Option<String>,
    /// Whether the problem came from the home's own API (a session that
    /// ended): the next session that connects clears it.
    problem_from_home: bool,
    job: Option<oneshot::Receiver<Result<Job, String>>>,
    /// Whether the job running is a catch-up (else the hours' statistics).
    catching_up: bool,
    hourly_due: bool,
    /// The newest hour of each total written with a row since the module
    /// started ([`read_from`]).
    rows_to: HashMap<Series, i64>,
    /// Of a new export, the hour before which it wrote nothing; none when
    /// it wrote hours before the module started.
    rows_since: Option<i64>,
    /// The names and rooms its hours were written with (`names.json`).
    named: Written,
}

/// The next time hourly statistics are read: two minutes after the hour.
fn next_hour(now: i64) -> i64 {
    now - now.rem_euclid(HOUR) + HOUR + AFTER_HOUR
}

fn at_instant(ms: i64) -> Instant {
    Instant::now() + Duration::from_millis(u64::try_from(ms - now_ms()).unwrap_or(0))
}

impl Exporter {
    pub fn new(sh: Arc<Shared>, e: Export) -> Exporter {
        let mut kept = sh.kept(&e.id);
        let now = now_ms();
        if kept.written_to == 0 {
            // A new export starts with what happens from now on.
            kept.written_to = now;
        }
        let hour = now - now.rem_euclid(HOUR);
        let rows_since = (kept.hourly_to == 0).then_some(hour);
        if kept.hourly_to == 0 {
            kept.hourly_to = hour;
        }
        // Hours that ended while the module was not running.
        let hourly_due = e.statistics && kept.hourly_to < hour;
        let retry = sh.retry;
        sh.keep(&e.id, kept);
        let named = sh.named(&e.id);
        Exporter {
            sh,
            e,
            kept,
            names: Names::default(),
            names_at: None,
            series: BTreeMap::new(),
            buffer: Vec::new(),
            first: None,
            gap: false,
            retry_at: None,
            retry,
            state: None,
            written: 0,
            problem: None,
            problem_from_home: false,
            job: None,
            catching_up: false,
            hourly_due,
            rows_to: HashMap::new(),
            rows_since,
            named,
        }
    }

    fn set_state(&mut self, s: State) {
        if self.state != Some(s) {
            self.state = Some(s);
            self.sh.notifier.value(
                &self.e.id,
                "main",
                crate::CAPABILITY,
                "state",
                Data::Text(s.word().into()),
            );
        }
    }

    async fn set_problem(&mut self, p: Option<String>) {
        self.show_problem(p, false).await;
    }

    /// A problem, or none, and whether it came from the home's own API.
    async fn show_problem(&mut self, p: Option<String>, from_home: bool) {
        self.problem_from_home = from_home && p.is_some();
        if self.problem != p {
            self.problem = p.clone();
            let _ = self.sh.problems.send((self.e.id.clone(), p)).await;
        }
    }

    /// Runs until the module stops it.
    pub async fn run(mut self) {
        loop {
            let why = self.session().await;
            let wait = self.retry;
            self.retry = (self.retry * 2).min(RETRY.1);
            match why {
                Ended::Refused(w) => {
                    self.set_state(State::Refused);
                    self.show_problem(Some(w), true).await;
                }
                Ended::Lost(w) => {
                    self.set_state(State::Waiting);
                    self.show_problem(Some(w), true).await;
                }
            }
            tokio::time::sleep(wait).await;
        }
    }

    async fn session(&mut self) -> Ended {
        self.names = match names(&self.sh, &self.e).await {
            Ok(n) => n,
            Err(e) => return e,
        };
        self.names_at = Some(Instant::now());
        let mut ws = match events(&self.sh, &self.e).await {
            Ok(ws) => ws,
            Err(e) => return e,
        };
        if let Err(e) = self.subscribe(&mut ws).await {
            return e;
        }
        // What was missed while it was not connected, from the history.
        if self.kept.written_to < now_ms() - self.sh.wait.as_millis() as i64 {
            self.gap = true;
        }
        self.retry = self.sh.retry;
        if self.problem_from_home {
            self.set_problem(None).await;
        }
        let mut hour = at_instant(next_hour(now_ms()));
        loop {
            if self.job.is_none() && self.retry_at.is_none() {
                if self.gap {
                    self.start_catch_up();
                } else if self.hourly_due {
                    self.hourly_due = false;
                    self.start_hours();
                }
            }
            let flush_at = match (self.retry_at, self.first) {
                (Some(t), _) => Some(t),
                (None, Some(f)) if self.buffer.len() >= BATCH => Some(f),
                (None, Some(f)) => Some(f + self.sh.wait),
                (None, None) => None,
            };
            tokio::select! {
                m = ws.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                        match v["type"].as_str() {
                            Some("changed") | Some("state") if v["topic"].as_str().is_some_and(|t| t.starts_with("values:")) => {
                                self.take(&v["data"]).await;
                            }
                            Some("reload") => {
                                // It fell behind: what it missed is read from the history.
                                self.gap = true;
                                if let Err(e) = self.subscribe(&mut ws).await {
                                    return e;
                                }
                            }
                            Some("refused") => {
                                return Ended::Refused(format!(
                                    "HomeSM closed the export's connection: {}",
                                    v["error"]["message"].as_str().unwrap_or("its person may no longer read")
                                ));
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return Ended::Lost("HomeSM's event connection closed".into()),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Ended::Lost(format!("HomeSM's event connection: {e}")),
                },
                _ = tokio::time::sleep_until(flush_at.unwrap_or_else(far)), if flush_at.is_some() => {
                    self.flush().await;
                }
                _ = tokio::time::sleep_until(hour) => {
                    hour = at_instant(next_hour(now_ms()));
                    if self.e.statistics {
                        self.hourly_due = true;
                    }
                    // Renamed devices and rooms show from the next hour on.
                    if let Ok(n) = names(&self.sh, &self.e).await {
                        self.names = n;
                        self.names_at = Some(Instant::now());
                    }
                }
                r = async {
                    match self.job.as_mut() {
                        Some(j) => Some(j.await),
                        None => None,
                    }
                }, if self.job.is_some() => {
                    self.job = None;
                    self.job_done(r).await;
                }
            }
        }
    }

    /// Subscribes to every value the token may read: the whole home, else
    /// each device it sees (at most 200).
    async fn subscribe(&mut self, ws: &mut Events) -> Result<(), Ended> {
        sub(ws, vec!["values:all".into()])
            .await
            .map_err(|e| Ended::Lost(format!("HomeSM's event connection: {e}")))?;
        let first = tokio::time::timeout(Duration::from_secs(30), ws.next()).await;
        let v: Value = match first {
            Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str(t.as_str()).unwrap_or(Value::Null),
            Ok(Some(Err(e))) => return Err(Ended::Lost(format!("HomeSM's event connection: {e}"))),
            _ => return Err(Ended::Lost("HomeSM's event connection did not answer".into())),
        };
        if v["type"] == "state" {
            self.take(&v["data"]).await;
            return Ok(());
        }
        let mut topics: Vec<String> = self
            .names
            .devices
            .keys()
            .filter(|d| self.e.devices.is_empty() || self.e.devices.contains(d))
            .map(|d| format!("values:{d}"))
            .collect();
        topics.sort();
        topics.truncate(200);
        sub(ws, topics)
            .await
            .map_err(|e| Ended::Lost(format!("HomeSM's event connection: {e}")))
    }

    async fn take(&mut self, data: &Value) {
        let mut unknown = false;
        for r in data.as_array().into_iter().flatten() {
            let (Some(d), Some(c)) = (r["device"].as_str(), r["capability"].as_str()) else {
                continue;
            };
            if !self.e.sends(d, c) || c == crate::CAPABILITY {
                continue;
            }
            unknown |= !self.names.devices.contains_key(d);
            let Some((s, kind, text, at)) = reading_line(&self.names, r) else {
                continue;
            };
            if self.series.len() < MAX_SERIES || self.series.contains_key(&s) {
                self.series.insert(s, kind);
            }
            if self.buffer.is_empty() {
                self.first = Some(Instant::now());
            }
            self.buffer.push((text, at));
        }
        if self.buffer.len() > BUFFER {
            let over = self.buffer.len() - BUFFER;
            self.buffer.drain(..over);
            self.gap = true;
        }
        if unknown && self.names_at.is_none_or(|t| t.elapsed() >= NAMES_EVERY) {
            self.names_at = Some(Instant::now());
            if let Ok(n) = names(&self.sh, &self.e).await {
                self.names = n;
            }
        }
    }

    async fn flush(&mut self) {
        if self.buffer.is_empty() {
            self.first = None;
            self.retry_at = None;
            return;
        }
        let lines: Vec<String> = self.buffer.iter().take(BATCH).map(|(l, _)| l.clone()).collect();
        let newest = self
            .buffer
            .iter()
            .take(BATCH)
            .map(|(_, at)| *at)
            .max()
            .unwrap_or(0);
        match write(&self.sh, &self.e, &lines).await {
            Ok(()) => {
                self.buffer.drain(..lines.len());
                self.first = (!self.buffer.is_empty()).then(Instant::now);
                self.retry_at = None;
                self.retry = self.sh.retry;
                self.written += lines.len() as u64;
                self.sh.notifier.value(
                    &self.e.id,
                    "main",
                    crate::CAPABILITY,
                    "written",
                    Data::Number(self.written as f64),
                );
                if !self.gap && self.job.is_none() && newest > self.kept.written_to {
                    self.kept.written_to = newest;
                    self.sh.keep_soon(&self.e.id, self.kept);
                }
                if !self.gap && !self.catching_up {
                    self.set_state(State::Writing);
                }
                self.set_problem(None).await;
            }
            Err(why) => {
                self.retry_at = Some(Instant::now() + self.retry);
                self.retry = (self.retry * 2).min(RETRY.1);
                self.set_state(State::Waiting);
                self.set_problem(Some(why)).await;
            }
        }
    }

    /// Reads what was missed from the built-in history and writes it, in
    /// a task of its own while live readings go on arriving.
    fn start_catch_up(&mut self) {
        self.gap = false;
        let now = now_ms();
        let from = self.kept.written_to.max(now - BACK_MS);
        let series: Vec<(Series, Kind)> = self
            .series
            .iter()
            .filter(|(_, k)| **k != Kind::Text)
            .map(|(s, k)| (s.clone(), *k))
            .collect();
        self.set_state(State::CatchingUp);
        self.catching_up = true;
        let (tx, rx) = oneshot::channel();
        let (sh, e, names) = (self.sh.clone(), self.e.clone(), self.names_copy());
        tokio::spawn(async move {
            let r = async {
                let mut lines = Vec::new();
                for (s, kind) in &series {
                    lines.extend(history_lines(&sh, &e, &names, s, *kind, from, now).await?);
                    if lines.len() >= BATCH {
                        write(&sh, &e, &lines).await?;
                        lines.clear();
                    }
                }
                write(&sh, &e, &lines).await?;
                Ok(Job::CaughtUp(now))
            }
            .await;
            let _ = tx.send(r);
        });
        self.job = Some(rx);
    }

    /// Reads the hours' statistics since the last written and writes them.
    fn start_hours(&mut self) {
        let now = now_ms();
        let to = now - now.rem_euclid(HOUR);
        let from = self.kept.hourly_to.max(to - BACK_MS);
        if from >= to {
            return;
        }
        let series: Vec<(Series, bool, Option<i64>)> = self
            .series
            .iter()
            .filter(|(s, k)| **k == Kind::Number && self.names.statistics(s).is_some())
            .map(|(s, _)| {
                let total = self.names.statistics(s) == Some("total");
                (s.clone(), total, self.rows_to.get(s).copied())
            })
            .collect();
        self.catching_up = false;
        let (tx, rx) = oneshot::channel();
        let (sh, e, names) = (self.sh.clone(), self.e.clone(), self.names_copy());
        let (since, written) = (self.rows_since, self.named.clone());
        tokio::spawn(async move {
            let r = async {
                let mut lines = Vec::new();
                let mut rows_to = Vec::new();
                let hn = HourNames {
                    names: &names,
                    written: &written,
                    before: from,
                };
                for (s, total, known) in &series {
                    // A gap that ended has its energy spread back over hours
                    // written before: read again, written over.
                    let read = |a: i64, b: i64| hourly_lines(&sh, &e, hn, s, a, b);
                    let (hours, last) = series_hours(read, *total, *known, since, from, to).await?;
                    lines.extend(hours);
                    if let Some(last) = last {
                        rows_to.push((s.clone(), last));
                    }
                    if lines.len() >= BATCH {
                        write(&sh, &e, &lines).await?;
                        lines.clear();
                    }
                }
                write(&sh, &e, &lines).await?;
                Ok(Job::Hours {
                    from,
                    to,
                    rows_to,
                    devices: names.devices.clone(),
                })
            }
            .await;
            let _ = tx.send(r);
        });
        self.job = Some(rx);
    }

    fn names_copy(&self) -> Names {
        Names {
            devices: self.names.devices.clone(),
            defs: self.names.defs.clone(),
        }
    }

    async fn job_done(&mut self, r: Option<Result<Result<Job, String>, oneshot::error::RecvError>>) {
        let catching_up = std::mem::take(&mut self.catching_up);
        match r {
            Some(Ok(Ok(Job::CaughtUp(to)))) => {
                self.kept.written_to = self.kept.written_to.max(to);
                self.sh.keep(&self.e.id, self.kept);
                self.set_state(if self.retry_at.is_some() {
                    State::Waiting
                } else {
                    State::Writing
                });
                self.set_problem(None).await;
            }
            Some(Ok(Ok(Job::Hours {
                from,
                to,
                rows_to,
                devices,
            }))) => {
                self.rows_to.extend(rows_to);
                self.kept.hourly_to = to;
                self.sh.keep(&self.e.id, self.kept);
                if record_names(&mut self.named, from, &devices, now_ms()) {
                    self.sh.keep_named(&self.e.id, &self.named);
                }
            }
            Some(Ok(Err(why))) => {
                // Tried again after the next wait, as a failed write is.
                if catching_up {
                    self.gap = true;
                } else {
                    self.hourly_due = true;
                }
                self.retry_at = Some(Instant::now() + self.retry);
                self.retry = (self.retry * 2).min(RETRY.1);
                self.set_state(State::Waiting);
                self.set_problem(Some(why)).await;
            }
            Some(Err(_)) | None => self.gap |= catching_up,
        }
    }
}

async fn sub(ws: &mut Events, topics: Vec<String>) -> Result<(), WsError> {
    let text = json!({"op": "sub", "topics": topics}).to_string();
    ws.send(Message::Text(text.into())).await
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn how_far_it_has_written_goes_to_disk_once_a_minute_and_at_a_stop() {
        let dir = std::env::temp_dir().join(format!("homesm-influx-kept-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let sh = Shared {
            core: String::new(),
            client: Arc::new(Client::new(Vec::new())),
            notifier,
            dir: dir.clone(),
            kept: Arc::default(),
            unsaved: Mutex::default(),
            named: Arc::default(),
            problems: mpsc::channel(1).0,
            wait: WAIT,
            retry: RETRY.0,
        };
        let to = |written_to: i64| Kept {
            written_to,
            hourly_to: 0,
        };
        let on_disk = || store::load_state(&dir).get("a").map(|k| k.written_to);
        sh.keep("a", to(1));
        assert_eq!(on_disk(), Some(1), "a catch-up or an hour's job: at once");
        for i in 2..7 {
            tokio::time::advance(WAIT).await;
            sh.keep_soon("a", to(i));
            assert_eq!(on_disk(), Some(1), "after {} s", (i - 1) * 10);
        }
        tokio::time::advance(WAIT).await;
        sh.keep_soon("a", to(7));
        assert_eq!(on_disk(), Some(7), "after a minute");
        sh.keep_soon("a", to(8));
        assert_eq!(sh.kept("a").written_to, 8, "a new session goes on from here");
        assert_eq!(on_disk(), Some(7));
        sh.save_kept();
        assert_eq!(on_disk(), Some(8), "at a stop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hours_are_read_after_they_end() {
        let at = 1_794_312_000_000; // a whole hour
        assert_eq!(next_hour(at), at + HOUR + AFTER_HOUR);
        assert_eq!(next_hour(at + 59 * MINUTE), at + HOUR + AFTER_HOUR);
        assert_eq!(authority("http://127.0.0.1:8080/"), "127.0.0.1:8080");
    }

    /// A job reads a total's hours from the newest written with a row, at
    /// most 7 days before its first hour; with none written since the module
    /// started, from 7 days before its first hour, of a new export from when
    /// it began.
    #[test]
    fn a_job_reads_a_total_from_the_newest_hour_written_with_a_row() {
        let h9 = 1_794_268_800_000 + 9 * HOUR; // 09:00 UTC
        assert_eq!(read_from(Some(h9), None, h9 + 3 * HOUR), h9);
        assert_eq!(read_from(Some(h9 + 2 * HOUR), None, h9 + 3 * HOUR), h9 + 2 * HOUR);
        // A gap longer than the spread: at most SPREAD_BACK.
        let from = h9 + 10 * DAY;
        assert_eq!(read_from(Some(h9), None, from), from - SPREAD_BACK);
        // Nothing written since the module started, which wrote before.
        assert_eq!(read_from(None, None, from), from - SPREAD_BACK);
        // A new export, which wrote nothing before 09:00.
        assert_eq!(read_from(None, Some(h9), h9 + 3 * HOUR), h9);
        assert_eq!(read_from(None, Some(h9), h9), h9);
        assert_eq!(read_from(None, Some(h9 - 8 * DAY), h9), h9 - SPREAD_BACK);
        assert_eq!(read_from(Some(h9 + HOUR), Some(h9), h9 + 3 * HOUR), h9 + HOUR);
    }

    /// The hours a job writes of a total, read from the core's rows as they
    /// stand (`core`, hour to sum), into the database (`db`), the newer of a
    /// series' lines for an hour over the older; the newest hour written
    /// with a row after it.
    async fn job(
        core: &BTreeMap<i64, f64>,
        db: &mut BTreeMap<i64, f64>,
        known: Option<i64>,
        (from, to): (i64, i64),
    ) -> Option<i64> {
        let read = |a: i64, b: i64| {
            let rows: Vec<(i64, f64)> = core.range(a..b).map(|(t, x)| (*t, *x)).collect();
            async move {
                let seen = rows.last().map(|l| l.0);
                Ok::<_, String>((rows.iter().map(|(t, x)| format!("{t} {x}")).collect(), seen))
            }
        };
        let (lines, known) = series_hours(read, true, known, None, from, to).await.unwrap();
        for l in lines {
            let (t, x) = l.split_once(' ').unwrap();
            db.insert(t.parse().unwrap(), x.parse().unwrap());
        }
        known
    }

    /// A gap's energy spread over hours already written reaches the
    /// database, however its end falls: (A) a plug's reading 1 minute after
    /// 11:00 ends the gap from 09:50, so the hour from 10:00 is read with
    /// its share and the hour from 09:00, written with 10 Wh, has 110 Wh;
    /// (B) an export that could not write from 11:00 to 13:05 reads three
    /// hours at once, the first with its share, and the hour from 09:00
    /// before them has its share too; (C) an online plug's quiet hours,
    /// written empty, have their shares when its next reading comes; (D) a
    /// gap that ends after the module started, more than an hour after its
    /// hours, has them all read. The database ends with what the core
    /// holds.
    #[tokio::test]
    async fn a_gap_s_energy_reaches_the_hours_written_before_it_ended() {
        let h = |i: i64| 1_794_268_800_000 + i * HOUR; // h(9) is 09:00 UTC
        let rows = |r: &[(i64, f64)]| r.iter().map(|(i, x)| (h(*i), *x)).collect::<BTreeMap<_, _>>();
        // (A) 990 Wh at 09:10, 1,000 Wh at 09:50, 1,710 Wh at 11:01.
        let mut db = BTreeMap::new();
        let known = job(&rows(&[(9, 10.0)]), &mut db, Some(h(8)), (h(9), h(10))).await;
        let core = rows(&[(9, 110.0), (10, 600.0), (11, 10.0)]);
        let known = job(&core, &mut db, known, (h(10), h(11))).await;
        let known = job(&core, &mut db, known, (h(11), h(12))).await;
        assert_eq!(db, core, "A");
        assert_eq!(known, Some(h(11)), "A");
        // (B) 1,000 Wh at 09:30, 1,300 Wh at 12:30; nothing written from the
        // 11:02 job to 13:05.
        let mut db = BTreeMap::new();
        let known = job(&rows(&[(9, 0.0)]), &mut db, Some(h(8)), (h(9), h(10))).await;
        let core = rows(&[(9, 50.0), (10, 100.0), (11, 100.0), (12, 50.0)]);
        job(&core, &mut db, known, (h(10), h(13))).await;
        assert_eq!(db, core, "B");
        // (C) 100 Wh at 09:30, 400 Wh at 12:30, every job on time.
        let mut db = BTreeMap::new();
        let quiet = rows(&[(9, 0.0)]);
        let mut known = job(&quiet, &mut db, Some(h(8)), (h(9), h(10))).await;
        for i in 10..12 {
            known = job(&quiet, &mut db, known, (h(i), h(i + 1))).await;
        }
        assert_eq!(known, Some(h(9)), "C");
        job(&core, &mut db, known, (h(12), h(13))).await;
        assert_eq!(db, core, "C");
        // (D) after the module started at 10:30: 1,000 Wh at 08:00 and
        // 1,050 Wh at 08:50 were written before it; a reading stamped 12:30
        // comes at 14:10, its energy spread from 08:50 over the hours to
        // 12:00, before the hour of any job after it.
        let mut db = BTreeMap::new();
        let mut known = None;
        for i in 10..14 {
            known = job(&rows(&[(8, 50.0)]), &mut db, known, (h(i), h(i + 1))).await;
        }
        let core = rows(&[(8, 70.0), (9, 120.0), (10, 120.0), (11, 120.0), (12, 70.0)]);
        for i in 14..16 {
            known = job(&core, &mut db, known, (h(i), h(i + 1))).await;
        }
        assert_eq!(db, core, "D");
        assert_eq!(known, Some(h(12)), "D");
    }

    /// A DSMR 4 meter's gas reading stamped on the clock hour comes 4
    /// minutes later, after that hour's job: the level at 18:00 closes the
    /// hour from 17:00 (`homesm-core`'s energy tests), which the 18:02 job
    /// could not read. The 19:02 job reads from the newest hour written with
    /// a row, 16:00, and writes the hour from 17:00 with its 311 L.
    #[tokio::test]
    async fn a_late_dsmr_4_gas_reading_reaches_the_hour_it_closes() {
        let h = |i: i64| 1_794_268_800_000 + i * HOUR; // h(16) is 16:00 UTC
        let rows = |r: &[(i64, f64)]| r.iter().map(|(i, x)| (h(*i), *x)).collect::<BTreeMap<_, _>>();
        // The core at 17:02 (the reading stamped 16:00 came at 16:04), at
        // 18:02 (the one stamped 17:00 at 17:04) and at 19:02 (the one
        // stamped 18:00 at 18:04); the 16:02 job wrote the hour from 14:00.
        let at_17 = rows(&[(14, 280.0), (15, 300.0)]);
        let at_18 = rows(&[(14, 280.0), (15, 300.0), (16, 289.0)]);
        let at_19 = rows(&[(14, 280.0), (15, 300.0), (16, 289.0), (17, 311.0)]);
        let mut db = rows(&[(14, 280.0)]);
        let known = job(&at_17, &mut db, Some(h(14)), (h(16), h(17))).await;
        assert_eq!(known, Some(h(15)));
        let known = job(&at_18, &mut db, known, (h(17), h(18))).await;
        assert_eq!(known, Some(h(16)));
        assert_eq!(db.get(&h(17)), None, "the 18:02 job");
        let known = job(&at_19, &mut db, known, (h(18), h(19))).await;
        assert_eq!(db.get(&h(17)), Some(&311.0));
        assert_eq!(db, at_19);
        assert_eq!(known, Some(h(17)));
    }

    /// A meter renamed at 10:15, "Mains" to "Main meter": the hour from
    /// 09:00, written before with the old name and the newest hour of the
    /// total written with a row, is written again with it, and the hours
    /// from 10:00 on with the new one, so a query by the device's id counts
    /// each hour once.
    #[tokio::test]
    async fn a_renamed_device_s_hours_written_before_keep_their_name() {
        let h = |i: i64| 1_794_268_800_000 + i * HOUR;
        let s = Series {
            device: "d_meter".into(),
            part: "main".into(),
            capability: "energy_meter".into(),
            value: "imported".into(),
        };
        let names_as = |name: &str| {
            let mut n = Names::default();
            n.devices.insert("d_meter".into(), (name.into(), None));
            n.defs.insert(
                ("energy_meter".into(), "imported".into()),
                Def {
                    unit: Some("watt_hour".into()),
                    statistics: Some("total".into()),
                },
            );
            n
        };
        // The core holds 600 Wh every hour; the database a point per series
        // and time, the newer over the older.
        let core: BTreeMap<i64, f64> = (8..12).map(|i| (h(i), 600.0)).collect();
        let mut db: BTreeMap<(String, i64), f64> = BTreeMap::new();
        let mut written = Written::new();
        let mut known = None;
        for (name, from, to) in [
            ("Mains", h(8), h(10)),
            ("Main meter", h(10), h(11)),
            ("Main meter", h(11), h(12)),
        ] {
            let names = names_as(name);
            let hn = HourNames {
                names: &names,
                written: &written,
                before: from,
            };
            let read = |a: i64, b: i64| {
                let points: Value = core.range(a..b).map(|(t, x)| json!([t, x])).collect();
                let out = points_lines(hn, &s, &points, b);
                async move { Ok::<_, String>(out) }
            };
            // A new export, which began at 08:00.
            let (lines, k) = series_hours(read, true, known, Some(h(8)), from, to)
                .await
                .unwrap();
            known = k;
            for l in lines {
                let (series, t) = l.rsplit_once(' ').unwrap();
                let (key, sum) = series.split_once(" sum=").unwrap();
                db.insert((key.to_owned(), t.parse().unwrap()), sum.parse().unwrap());
            }
            record_names(&mut written, from, &names.devices, to);
        }
        let by_device: f64 = db.values().sum();
        assert_eq!(by_device, core.values().sum::<f64>(), "{db:#?}");
        let old: Vec<i64> = db
            .keys()
            .filter(|(k, _)| k.contains(",name=Mains,"))
            .map(|(_, t)| *t)
            .collect();
        assert_eq!(old, [h(8), h(9)], "{db:#?}");
        assert_eq!(
            written["d_meter"],
            [
                Named {
                    from: i64::MIN,
                    name: "Mains".into(),
                    room: None
                },
                Named {
                    from: h(10),
                    name: "Main meter".into(),
                    room: None
                }
            ]
        );
    }
}
