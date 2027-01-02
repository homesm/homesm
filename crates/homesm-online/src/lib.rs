//! homesm-online: online services that need no device (id `online`,
//! `docs/modules/online.md`). Each service a person adds is a device:
//!
//! - the weather from MET Norway's Locationforecast 2.0, asked again exactly
//!   when its answer expires, with `If-Modified-Since`;
//! - a solar forecast from Forecast.Solar's public estimate, for the
//!   person's panels, once an hour;
//! - the grid's carbon intensity from Electricity Maps, with the person's
//!   own key, once an hour, and beside it the power breakdown's fossil-free
//!   and renewable shares where the key includes it;
//! - electricity prices from Energy-Charts for a bidding zone, now by the
//!   quarter hour and the hours ahead hour by hour, with the person's own
//!   surcharge and VAT, in the currency of their bill (converted at the
//!   European Central Bank's daily reference rate or at a rate they typed),
//!   and the renewable share of the zone's country's load now, once an hour;
//! - radio stations from radio-browser.info: found by a search, kept as the
//!   parts of one device, and tuned in (the stream's address asked for and
//!   the listen counted) when a person or a rule plays one;
//! - a value from a web address of the person's own, read every so often;
//! - Claude, Anthropic's AI model, with the person's own API key, which a
//!   rule asks a question and whose answer it uses.
//! - a voice from ElevenLabs with the person's own key: `speech.speak` makes
//!   a clip of a text, served on this machine for the core to play on the
//!   home's speakers.
//!
//! The weather at an event's place and time (`weather.forecast`) comes
//! from MET Norway too, while the home has a forecast from it: for a point
//! the core rounded to about a kilometre, kept in memory only
//! ([`forecast`]).
//!
//! Calendars it read before are `calsync`'s (module-protocol.md,
//! "Calendars handed over"): it keeps their entries only to hand them over
//! through the core, reads none and announces none.
//!
//! Requests go out one at a time from a task of their own, so that the
//! core's requests are answered at once. Between requests the module waits
//! on exact timers: the next answer due, the next full hour or midnight at
//! which a forecast's parts move on, or the next point of a solar
//! estimate.

mod ai;
mod ai_tools;
#[cfg(test)]
mod broken_tests;
mod carbon;
mod clips;
mod forecast;
mod gemini;
mod mcp;
mod mcp_servers;
mod met;
mod owm;
mod prices;
mod radio;
mod rates;
mod renewable;
mod services;
mod solar;
mod stations;
mod store;
mod voice;
mod web;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::https as http;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, CalendarEntries, CalendarEntry, CalendarHandoverParams, Device, Health, HealthState,
    Identifier, ModuleInfo, Part, PartCapability, Reading, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, WeatherForecast, WeatherForecastParams, code, connects, offer, purpose,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::store::{Cache, Cached, Key, Service, Store, What};

pub use http::{crc32, user_agent};

const MAX_WEATHER: usize = 8;
/// Forecast.Solar answers one address 12 times an hour without a key.
const MAX_SOLAR: usize = 4;
const MAX_CARBON: usize = 4;
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Requests waiting for the request task, and answers waiting for the module.
const JOBS: usize = 16;
/// Pauses after a failed request, then hourly.
const RETRY_MIN: [i64; 6] = [1, 2, 5, 10, 30, 60];
/// A refused request (a wrong key, a place a service does not cover) is
/// tried again after this long.
const REFUSED: i64 = 6 * HOUR;
/// How long an answer is used when the service says nothing (MET Norway
/// always does), and the longest that is believed.
const DEFAULT_FRESH: i64 = HOUR;
const MAX_FRESH: i64 = 6 * HOUR;
/// An answer that says it has expired already is asked for again after this.
const MIN_FRESH: i64 = 10 * MINUTE;
/// Forecast.Solar and Electricity Maps are asked this often.
const EVERY: i64 = HOUR;
/// Values not renewed for this long are reported stale.
const STALE_AFTER: i64 = 3 * HOUR;
/// The longest the module sleeps before it looks at the clock again.
const LONGEST_SLEEP: i64 = HOUR;
/// The time zones offered: by continent or ocean and city.
const ZONE_AREAS: &[&str] = &[
    "Africa/",
    "America/",
    "Antarctica/",
    "Arctic/",
    "Asia/",
    "Atlantic/",
    "Australia/",
    "Europe/",
    "Indian/",
    "Pacific/",
];

/// The services' addresses; the tests point them at fakes on this machine.
#[derive(Debug, Clone)]
pub struct Urls {
    pub met: String,
    pub solar: String,
    pub carbon: String,
    /// radio-browser.info: a name that stands for all of its servers.
    pub radio: String,
    /// Energy-Charts.
    pub prices: String,
    /// The European Central Bank's reference rates.
    pub ecb: String,
    /// Anthropic's API, for Claude.
    pub anthropic: String,
    /// Google's Gemini API.
    pub gemini: String,
    /// ElevenLabs.
    pub voice: String,
    /// OpenWeatherMap.
    pub openweather: String,
}

impl Default for Urls {
    fn default() -> Self {
        Urls {
            met: "https://api.met.no".into(),
            solar: "https://api.forecast.solar".into(),
            carbon: "https://api.electricitymaps.com".into(),
            radio: "https://all.api.radio-browser.info".into(),
            prices: "https://api.energy-charts.info".into(),
            ecb: "https://www.ecb.europa.eu".into(),
            anthropic: "https://api.anthropic.com".into(),
            gemini: "https://generativelanguage.googleapis.com".into(),
            voice: "https://api.elevenlabs.io".into(),
            openweather: "https://api.openweathermap.org".into(),
        }
    }
}

impl Urls {
    fn hosts(&self) -> Vec<String> {
        [
            &self.met,
            &self.solar,
            &self.carbon,
            &self.radio,
            &self.prices,
            &self.ecb,
            &self.anthropic,
            &self.gemini,
            &self.voice,
            &self.openweather,
        ]
        .iter()
        .filter_map(|u| u.split("://").nth(1))
        .map(|r| r.split(['/', ':']).next().unwrap_or_default().to_owned())
        .collect()
    }
}

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("online", "Online services", env!("CARGO_PKG_VERSION"))
        // Its calendars went to calsync (module-protocol.md, "Calendars
        // handed over"): it hands over those it still keeps, and links none.
        // The weather at an event's place, while the home has a forecast
        // from MET Norway: refused otherwise.
        .offers(&[
            offer::SETUP,
            offer::REMOVE,
            offer::CALENDAR_HANDOVER,
            offer::FORECAST,
        ])
        .setup(vec![
            SetupFlow::new("weather", "Add a weather forecast").purpose(purpose::ADD),
            SetupFlow::new("openweathermap", "Add the weather from OpenWeatherMap").purpose(purpose::ADD),
            SetupFlow::new("solar", "Add a solar forecast").purpose(purpose::ADD),
            SetupFlow::new("carbon", "Add the grid's carbon intensity").purpose(purpose::ADD),
            SetupFlow::new("prices", "Add electricity prices").purpose(purpose::ADD),
            SetupFlow::new("radio", "Add a radio station").purpose(purpose::ADD),
            SetupFlow::new("radio_remove", "Remove a radio station"),
            SetupFlow::new("web_value", "Add a value from the web").purpose(purpose::ADD),
            SetupFlow::new("ai", "Add Claude, an AI model").purpose(purpose::ADD),
            SetupFlow::new("gemini", "Add Gemini, an AI model").purpose(purpose::ADD),
            SetupFlow::new("voice", "Add a voice from ElevenLabs").purpose(purpose::ADD),
            SetupFlow::new(mcp_servers::FLOW, "Add an MCP server").purpose(purpose::ADD),
        ])
        .connects(&[connects::SERVICE])
        .brands(&[
            "MET Norway",
            "Forecast.Solar",
            "Electricity Maps",
            "Energy-Charts",
            "radio-browser.info",
            "Anthropic",
            "Claude",
            "Google Gemini",
            "ElevenLabs",
            "OpenWeatherMap",
        ])
}

/// A calendar kept only to be handed over to calsync.
fn is_calendar(w: &What) -> bool {
    matches!(w, What::Calendar { .. } | What::GoogleCalendar { .. })
}

/// The Google client the module's Google calendars were signed in with,
/// told to calsync with each one handed over: the device client this
/// module signed in with (`--google-device-client-id`, else
/// `HOMESM_GOOGLE_DEVICE_CLIENT_ID` when HomeSM runs or was built), never
/// the web client new sign-ins use (`HOMESM_GOOGLE_CLIENT_ID`). Left out,
/// calsync takes its device client.
fn google_client(args: &[String]) -> Option<String> {
    args.iter()
        .position(|a| a == "--google-device-client-id")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            homesm_oauth::setting(
                "HOMESM_GOOGLE_DEVICE_CLIENT_ID",
                option_env!("HOMESM_GOOGLE_DEVICE_CLIENT_ID"),
            )
        })
}

/// `--met-url`, `--solar-url`, `--carbon-url`, `--radio-url`,
/// `--prices-url`, `--ecb-url`, `--anthropic-url`, `--gemini-url`,
/// `--voice-url`, `--openweather-url`: other addresses for the services,
/// for tests against fakes.
fn options(rest: &[String]) -> Urls {
    let arg = |name: &str| {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1))
            .map(|s| s.trim_end_matches('/').to_owned())
    };
    let d = Urls::default();
    Urls {
        met: arg("--met-url").unwrap_or(d.met),
        solar: arg("--solar-url").unwrap_or(d.solar),
        carbon: arg("--carbon-url").unwrap_or(d.carbon),
        radio: arg("--radio-url").unwrap_or(d.radio),
        prices: arg("--prices-url").unwrap_or(d.prices),
        ecb: arg("--ecb-url").unwrap_or(d.ecb),
        anthropic: arg("--anthropic-url").unwrap_or(d.anthropic),
        gemini: arg("--gemini-url").unwrap_or(d.gemini),
        voice: arg("--voice-url").unwrap_or(d.voice),
        openweather: arg("--openweather-url").unwrap_or(d.openweather),
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("online");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let urls = options(&args.rest);
    let rest = args.rest.clone();
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let (jobs_tx, jobs_rx) = mpsc::channel(JOBS);
        let (done_tx, done_rx) = mpsc::channel(JOBS);
        let fetch = tokio::spawn(fetcher(jobs_rx, done_tx, urls.hosts()));
        let mut m = Module::new(dir, notifier, urls, jobs_tx);
        m.google_client = google_client(&rest);
        m.start();
        m.run(requests, done_rx).await;
        fetch.abort();
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

// ---------------------------------------------------------------- requests

#[derive(Debug)]
enum Purpose {
    /// A service's regular request.
    Refresh(String),
    /// The request a service makes beside its own ([`Side`]).
    Side(String),
    /// The carbon set-up's first request, which finds the zone and checks the key.
    CarbonSetup(String),
    /// A search for radio stations, for a set-up conversation.
    RadioSearch(String),
    /// A station's address for the command `tune`.
    Tune { op: String, part: String, cause: Cause },
    /// A new service's first request, for a set-up conversation.
    Check(String),
    /// The European Central Bank's reference rates, for prices in another
    /// currency.
    Rates,
    /// A web value read for the command `fetch`.
    Fetch { id: String, op: String, cause: Cause },
    /// The AI model set-up's first question, which tries the key and the model.
    AiCheck(String),
    /// A question to an AI model for the command `ask`, asked at `asked`.
    Ask {
        id: String,
        op: String,
        cause: Cause,
        asked: i64,
    },
    /// The voice set-up's list of voices, which tries the key.
    VoiceSetup(String),
    /// A clip for the command `speak`: what it is made of (`clip`), how
    /// many characters, in whose voice.
    Speak {
        op: String,
        clip: String,
        chars: usize,
        voice: String,
        cause: Cause,
    },
    /// MET Norway's forecast for a point, for `weather.forecast`: sent no
    /// later than `by`.
    Forecast { key: forecast::Key, by: Instant },
}

impl Purpose {
    /// When a request must have been answered, if it must.
    fn deadline(&self) -> Option<Instant> {
        match self {
            Purpose::Forecast { by, .. } => Some(*by),
            _ => None,
        }
    }
}

/// A `weather.forecast` waiting for MET Norway's answer for its point,
/// answered with an error at `deadline`.
struct Waiting {
    key: forecast::Key,
    from: i64,
    to: i64,
    deadline: i64,
    reply: homesm_modkit::Reply<WeatherForecast>,
}

#[derive(Debug)]
struct Job {
    purpose: Purpose,
    req: http::Request,
}

#[derive(Debug)]
struct Done {
    purpose: Purpose,
    result: Result<http::Response, String>,
}

/// Sends requests one after another. The root certificates are read when a
/// request arrives and let go when none waits.
async fn fetcher(mut jobs: mpsc::Receiver<Job>, done: mpsc::Sender<Done>, hosts: Vec<String>) {
    while let Some(first) = jobs.recv().await {
        let client = http::Client::new(hosts.clone());
        let mut next = Some(first);
        while let Some(mut job) = next.take() {
            // The weather at an event's place waits no longer than its
            // deadline, its turn included.
            let result = match job.purpose.deadline() {
                Some(by) if by <= Instant::now() => Err("its turn came too late".to_owned()),
                Some(by) => {
                    job.req.timeout = job.req.timeout.min(by.saturating_duration_since(Instant::now()));
                    client.send(&job.req).await
                }
                None => client.send(&job.req).await,
            };
            if done
                .send(Done {
                    purpose: job.purpose,
                    result,
                })
                .await
                .is_err()
            {
                return;
            }
            next = jobs.try_recv().ok();
        }
    }
}

// ---------------------------------------------------------------- state

/// The request a service makes beside its own: Electricity Maps' power
/// breakdown beside the carbon intensity, Energy-Charts' renewable share
/// beside the prices. Its failures are its own: they never touch the
/// service's values, its availability or its own requests.
#[derive(Default)]
struct Side {
    /// When to ask it next. The power breakdown has none of its own: it is
    /// asked right after an intensity that came.
    next: Option<i64>,
    /// For the power breakdown: not asked before this (after a refusal or a
    /// 429), and then with the first intensity that comes.
    held: Option<i64>,
    asking: bool,
    failures: usize,
    problem: Option<String>,
}

/// What the module knows about a service while it runs.
#[derive(Default)]
struct Live {
    /// When to ask the service next, in milliseconds since 1970.
    next: Option<i64>,
    asking: bool,
    failures: usize,
    problem: Option<String>,
    last_ok: Option<i64>,
    /// When its values move on next.
    change: Option<i64>,
    availability: Option<Availability>,
    cached: Cached,
    said_deprecated: bool,
    /// The cause of the next readings: the command that asked for them.
    cause: Option<Cause>,
    side: Side,
}

#[derive(Debug, Clone)]
enum FlowState {
    Weather,
    /// The weather from OpenWeatherMap, with the person's key.
    OpenWeather,
    Solar,
    Carbon,
    /// The key is being tried; it is held here until the answer comes.
    CarbonChecking {
        name: String,
        key: Key,
    },
    /// An error step was shown; any answer goes back to the form.
    CarbonAgain,
    /// The search for radio stations.
    RadioForm,
    /// The directory is being searched with what the form was given.
    RadioSearching(serde_json::Map<String, Value>),
    /// The stations found, to choose one from.
    RadioFound(Vec<radio::Found>),
    /// The search failed; any answer goes back to the form.
    RadioAgain,
    /// The stations kept, to remove one.
    RadioRemove,
    Prices,
    WebValue,
    /// A new service's first request is out; its answer adds the device.
    Checking {
        name: String,
        what: What,
        /// What the form was given, without its secrets.
        values: serde_json::Map<String, Value>,
        form: Box<FlowState>,
    },
    /// The first request failed; any answer goes back to the form.
    CheckAgain {
        form: Box<FlowState>,
        values: serde_json::Map<String, Value>,
    },
    /// The AI model's form, for Claude or for Gemini.
    Ai(ai::Maker),
    /// Its first question is out; the key is held here until the answer comes.
    AiChecking {
        name: String,
        what: What,
        values: serde_json::Map<String, Value>,
    },
    /// The first question failed; any answer goes back to the form.
    AiAgain {
        maker: ai::Maker,
        values: serde_json::Map<String, Value>,
    },
    /// A voice from ElevenLabs: its name and key.
    Voice,
    /// The key is being tried; it is held here until the answer comes.
    VoiceChecking {
        name: String,
        key: Key,
    },
    /// The account's voices, to choose the one it speaks in.
    VoiceChoose {
        name: String,
        key: Key,
        voices: Vec<voice::Voice>,
    },
    /// The key did not work; any answer goes back to the form.
    VoiceAgain,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    urls: Urls,
    jobs: mpsc::Sender<Job>,
    store: Store,
    broken: Option<String>,
    /// What `cache.json` holds, as it was last written.
    cache: Cache,
    /// When `cache.json` was last written by this run of the module.
    stamped: Option<i64>,
    live: HashMap<String, Live>,
    zones: HashMap<String, TimeZone>,
    flows: HashMap<String, Flow>,
    /// Names given in set-up, until the core has them (never written).
    names: HashMap<String, String>,
    health: Option<Health>,
    /// The radio stations the home keeps.
    radio: radio::Stations,
    radio_broken: Option<String>,
    /// The AI models' limits while the module runs.
    ai: HashMap<String, ai::Live>,
    /// The speech clips the voices made, served on this machine.
    clips: clips::Clips,
    /// MCP servers whose tools AI models' questions may use.
    mcp: mcp_servers::State,
    /// The Google client its Google calendars were signed in with.
    google_client: Option<String>,
    /// The European Central Bank's last days of rates, oldest first.
    rates: Vec<rates::Day>,
    /// When they are read next, while a price service needs them.
    rates_next: Option<i64>,
    rates_asking: bool,
    rates_failures: usize,
    /// Why the last reading of them failed.
    rates_problem: Option<String>,
    /// The weather at events' places: MET's steps by point, in memory only.
    forecasts: forecast::Cache,
    /// Requests waiting for MET's answers, at most [`forecast::MAX_WAITING`].
    waiting: Vec<Waiting>,
    /// The points whose request to MET is out.
    asking: HashSet<forecast::Key>,
    /// MET asked for fewer requests, or refused: no point is asked before then.
    forecast_held: Option<i64>,
}

fn reading(
    device: &str,
    part: &str,
    capability: &str,
    value: &str,
    data: Option<Data>,
    quality: Quality,
) -> Reading {
    let quality = if data.is_some() { quality } else { Quality::Unknown };
    Reading::new(device, part, capability, value, data.unwrap_or(Data::Null)).quality(quality)
}

fn kind_name(w: &What) -> &'static str {
    match w {
        What::Weather { .. } => "The weather",
        What::Solar { .. } => "The solar forecast",
        What::Carbon { .. } => "The carbon intensity",
        What::Prices { .. } => "The electricity prices",
        What::Calendar { .. } => "The calendar",
        What::GoogleCalendar { .. } => "The Google calendar",
        What::WebValue { .. } => "The web value",
        What::Ai { .. } => "The AI model",
        What::Voice { .. } => "The voice",
    }
}

/// How long a service's answer lasts from when it was taken: what a restart
/// waits before it asks again. None for an AI model, which is asked only by
/// its command, so only its usage counts.
fn lifetime(what: &What, cached: &Cached) -> Option<i64> {
    let l = match what {
        What::Weather { .. } => cached.fresh_until.map_or(DEFAULT_FRESH, |u| u - cached.fetched),
        What::Solar { .. } | What::Carbon { .. } => EVERY,
        What::Prices { .. } => prices::next_ask(&cached.prices, cached.fetched) - cached.fetched,
        What::Calendar { every, .. } | What::GoogleCalendar { every, .. } | What::WebValue { every, .. } => {
            i64::from(*every) * MINUTE
        }
        What::Ai { .. } => return None,
        What::Voice { .. } => voice::EVERY,
    };
    Some(l.max(0))
}

fn when_text(ms: i64) -> String {
    let s = format_rfc3339(ms);
    format!("{} UTC", s.get(11..16).unwrap_or(&s))
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, urls: Urls, jobs: mpsc::Sender<Job>) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let cache = store::load_cache(&dir);
        let rates = cache.rates.clone();
        let (radio, radio_broken) = match radio::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (radio::Stations::default(), Some(e)),
        };
        let mcp = mcp_servers::State::load(&dir);
        Module {
            notifier,
            dir,
            urls,
            jobs,
            store,
            broken,
            cache,
            stamped: None,
            live: HashMap::new(),
            zones: HashMap::new(),
            flows: HashMap::new(),
            names: HashMap::new(),
            health: None,
            radio,
            radio_broken,
            ai: HashMap::new(),
            clips: clips::Clips::default(),
            mcp,
            google_client: None,
            rates,
            rates_next: None,
            rates_asking: false,
            rates_failures: 0,
            rates_problem: None,
            forecasts: forecast::Cache::default(),
            waiting: Vec::new(),
            asking: HashSet::new(),
            forecast_held: None,
        }
    }

    fn start(&mut self) {
        let now = now_ms();
        for s in self.store.services.clone() {
            if is_calendar(&s.what) {
                // Kept only to be handed over to calsync: neither read nor
                // announced.
                continue;
            }
            let cached = self.cache.services.get(&s.id).cloned().unwrap_or_default();
            // A service is not asked again before its last answer expires,
            // restart or not.
            let (has_data, until, longest) = match &s.what {
                What::Weather { .. } => (!cached.weather.is_empty(), cached.fresh_until, MAX_FRESH),
                What::Solar { .. } => (cached.solar.is_some(), Some(cached.fetched + EVERY), MAX_FRESH),
                What::Carbon { .. } => (cached.carbon.is_some(), Some(cached.fetched + EVERY), MAX_FRESH),
                // The next look for tomorrow's prices may be a day away.
                What::Prices { .. } => (
                    !cached.prices.is_empty(),
                    Some(prices::next_ask(&cached.prices, cached.fetched)),
                    2 * DAY,
                ),
                What::WebValue { every, .. } => (
                    cached.web.is_some(),
                    Some(cached.fetched + i64::from(*every) * MINUTE),
                    DAY,
                ),
                // Kept only to be handed over: never here.
                What::Calendar { .. } | What::GoogleCalendar { .. } => continue,
                // Asked only by its command: its values are its usage.
                What::Ai { .. } => (true, None, DAY),
                What::Voice { .. } => (
                    cached.voices.is_some(),
                    Some(cached.fetched + voice::EVERY),
                    2 * DAY,
                ),
            };
            let next = until
                .filter(|t| has_data && *t > now && *t < now + longest)
                .unwrap_or(now);
            self.add_live(&s, cached, next);
            if has_data {
                // The values from before the restart, as old as they are.
                if let Some(l) = self.live.get_mut(&s.id) {
                    l.last_ok = Some(l.cached.fetched);
                }
            }
            self.announce(&s);
            if has_data {
                self.publish(&s.id);
            }
        }
        // The rates are read at start when a price service needs them.
        if self.needs_rates() {
            self.rates_next = Some(now);
        }
        self.start_radio();
        self.mcp_start();
        tracing::info!(
            "{} services, {} radio stations",
            self.store.services.len(),
            self.radio.stations.len()
        );
        self.report_health();
    }

    fn add_live(&mut self, s: &Service, cached: Cached, next: i64) {
        if let What::Weather { time_zone, .. } = &s.what {
            self.zones.insert(
                s.id.clone(),
                TimeZone::named(time_zone).unwrap_or_else(TimeZone::utc),
            );
        }
        // An AI model is asked only by its command.
        let next = (!matches!(s.what, What::Ai { .. })).then_some(next);
        // The request beside: the renewable share an hour after the one
        // kept. The power breakdown only right after an intensity that came
        // (the set-up's, or the next one).
        let now = now_ms();
        let side = match &s.what {
            What::Prices { .. } => Some(
                cached
                    .renewable
                    .as_ref()
                    .map(|r| r.taken + EVERY)
                    .filter(|t| *t > now && *t <= now + EVERY)
                    .unwrap_or(now),
            ),
            _ => None,
        };
        self.live.insert(
            s.id.clone(),
            Live {
                next,
                cached,
                side: Side {
                    next: side,
                    ..Side::default()
                },
                ..Live::default()
            },
        );
    }

    fn service(&self, id: &str) -> Option<&Service> {
        self.store.services.iter().find(|s| s.id == id)
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    /// Writes `cache.json` when an answer in it changed, a service came or
    /// went, or else an answer's stamp in it is older than half its
    /// lifetime and the file was not written for an hour
    /// ([`store::cache_write`]): an answer that comes again unchanged
    /// writes nothing.
    fn save_cache(&mut self) {
        let now = now_ms();
        let live = self.live.iter().map(|(id, l)| {
            let lasts = self.service(id).and_then(|s| lifetime(&s.what, &l.cached));
            (id.as_str(), &l.cached, lasts)
        });
        if store::cache_write(&self.cache, live, self.stamped, now) == store::CacheWrite::No
            && self.cache.rates == self.rates
        {
            return;
        }
        self.cache.rates = self.rates.clone();
        for (id, l) in &self.live {
            self.cache.services.insert(id.clone(), l.cached.clone());
        }
        self.cache.services.retain(|id, _| self.live.contains_key(id));
        self.stamped = Some(now);
        if let Err(e) = store::save_cache(&self.dir, &self.cache) {
            tracing::warn!("writing {} failed: {e}", store::CACHE);
        }
    }

    // ------------------------------------------------------------ devices

    fn device(&self, s: &Service) -> Device {
        let (maker, model, kind, description, parts) = match &s.what {
            What::Weather {
                latitude,
                longitude,
                owm,
                ..
            } => (
                if owm.is_some() {
                    "OpenWeather"
                } else {
                    "MET Norway"
                }
                .to_owned(),
                "Weather forecast",
                "weather",
                match owm {
                    Some(o) => format!(
                        "The weather at {latitude:.3}, {longitude:.3}: weather data provided by OpenWeather ({}), read every 30 minutes.",
                        if o.one_call {
                            "One Call API 3.0"
                        } else {
                            "the free 5-day forecast"
                        }
                    ),
                    None => format!(
                        "The weather at {latitude:.3}, {longitude:.3}: data from MET Norway (CC BY 4.0)."
                    ),
                },
                met::parts()
                    .into_iter()
                    .map(|(id, label, values)| {
                        Part::new(
                            id,
                            vec![
                                PartCapability::new(met::CAPABILITY).with_values(
                                    &values
                                        .iter()
                                        .copied()
                                        .filter(|v| *v != "condition")
                                        .collect::<Vec<_>>(),
                                ),
                            ],
                        )
                        .label(label)
                    })
                    .collect(),
            ),
            What::Solar {
                tilt, direction, kwp, ..
            } => (
                "Forecast.Solar".to_owned(),
                "Solar production forecast",
                "solar_forecast",
                format!("{kwp} kWp facing {direction}°, tilted {tilt}°: estimate from Forecast.Solar."),
                solar::parts()
                    .into_iter()
                    .map(|(id, label, values)| {
                        Part::new(
                            id,
                            vec![PartCapability::new(solar::CAPABILITY).with_values(values)],
                        )
                        .label(label)
                    })
                    .collect(),
            ),
            What::Carbon { zone, .. } => (
                "Electricity Maps".to_owned(),
                "Grid carbon intensity",
                "power_grid",
                format!(
                    "The electricity grid's zone {zone}: its carbon intensity and its fossil-free and renewable shares, data from Electricity Maps."
                ),
                vec![Part::new(
                    "main",
                    vec![
                        PartCapability::new(carbon::CAPABILITY),
                        PartCapability::new(carbon::MIX).with_values(&["fossil_free", "renewable"]),
                    ],
                )],
            ),
            w @ (What::Prices { .. }
            | What::Calendar { .. }
            | What::GoogleCalendar { .. }
            | What::WebValue { .. }) => services::device_of(w),
            w @ What::Ai { .. } => ai::device_of(w),
            What::Voice { voice, name, .. } => {
                // The chosen voice by its name now, among the account's.
                let now_named = self
                    .live
                    .get(&s.id)
                    .and_then(|l| l.cached.voices.as_ref())
                    .and_then(|vs| vs.iter().find(|v| &v.id == voice))
                    .map_or_else(|| name.clone(), |v| v.name.clone());
                self.voice_device(&s.id, &now_named)
            }
        };
        Device::new(
            s.id.clone(),
            vec![Identifier::new("vendor", format!("online:{}", s.id))],
            self.live
                .get(&s.id)
                .and_then(|l| l.availability)
                .unwrap_or(Availability::Unknown),
            parts,
        )
        .maker(maker)
        .model(model)
        .kind(kind)
        .local(services::at_home(&s.what))
        .service(true)
        .suggested_name(self.names.get(&s.id).cloned())
        .description(description)
    }

    fn announce(&self, s: &Service) {
        self.notifier.device(self.device(s));
    }

    /// Sends every value of a service as it is now, and works out when
    /// they move on next.
    fn publish(&mut self, id: &str) {
        self.publish_parts(id, prices::Parts::All);
    }

    /// Sends a service's values as they are now; of prices, `which` parts'
    /// (the others' are as they were).
    fn publish_parts(&mut self, id: &str, which: prices::Parts) {
        let Some(s) = self.service(id).cloned() else {
            return;
        };
        let now = now_ms();
        let tz = self.zones.get(id).cloned().unwrap_or_else(TimeZone::utc);
        let Some(l) = self.live.get_mut(id) else { return };
        let fresh_for = services::stale_after(&s.what, STALE_AFTER);
        let quality = if l.last_ok.is_some_and(|t| now - t <= fresh_for) {
            Quality::Fresh
        } else {
            Quality::Stale
        };
        let mut readings = Vec::new();
        let (covers, change) = match &s.what {
            What::Weather {
                latitude, longitude, ..
            } => {
                if l.cached.weather.is_empty() {
                    (false, None)
                } else {
                    let at = met::At {
                        now,
                        tz: &tz,
                        latitude: *latitude,
                        longitude: *longitude,
                    };
                    for (part, value, data) in met::values(&l.cached.weather, &at) {
                        readings.push(reading(id, &part, met::CAPABILITY, value, data, quality));
                    }
                    (
                        met::covers(&l.cached.weather, now),
                        Some(met::next_change(now, &tz)),
                    )
                }
            }
            What::Solar { .. } => match &l.cached.solar {
                Some(f) => {
                    for (part, value, data) in solar::values(f, now) {
                        readings.push(reading(id, &part, solar::CAPABILITY, value, data, quality));
                    }
                    (solar::covers(f, now), Some(solar::next_change(f, now)))
                }
                None => (false, None),
            },
            What::Carbon { .. } => match &l.cached.carbon {
                Some(c) => {
                    readings.push(reading(
                        id,
                        "main",
                        carbon::CAPABILITY,
                        "intensity",
                        Some(Data::Number(c.intensity.round())),
                        quality,
                    ));
                    // The shares, as fresh as their own answer; none while
                    // the key does not include the breakdown.
                    let mix = l.cached.mix.as_ref();
                    let mix_quality = if mix.is_some_and(|m| now - m.taken <= STALE_AFTER) {
                        Quality::Fresh
                    } else {
                        Quality::Stale
                    };
                    for (value, share) in [
                        ("fossil_free", mix.and_then(|m| m.fossil_free)),
                        ("renewable", mix.and_then(|m| m.renewable)),
                    ] {
                        readings.push(reading(
                            id,
                            "main",
                            carbon::MIX,
                            value,
                            share.map(Data::Number),
                            mix_quality,
                        ));
                    }
                    (true, None)
                }
                None => (false, None),
            },
            w @ (What::Prices { .. }
            | What::Calendar { .. }
            | What::GoogleCalendar { .. }
            | What::WebValue { .. }) => {
                let v = services::values_of(w, l, now, &self.rates, which);
                let cause = l.cause.take();
                for (part, cap, value, data) in v.readings {
                    readings.push(reading(id, &part, cap, value, data, quality).cause(cause.clone()));
                }
                for (part, cap, value, data, own) in v.own {
                    readings.push(reading(id, &part, cap, value, data, own).cause(cause.clone()));
                }
                (v.covers, v.change)
            }
            w @ What::Ai { .. } => {
                let cause = l.cause.take();
                let (r, midnight) = ai::readings(id, w, &mut l.cached, now, cause.as_ref());
                readings = r;
                (true, Some(midnight))
            }
            // The voice it speaks in, by the name the account gives it now.
            What::Voice { voice, name, .. } => {
                let now_named = l
                    .cached
                    .voices
                    .as_ref()
                    .and_then(|vs| vs.iter().find(|v| &v.id == voice))
                    .map_or_else(|| name.clone(), |v| v.name.clone());
                readings.push(reading(
                    id,
                    "main",
                    voice::CAPABILITY,
                    "voice",
                    Some(Data::Text(now_named)),
                    quality,
                ));
                (true, None)
            }
        };
        l.change = change;
        let availability = if covers {
            Availability::Online
        } else if l.last_ok.is_some() || l.failures > 0 {
            Availability::Offline
        } else {
            Availability::Unknown
        };
        let changed = l.availability != Some(availability);
        l.availability = Some(availability);
        if changed && availability == Availability::Online {
            self.notifier.availability(id, availability);
        }
        if covers {
            for r in readings {
                self.notifier.reading(r);
            }
        }
        if changed && availability != Availability::Online {
            self.notifier.availability(id, availability);
        }
    }

    // ------------------------------------------------------------ health

    fn report_health(&mut self) {
        let mut problems = Vec::new();
        for b in [&self.broken, &self.radio_broken].into_iter().flatten() {
            problems.push(format!("{b}; fix or remove the file, then restart the module."));
        }
        problems.extend(self.mcp.problems());
        let today = rates::day_of(now_ms());
        for s in &self.store.services {
            if let Some(p) = self.live.get(&s.id).and_then(|l| l.problem.as_ref()) {
                problems.push(format!("{} ({}): {p}", kind_name(&s.what), s.id));
            }
            if let Some(p) = self.live.get(&s.id).and_then(|l| l.side.problem.as_ref()) {
                problems.push(format!("{} ({}): {p}", kind_name(&s.what), s.id));
            }
            // Without a rate, the prices of a bill in another currency are not known.
            if let What::Prices { currency, .. } = &s.what
                && services::needs_rates(&s.what)
                && rates::rate_for(&self.rates, currency, &today).is_none()
            {
                problems.push(format!(
                    "{} ({}): No exchange rate for {currency} yet; the European Central Bank's rates are read every working day after 16:30 Central European time.",
                    kind_name(&s.what),
                    s.id
                ));
            }
        }
        if let Some(p) = self.rates_problem.as_ref().filter(|_| self.needs_rates()) {
            problems.push(format!("The European Central Bank's rates: {p}"));
        }
        let h = if problems.is_empty() {
            let services = match self.store.services.len() {
                0 => None,
                1 => Some("1 service, up to date.".to_owned()),
                n => Some(format!("{n} services, up to date.")),
            };
            let stations = match self.radio.stations.len() {
                0 => None,
                1 => Some("1 radio station.".to_owned()),
                n => Some(format!("{n} radio stations.")),
            };
            let detail = [services, stations]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            Health::ok().detail(if detail.is_empty() {
                "No service added yet.".into()
            } else {
                detail
            })
        } else {
            Health::new(HealthState::Degraded).detail(problems.join(" "))
        };
        if self.health.as_ref() != Some(&h) {
            self.notifier.health(h.clone());
            self.health = Some(h);
        }
    }

    // ------------------------------------------------------------ the loop

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>, mut done: mpsc::Receiver<Done>) {
        let Some(mut mcp) = self.mcp.rx.take() else { return };
        loop {
            let wake = self.next_wake();
            let sleep = wake.map(|w| (w - now_ms()).clamp(0, LONGEST_SLEEP) as u64);
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(d) = done.recv() => self.on_done(d),
                Some(e) = mcp.recv() => self.on_mcp(e),
                _ = tokio::time::sleep(Duration::from_millis(sleep.unwrap_or(0))), if sleep.is_some() => self.tick(),
            }
        }
        tracing::info!("stopped");
    }

    fn next_wake(&self) -> Option<i64> {
        self.live
            .values()
            .flat_map(|l| {
                [
                    l.next.filter(|_| !l.asking),
                    l.change,
                    l.side.next.filter(|_| !l.side.asking),
                ]
            })
            .chain([self.rates_next.filter(|_| !self.rates_asking)])
            .flatten()
            .chain(self.waiting.iter().map(|w| w.deadline))
            .min()
    }

    fn tick(&mut self) {
        let now = now_ms();
        if !self.rates_asking && self.rates_next.is_some_and(|t| t <= now) {
            self.ask_rates();
        }
        self.forecasts_late(now);
        let ids: Vec<String> = self.live.keys().cloned().collect();
        for id in ids {
            let Some(l) = self.live.get(&id) else { continue };
            if l.change.is_some_and(|t| t <= now) {
                // Prices' now moves at each quarter hour, the hours ahead
                // at the full hour.
                self.publish_parts(&id, prices::moving(l.change, now));
            }
            let Some(l) = self.live.get(&id) else { continue };
            if !l.asking && l.next.is_some_and(|t| t <= now) {
                self.ask(&id);
            }
            let Some(l) = self.live.get(&id) else { continue };
            if !l.side.asking && l.side.next.is_some_and(|t| t <= now) {
                self.ask_side(&id);
            }
        }
    }

    fn ask(&mut self, id: &str) {
        let Some(s) = self.service(id).cloned() else {
            return;
        };
        if matches!(s.what, What::Prices { .. } | What::WebValue { .. }) {
            match services::request_for(&s.what, &self.urls.prices, now_ms()) {
                Ok(req) => self.send_refresh(id, req),
                Err(e) => self.failed(id, e),
            }
            return;
        }
        if let What::Voice { key, .. } = &s.what {
            let req = voice::voices_request(&self.urls.voice, &key.0, http::TIMEOUT);
            return self.send_refresh(id, req);
        }
        if let What::Weather {
            latitude,
            longitude,
            owm: Some(o),
            ..
        } = &s.what
        {
            let req = owm::request(
                &self.urls.openweather,
                *latitude,
                *longitude,
                &o.key.0,
                o.one_call,
            );
            return self.send_refresh(id, req);
        }
        let Some(l) = self.live.get_mut(id) else { return };
        let get = match &s.what {
            What::Weather {
                latitude, longitude, ..
            } => {
                let mut headers = Vec::new();
                if !l.cached.weather.is_empty()
                    && let Some(lm) = &l.cached.last_modified
                {
                    headers.push(("if-modified-since", lm.clone()));
                }
                let mut get = http::Get::new(
                    format!(
                        "{}/weatherapi/locationforecast/2.0/compact?lat={latitude:.3}&lon={longitude:.3}",
                        self.urls.met
                    ),
                    met::BODY_LIMIT,
                );
                get.headers = headers;
                get
            }
            What::Solar {
                latitude,
                longitude,
                tilt,
                direction,
                kwp,
            } => http::Get::new(
                format!(
                    "{}{}",
                    self.urls.solar,
                    solar::path(*latitude, *longitude, *tilt, *direction, *kwp)
                ),
                solar::BODY_LIMIT,
            ),
            What::Carbon { zone, key } => {
                let mut get = http::Get::new(
                    format!("{}{}", self.urls.carbon, carbon::path_for_zone(zone)),
                    carbon::BODY_LIMIT,
                );
                get.headers = vec![(carbon::KEY_HEADER, key.0.clone())];
                get
            }
            What::Prices { .. }
            | What::Calendar { .. }
            | What::GoogleCalendar { .. }
            | What::WebValue { .. }
            | What::Ai { .. }
            | What::Voice { .. } => {
                return;
            }
        };
        self.send_refresh(id, http::Request::from(&get));
    }

    // ------------------------------------------------------------ the request beside

    /// Asks a service's request beside its own: the power breakdown with
    /// the intensity's key and header, or the renewable share of the price
    /// zone's country.
    fn ask_side(&mut self, id: &str) {
        let Some(s) = self.service(id).cloned() else {
            return;
        };
        let req = match &s.what {
            What::Carbon { zone, key } => {
                let mut get = http::Get::new(
                    format!("{}{}", self.urls.carbon, carbon::breakdown_path(zone)),
                    carbon::BODY_LIMIT,
                );
                get.headers = vec![(carbon::KEY_HEADER, key.0.clone())];
                http::Request::from(&get)
            }
            What::Prices { zone, .. } => http::Request::from(&http::Get::new(
                format!(
                    "{}{}",
                    self.urls.prices,
                    renewable::path(&renewable::country(zone))
                ),
                renewable::BODY_LIMIT,
            )),
            _ => {
                if let Some(l) = self.live.get_mut(id) {
                    l.side.next = None;
                }
                return;
            }
        };
        let sent = self
            .jobs
            .try_send(Job {
                purpose: Purpose::Side(id.to_owned()),
                req,
            })
            .is_ok();
        if let Some(l) = self.live.get_mut(id) {
            if sent {
                l.side.asking = true;
                l.side.next = None;
            } else {
                l.side.next = Some(now_ms() + MINUTE);
            }
        }
    }

    /// The answer beside a service's own: kept, or its own problem said;
    /// the service's values, requests and availability stay as they are.
    /// Its answer is written to `cache.json` with the file's next write.
    fn on_side(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let Some(s) = self.service(id).cloned() else {
            return;
        };
        let Some(l) = self.live.get_mut(id) else { return };
        l.side.asking = false;
        match &s.what {
            What::Carbon { .. } => {
                let retry = result
                    .as_ref()
                    .ok()
                    .and_then(|r| r.retry_after_ms(now))
                    .map(|w| w.clamp(MINUTE, MAX_FRESH));
                let answer = result
                    .as_ref()
                    .map(|r| (r.status, r.body.as_slice()))
                    .map_err(Clone::clone);
                match carbon::mix_outcome(answer, now, REFUSED, retry) {
                    carbon::MixOutcome::Got(m) => {
                        l.cached.mix = Some(m);
                        l.side.failures = 0;
                        l.side.problem = None;
                    }
                    carbon::MixOutcome::Dropped(why, wait) => {
                        l.cached.mix = None;
                        l.side.failures += 1;
                        l.side.held = Some(now + wait);
                        tracing::warn!("{id}: {why}; again after {}", when_text(now + wait));
                        l.side.problem = Some(format!(
                            "{why}; asked again with the first intensity after {}.",
                            when_text(now + wait)
                        ));
                    }
                    carbon::MixOutcome::Kept(why, wait) => {
                        l.side.failures += 1;
                        l.side.held = wait.map(|w| now + w);
                        tracing::warn!("{id}: {why}");
                        l.side.problem = Some(match wait {
                            Some(w) => format!(
                                "{why}; asked again with the first intensity after {}.",
                                when_text(now + w)
                            ),
                            None => format!("{why}; asked again with the next intensity."),
                        });
                    }
                }
                self.publish(id);
            }
            What::Prices { .. } => {
                let (outcome, drop) = services::share_outcome(result, now);
                match outcome {
                    services::Outcome::Ok(series) => {
                        // A best guess keeps the shares Energy-Charts had
                        // measured or forecast before.
                        l.cached.renewable = Some(renewable::merge(l.cached.renewable.take(), series));
                        l.side.failures = 0;
                        l.side.problem = None;
                        l.side.next = Some(now + EVERY);
                    }
                    services::Outcome::Failed(e) => {
                        let pause = RETRY_MIN[l.side.failures.min(RETRY_MIN.len() - 1)] * MINUTE;
                        l.side.failures += 1;
                        l.side.next = Some(now + pause);
                        tracing::warn!(
                            "{id}: the renewable share: {e}; again at {}",
                            when_text(now + pause)
                        );
                        l.side.problem = Some(format!(
                            "The renewable share: {e}; tried again at {}.",
                            when_text(now + pause)
                        ));
                    }
                    services::Outcome::HeldOff(e, wait) => {
                        if drop {
                            l.cached.renewable = None;
                        }
                        l.side.failures += 1;
                        l.side.next = Some(now + wait);
                        tracing::warn!(
                            "{id}: the renewable share: {e}; again at {}",
                            when_text(now + wait)
                        );
                        l.side.problem = Some(format!(
                            "The renewable share: {e}; asked again at {}.",
                            when_text(now + wait)
                        ));
                    }
                }
                // Only now has the share; the hours ahead too if a full
                // hour came since they were sent.
                let which = prices::moving(l.change, now);
                self.publish_parts(id, which);
            }
            _ => {}
        }
        self.report_health();
    }

    // ------------------------------------------------------------ exchange rates

    /// Whether a price service converts with the European Central Bank's rates.
    fn needs_rates(&self) -> bool {
        self.store.services.iter().any(|s| services::needs_rates(&s.what))
    }

    /// Reads the European Central Bank's rates, when a price service needs them.
    fn ask_rates(&mut self) {
        if !self.needs_rates() {
            self.rates_next = None;
            return;
        }
        let job = Job {
            purpose: Purpose::Rates,
            req: http::Request::from(&http::Get::new(
                format!("{}{}", self.urls.ecb, rates::PATH),
                rates::BODY_LIMIT,
            )),
        };
        if self.jobs.try_send(job).is_ok() {
            self.rates_asking = true;
        } else {
            self.rates_next = Some(now_ms() + MINUTE);
        }
    }

    /// A price service in another currency was added: the rates are read
    /// now when none are kept for it.
    fn want_rates(&mut self, currency: &str) {
        let held = self.rates.iter().any(|d| d.rates.contains_key(currency));
        if !held {
            self.rates_next = Some(now_ms());
        } else if self.rates_next.is_none() {
            let newest = self.rates.last().map(|d| d.day.clone());
            self.rates_next = Some(rates::next_ask(now_ms(), newest.as_deref()));
        }
    }

    /// The European Central Bank's answer: the day's rates kept, and the
    /// prices in other currencies sent again at them.
    fn on_rates(&mut self, result: Result<http::Response, String>) {
        self.rates_asking = false;
        let now = now_ms();
        let got = match result {
            Err(e) => Err(format!("the European Central Bank cannot be reached: {e}")),
            Ok(r) if r.status == 200 => {
                rates::parse(&r.body).map_err(|e| format!("the European Central Bank's answer: {e}"))
            }
            Ok(r) => Err(format!("the European Central Bank answered HTTP {}", r.status)),
        };
        match got {
            Ok(day) => {
                self.rates_failures = 0;
                self.rates_problem = None;
                self.rates = rates::merge(&self.rates, day);
                let newest = self.rates.last().map(|d| d.day.clone());
                self.rates_next = Some(rates::next_ask(now, newest.as_deref()));
                self.save_cache();
                let ids: Vec<String> = self
                    .store
                    .services
                    .iter()
                    .filter(|s| services::needs_rates(&s.what))
                    .map(|s| s.id.clone())
                    .collect();
                for id in ids {
                    self.publish(&id);
                }
            }
            Err(e) => {
                let pause = RETRY_MIN[self.rates_failures.min(RETRY_MIN.len() - 1)] * MINUTE;
                self.rates_failures += 1;
                self.rates_next = Some(now + pause);
                tracing::warn!("{e}; again at {}", when_text(now + pause));
                self.rates_problem = Some(format!("{e}; tried again at {}.", when_text(now + pause)));
            }
        }
        self.report_health();
    }

    /// Hands a service's regular request to the request task, or tries
    /// again in a minute when its queue is full.
    fn send_refresh(&mut self, id: &str, req: http::Request) {
        let job = Job {
            purpose: Purpose::Refresh(id.to_owned()),
            req,
        };
        let sent = self.jobs.try_send(job).is_ok();
        if let Some(l) = self.live.get_mut(id) {
            if sent {
                l.asking = true;
            } else {
                l.next = Some(now_ms() + MINUTE);
            }
        }
    }

    fn on_done(&mut self, d: Done) {
        match d.purpose {
            Purpose::Refresh(id) => {
                if let Some(l) = self.live.get_mut(&id) {
                    l.asking = false;
                }
                let Some(s) = self.service(&id).cloned() else {
                    return;
                };
                match &s.what {
                    What::Weather { owm: Some(o), .. } => self.on_openweather(&id, o.one_call, d.result),
                    What::Weather { .. } => self.on_weather(&id, d.result),
                    What::Solar { .. } => self.on_solar(&id, d.result),
                    What::Carbon { .. } => self.on_carbon(&id, d.result),
                    What::Prices { .. } => self.on_prices(&id, d.result),
                    What::Calendar { .. } | What::GoogleCalendar { .. } => {}
                    What::WebValue { .. } => self.on_web(&id, d.result, None),
                    What::Ai { .. } => {}
                    What::Voice { .. } => self.on_voices(&id, d.result),
                }
                self.report_health();
            }
            Purpose::Side(id) => self.on_side(&id, d.result),
            Purpose::VoiceSetup(flow) => self.on_voice_setup(&flow, d.result),
            Purpose::Speak {
                op,
                clip,
                chars,
                voice,
                cause,
            } => self.on_speak(&op, &clip, chars, &voice, cause, d.result),
            Purpose::CarbonSetup(flow) => self.on_carbon_setup(&flow, d.result),
            Purpose::RadioSearch(flow) => self.on_radio_search(&flow, d.result),
            Purpose::Tune { op, part, cause } => {
                self.on_tune(&op, &part, cause, d.result);
                self.report_health();
            }
            Purpose::Check(flow) => self.on_check(&flow, d.result),
            Purpose::Rates => self.on_rates(d.result),
            Purpose::Fetch { id, op, cause } => {
                self.on_web(&id, d.result, Some((op, cause)));
                self.report_health();
            }
            Purpose::AiCheck(flow) => self.on_ai_check(&flow, d.result),
            Purpose::Ask { id, op, cause, asked } => self.on_ask(&id, &op, cause, asked, d.result),
            Purpose::Forecast { key, .. } => self.on_forecast(key, d.result),
        }
    }

    /// A request that failed: tried again after a growing pause.
    fn failed(&mut self, id: &str, problem: String) {
        let now = now_ms();
        if let Some(l) = self.live.get_mut(id) {
            let pause = RETRY_MIN[l.failures.min(RETRY_MIN.len() - 1)] * MINUTE;
            l.failures += 1;
            l.next = Some(now + pause);
            tracing::warn!("{id}: {problem}; again at {}", when_text(now + pause));
            l.problem = Some(format!("{problem}; tried again at {}.", when_text(now + pause)));
        }
        self.publish(id);
    }

    /// A request the service refused, or asked to be left alone for a time.
    fn held_off(&mut self, id: &str, problem: String, for_ms: i64) {
        let now = now_ms();
        if let Some(l) = self.live.get_mut(id) {
            l.failures += 1;
            l.next = Some(now + for_ms);
            tracing::warn!("{id}: {problem}; again at {}", when_text(now + for_ms));
            l.problem = Some(format!("{problem}; asked again at {}.", when_text(now + for_ms)));
        }
        self.publish(id);
    }

    fn succeeded(&mut self, id: &str, next: i64) {
        let now = now_ms();
        if let Some(l) = self.live.get_mut(id) {
            l.failures = 0;
            l.problem = None;
            l.last_ok = Some(now);
            l.next = Some(next);
            l.cached.fetched = now;
        }
        self.save_cache();
        self.publish(id);
    }

    /// OpenWeather's answer: read every 30 minutes; a refused key is held
    /// off six hours.
    fn on_openweather(&mut self, id: &str, one_call: bool, result: Result<http::Response, String>) {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.failed(id, format!("OpenWeather cannot be reached: {e}")),
        };
        let said = || owm::said(&r.body).map(|s| format!(": {s}")).unwrap_or_default();
        match r.status {
            200 => {
                let tz = self.zones.get(id).cloned().unwrap_or_else(TimeZone::utc);
                let points = match owm::parse(&r.body, one_call, &tz, now) {
                    Ok(p) => p,
                    Err(e) => return self.failed(id, format!("OpenWeather: {e}")),
                };
                let today = tz.at_day_time(tz.local_day(now), 0);
                let Some(l) = self.live.get_mut(id) else { return };
                l.cached.weather = met::merge(&l.cached.weather, points, today);
                l.cached.fresh_until = Some(now + owm::EVERY);
                self.succeeded(id, now + owm::EVERY);
            }
            401 => self.held_off(
                id,
                format!("OpenWeather refused the key (401){}; remove the forecast and add it again with a key that has this plan", said()),
                REFUSED,
            ),
            429 => self.held_off(
                id,
                format!("OpenWeather asks for fewer requests (429){}", said()),
                r.retry_after_ms(now).unwrap_or(HOUR).clamp(MINUTE, MAX_FRESH),
            ),
            s => self.failed(id, format!("OpenWeather answered HTTP {s}{}", said())),
        }
    }

    fn on_weather(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.failed(id, format!("MET Norway cannot be reached: {e}")),
        };
        let fresh = r
            .fresh_for_ms(now)
            .map(|f| if f <= 0 { MIN_FRESH } else { f.min(MAX_FRESH) })
            .unwrap_or(DEFAULT_FRESH);
        match r.status {
            200 | 203 => {
                let points = match met::parse(&r.body) {
                    Ok(p) => p,
                    Err(e) => return self.failed(id, format!("MET Norway: {e}")),
                };
                let tz = self.zones.get(id).cloned().unwrap_or_else(TimeZone::utc);
                let today = tz.at_day_time(tz.local_day(now), 0);
                let Some(l) = self.live.get_mut(id) else { return };
                if r.status == 203 && !l.said_deprecated {
                    l.said_deprecated = true;
                    tracing::warn!("MET Norway says this version of Locationforecast is deprecated (203)");
                }
                l.cached.weather = met::merge(&l.cached.weather, points, today);
                l.cached.last_modified = r.header("last-modified").map(str::to_owned);
                l.cached.fresh_until = Some(now + fresh);
                self.succeeded(id, now + fresh);
            }
            304 => {
                if let Some(l) = self.live.get_mut(id) {
                    l.cached.fresh_until = Some(now + fresh);
                    if let Some(lm) = r.header("last-modified") {
                        l.cached.last_modified = Some(lm.to_owned());
                    }
                }
                self.succeeded(id, now + fresh);
            }
            429 => self.held_off(
                id,
                "MET Norway asks for fewer requests (429)".into(),
                r.retry_after_ms(now).unwrap_or(HOUR).clamp(MINUTE, MAX_FRESH),
            ),
            403 => self.held_off(id, "MET Norway refused the request (403)".into(), REFUSED),
            s => self.failed(id, format!("MET Norway answered HTTP {s}")),
        }
    }

    fn on_solar(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.failed(id, format!("Forecast.Solar cannot be reached: {e}")),
        };
        match r.status {
            200 => match solar::parse(&r.body) {
                Ok(f) => {
                    if let Some(l) = self.live.get_mut(id) {
                        l.cached.solar = Some(f);
                    }
                    // When the address's requests for the hour are used up,
                    // every array waits for the next hour.
                    if r.header("x-ratelimit-remaining").is_some_and(|v| v.trim() == "0") {
                        let arrays: Vec<String> = self
                            .store
                            .services
                            .iter()
                            .filter(|s| matches!(s.what, What::Solar { .. }))
                            .map(|s| s.id.clone())
                            .collect();
                        for a in arrays {
                            if let Some(l) = self.live.get_mut(&a) {
                                l.next = l.next.map(|t| t.max(now + EVERY));
                            }
                        }
                    }
                    self.succeeded(id, now + EVERY);
                }
                Err(e) => self.failed(id, format!("Forecast.Solar: {e}")),
            },
            429 => self.held_off(
                id,
                "Forecast.Solar's requests for this address are used up for the hour (429)".into(),
                r.retry_after_ms(now).unwrap_or(EVERY).clamp(MINUTE, MAX_FRESH),
            ),
            400 | 404 | 422 => {
                let why = solar::message(&r.body).unwrap_or_else(|| format!("HTTP {}", r.status));
                self.held_off(id, format!("Forecast.Solar refused the request: {why}"), REFUSED)
            }
            s => self.failed(id, format!("Forecast.Solar answered HTTP {s}")),
        }
    }

    fn on_carbon(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.failed(id, format!("Electricity Maps cannot be reached: {e}")),
        };
        match r.status {
            200 => match carbon::parse(&r.body) {
                Ok(c) => {
                    if let Some(l) = self.live.get_mut(id) {
                        l.cached.carbon = Some(c);
                        // The power breakdown is asked beside it, unless it
                        // is held off.
                        if !l.side.asking && l.side.held.is_none_or(|t| t <= now) {
                            l.side.held = None;
                            l.side.next = Some(now);
                        }
                    }
                    self.succeeded(id, now + EVERY);
                }
                Err(e) => self.failed(id, format!("Electricity Maps: {e}")),
            },
            401 | 403 => {
                // The key's line says it all: no second one about the
                // breakdown, which is not asked while the intensity is not.
                if let Some(l) = self.live.get_mut(id) {
                    l.side.problem = None;
                }
                self.held_off(
                    id,
                    format!(
                        "Electricity Maps refused the key (HTTP {}): remove this device and add it again with a valid key",
                        r.status
                    ),
                    REFUSED,
                )
            }
            429 => self.held_off(
                id,
                "Electricity Maps asks for fewer requests (429)".into(),
                r.retry_after_ms(now).unwrap_or(EVERY).clamp(MINUTE, MAX_FRESH),
            ),
            400 | 404 => self.held_off(
                id,
                "Electricity Maps has no figures for this zone".into(),
                REFUSED,
            ),
            s => self.failed(id, format!("Electricity Maps answered HTTP {s}")),
        }
    }

    // ------------------------------------------------------------ the weather at an event's place

    /// `weather.forecast`: from the point's steps while MET's answer holds,
    /// else MET is asked in the queue's turn; refused while the home has no
    /// forecast from MET Norway (OpenWeatherMap is never asked: it spends
    /// the person's own quota).
    fn forecast(&mut self, params: WeatherForecastParams, reply: homesm_modkit::Reply<WeatherForecast>) {
        let met = self
            .store
            .services
            .iter()
            .any(|s| matches!(s.what, What::Weather { owm: None, .. }));
        if !met {
            self.forecasts.clear();
            return Request::WeatherForecast { params, reply }.refuse();
        }
        let (from, to) = match params.span() {
            Ok(s) => s,
            Err(e) => {
                let _ = reply.send(Err(RpcError::new(code::INVALID_PARAMS, e)));
                return;
            }
        };
        let key = forecast::Key::of(params.latitude, params.longitude);
        let now = now_ms();
        if let Some(e) = self.forecasts.get(key)
            && e.fresh_until > now
        {
            let _ = reply.send(Ok(forecast::answer(&e.steps, from, to)));
            return;
        }
        if self.forecast_held.is_some_and(|t| t > now) {
            let _ = reply.send(Err(RpcError::new(
                code::NOT_READY,
                "MET Norway asked for fewer requests; try again later",
            )));
            return;
        }
        if self.waiting.len() >= forecast::MAX_WAITING {
            let _ = reply.send(Err(RpcError::new(code::BUSY, "too many forecasts are waiting")));
            return;
        }
        if !self.asking.contains(&key) {
            let mut get = http::Get::new(
                format!(
                    "{}/weatherapi/locationforecast/2.0/compact?{}",
                    self.urls.met,
                    key.query()
                ),
                met::BODY_LIMIT,
            );
            if let Some(lm) = self.forecasts.get(key).and_then(|e| e.last_modified.clone()) {
                get.headers.push(("if-modified-since", lm));
            }
            let fetch = Duration::from_millis(forecast::FETCH_MS.unsigned_abs());
            get.timeout = fetch;
            let job = Job {
                purpose: Purpose::Forecast {
                    key,
                    by: Instant::now() + fetch,
                },
                req: http::Request::from(&get),
            };
            if self.jobs.try_send(job).is_err() {
                let _ = reply.send(Err(RpcError::new(
                    code::BUSY,
                    "the module's requests are queued full",
                )));
                return;
            }
            self.asking.insert(key);
        }
        self.waiting.push(Waiting {
            key,
            from,
            to,
            deadline: now + forecast::FETCH_MS,
            reply,
        });
    }

    /// MET's answer for a point: kept, and given to every request waiting
    /// for it.
    fn on_forecast(&mut self, key: forecast::Key, result: Result<http::Response, String>) {
        self.asking.remove(&key);
        let now = now_ms();
        let got: Result<(), String> = match result {
            Err(e) => Err(format!("MET Norway cannot be reached: {e}")),
            Ok(r) => {
                let fresh = r
                    .fresh_for_ms(now)
                    .map(|f| if f <= 0 { MIN_FRESH } else { f.min(MAX_FRESH) })
                    .unwrap_or(DEFAULT_FRESH);
                match r.status {
                    200 | 203 => met::parse(&r.body).map(|points| {
                        let steps = forecast::steps(&points, now + forecast::AHEAD);
                        let lm = r.header("last-modified").map(str::to_owned);
                        self.forecasts
                            .put(key, forecast::Entry::new(steps, now + fresh, lm));
                    }),
                    304 => match self.forecasts.get(key) {
                        Some(e) => {
                            e.fresh_until = now + fresh;
                            e.steps.retain(|s| s.ends > now);
                            if let Some(lm) = r.header("last-modified") {
                                e.last_modified = Some(lm.to_owned());
                            }
                            Ok(())
                        }
                        None => Err("MET Norway answered 304 for a point not kept".into()),
                    },
                    429 => {
                        let wait = r.retry_after_ms(now).unwrap_or(HOUR).clamp(MINUTE, MAX_FRESH);
                        self.forecast_held = Some(now + wait);
                        Err("MET Norway asks for fewer requests (429)".into())
                    }
                    403 => {
                        self.forecast_held = Some(now + REFUSED);
                        Err("MET Norway refused the request (403)".into())
                    }
                    s => Err(format!("MET Norway answered HTTP {s}")),
                }
            }
        };
        let (mine, rest): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|w| w.key == key);
        self.waiting = rest;
        for w in mine {
            let r = match (&got, self.forecasts.get(key)) {
                (Ok(()), Some(e)) => Ok(forecast::answer(&e.steps, w.from, w.to)),
                (Err(e), _) => Err(RpcError::new(code::NOT_READY, e.clone())),
                (Ok(()), None) => Err(RpcError::new(code::NOT_READY, "no forecast for this point")),
            };
            let _ = w.reply.send(r);
        }
        if let Err(e) = got {
            tracing::warn!("the weather at a place: {e}");
        }
    }

    /// Requests whose 4 s passed before MET answered fail.
    fn forecasts_late(&mut self, now: i64) {
        if !self.waiting.iter().any(|w| w.deadline <= now) {
            return;
        }
        let (late, rest): (Vec<Waiting>, Vec<Waiting>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|w| w.deadline <= now);
        self.waiting = rest;
        for w in late {
            let _ = w.reply.send(Err(RpcError::new(
                code::NOT_READY,
                "MET Norway did not answer within 4 s",
            )));
        }
    }

    // ------------------------------------------------------------ requests from the core

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                if params.device == radio::DEVICE {
                    self.radio_command(params, reply);
                } else if self
                    .service(&params.device)
                    .is_some_and(|s| matches!(s.what, What::WebValue { .. }))
                {
                    self.web_command(params, reply);
                } else if self
                    .service(&params.device)
                    .is_some_and(|s| matches!(s.what, What::Ai { .. }))
                {
                    self.ai_command(params, reply);
                } else if self
                    .service(&params.device)
                    .is_some_and(|s| matches!(s.what, What::Voice { .. }))
                {
                    self.voice_command(params, reply);
                } else {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "online services take no commands",
                    )));
                }
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the online services module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let step = self.setup_step(params);
                let _ = reply.send(Ok(step));
                self.tick();
            }
            Request::RemoveDevice { device, reply } => {
                let r = if self.mcp.has(&device) {
                    self.mcp_remove(&device)
                } else {
                    self.remove(&device)
                };
                let _ = reply.send(r);
            }
            Request::CalendarHandover { params, reply } => {
                let _ = reply.send(Ok(self.handover(params)));
            }
            Request::WeatherForecast { params, reply } => self.forecast(params, reply),
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    /// `calendar.handover`: the calendars this module still keeps, for the
    /// core to give calsync, or, with `drop`, those it forgets for good once
    /// they are moved. A token handed over is calsync's now: forgetting it
    /// gives nothing back to Google.
    fn handover(&mut self, p: CalendarHandoverParams) -> CalendarEntries {
        if !p.drop.is_empty() {
            let before = self.store.services.len();
            self.store
                .services
                .retain(|s| !(is_calendar(&s.what) && p.drop.contains(&s.id)));
            if self.store.services.len() != before {
                self.save();
            }
            return CalendarEntries::new(Vec::new());
        }
        let entries = self
            .store
            .services
            .iter()
            .filter_map(|s| match &s.what {
                What::Calendar {
                    url,
                    time_zone,
                    every,
                    soon,
                } => Some(
                    CalendarEntry::new(s.id.clone(), "link", time_zone.clone(), *every)
                        .url(url.0.clone())
                        .soon(Some(*soon)),
                ),
                What::GoogleCalendar {
                    calendar,
                    refresh,
                    write,
                    time_zone,
                    every,
                    soon,
                } => Some(
                    CalendarEntry::new(s.id.clone(), "google", time_zone.clone(), *every)
                        .calendar(calendar.clone())
                        .refresh_token(refresh.0.clone())
                        .client_id(self.google_client.clone())
                        .write(Some(*write))
                        .soon(Some(*soon)),
                ),
                _ => None,
            })
            .take(homesm_protocol::MAX_HANDOVER)
            .collect();
        CalendarEntries::new(entries)
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if id == radio::DEVICE {
            return self.remove_radio();
        }
        if self.service(id).is_none() {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.store.services.retain(|s| s.id != id);
        self.live.remove(id);
        self.zones.remove(id);
        self.names.remove(id);
        self.ai.remove(id);
        self.save();
        self.save_cache();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    // ------------------------------------------------------------ set-up

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn count(&self, f: fn(&What) -> bool) -> usize {
        self.store.services.iter().filter(|s| f(&s.what)).count()
    }

    /// The place of a forecast added before, for the next form.
    fn known_place(&self) -> Option<String> {
        self.store.services.iter().find_map(|s| match &s.what {
            What::Weather {
                latitude, longitude, ..
            }
            | What::Solar {
                latitude, longitude, ..
            } => Some(format!("{latitude:.3}, {longitude:.3}")),
            _ => None,
        })
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let ended = |title: &str, text: String| {
            SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(title, Some(text)),
            )
        };
        if let Some(why) = &self.broken {
            return Ok(ended("The services cannot be read", why.clone()));
        }
        if p.flow == "radio" || p.flow == "radio_remove" {
            return Ok(self.radio_setup_start(&p.flow));
        }
        if p.flow == mcp_servers::FLOW {
            return Ok(self.mcp_setup_start());
        }
        let (state, full) = match p.flow.as_str() {
            "weather" => (
                FlowState::Weather,
                (self.count(|w| matches!(w, What::Weather { .. })) >= MAX_WEATHER)
                    .then(|| format!("The module keeps at most {MAX_WEATHER} weather forecasts.")),
            ),
            "openweathermap" => (
                FlowState::OpenWeather,
                (self.count(|w| matches!(w, What::Weather { .. })) >= MAX_WEATHER)
                    .then(|| format!("The module keeps at most {MAX_WEATHER} weather forecasts.")),
            ),
            "solar" => (
                FlowState::Solar,
                (self.count(|w| matches!(w, What::Solar { .. })) >= MAX_SOLAR).then(|| {
                    format!(
                        "The module keeps at most {MAX_SOLAR} solar forecasts: Forecast.Solar answers one address 12 times an hour."
                    )
                }),
            ),
            "carbon" => (
                FlowState::Carbon,
                (self.count(|w| matches!(w, What::Carbon { .. })) >= MAX_CARBON)
                    .then(|| format!("The module keeps at most {MAX_CARBON} grids.")),
            ),
            "prices" => (FlowState::Prices, self.extra_count(&FlowState::Prices)),
            "calendar" | "google_calendar" => {
                return Ok(ended(
                    "Calendars are linked in Calendars",
                    "A calendar from its link, and Google, Outlook, iCloud and other calendars, are linked with Link a calendar in the Calendar tab.".into(),
                ));
            }
            "web_value" => (FlowState::WebValue, self.extra_count(&FlowState::WebValue)),
            "ai" => (FlowState::Ai(ai::Maker::Anthropic), self.ai_count()),
            "gemini" => (FlowState::Ai(ai::Maker::Google), self.ai_count()),
            "voice" => (
                FlowState::Voice,
                (self.count(|w| matches!(w, What::Voice { .. })) >= voice::MAX_SERVICES)
                    .then(|| format!("The module keeps at most {} voices.", voice::MAX_SERVICES)),
            ),
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!(
                        "no set-up flow {other}: weather, solar, carbon, prices, radio, radio_remove, calendar, web_value, ai, voice"
                    ),
                ));
            }
        };
        if let Some(text) = full {
            return Ok(ended("No more of these", text));
        }
        let step = self.form(&state, None, &Default::default());
        let flow_id = self.open(state);
        Ok(SetupStep::new(flow_id, step))
    }

    /// The form of a flow; `values` are what the person gave, kept when the
    /// form is shown again with what was wrong.
    fn form(&self, state: &FlowState, note: Option<String>, values: &serde_json::Map<String, Value>) -> Step {
        let place = self.known_place();
        let given = |k: &str| values.get(k).filter(|v| !v.is_null()).cloned();
        let name = |default: &str, example: &str| {
            json!({"type": "string", "title": "Name", "minLength": 1, "maxLength": 60,
                   "default": given("name").unwrap_or_else(|| json!(default)), "description": example})
        };
        let mut location = json!({"type": "string", "title": "Location", "minLength": 3, "maxLength": 60,
            "description": "Latitude and longitude as a map shows them, such as 51.5169, -0.1342."});
        if let Some(v) = given("location").or_else(|| place.map(Value::from)) {
            location["default"] = v;
        }
        match state {
            FlowState::Prices | FlowState::WebValue => self.extra_form(state, note, values),
            FlowState::Ai(maker) | FlowState::AiAgain { maker, .. } => self.ai_form(*maker, note, values),
            FlowState::AiChecking { what, .. } => self.ai_form(ai_maker(what), note, values),
            FlowState::Voice
            | FlowState::VoiceChecking { .. }
            | FlowState::VoiceChoose { .. }
            | FlowState::VoiceAgain => self.voice_form(note, values),
            FlowState::OpenWeather => {
                let (zones, zone) =
                    zone_choices(given("time_zone").and_then(|v| v.as_str().map(str::to_owned)));
                Step::form(
                    "The weather from OpenWeatherMap",
                    Some(note.unwrap_or_else(|| {
                        "With your own key from openweathermap.org (My API keys). One Call 3.0 gives 48 hours hour by hour and 8 days, and needs OpenWeather's subscription \"One Call by Call\" (1,000 calls a day free); the free plan gives 5 days every three hours. It is read every 30 minutes and needs the internet.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "location", "time_zone", "key", "plan"],
                        "order": ["name", "location", "time_zone", "key", "plan"],
                        "properties": {
                            "name": name("Weather", "Such as Weather at home"),
                            "location": location,
                            "time_zone": {"type": "string", "title": "Time zone", "enum": zones, "default": zone,
                                          "description": "The forecast's days begin at midnight here."},
                            "key": {"type": "string", "title": "API key", "format": "password", "minLength": 16, "maxLength": 64,
                                    "description": "Kept only in this module's data folder and sent only to OpenWeather."},
                            "plan": {"type": "string", "title": "Plan", "enum": ["one_call", "free"],
                                     "default": given("plan").unwrap_or_else(|| json!("one_call")),
                                     "description": "one_call: One Call API 3.0; free: the free 5-day forecast."}
                        }
                    }),
                )
            }
            FlowState::Weather => {
                let (zones, zone) =
                    zone_choices(given("time_zone").and_then(|v| v.as_str().map(str::to_owned)));
                location["description"] = json!(
                    "Latitude and longitude as a map shows them, such as 51.5169, -0.1342. MET Norway gets them rounded to about 100 m."
                );
                Step::form(
                    "A weather forecast",
                    Some(note.unwrap_or_else(|| {
                        "The forecast comes from MET Norway, the Norwegian Meteorological Institute, for any place in the world. It needs the internet.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "location", "time_zone"],
                        "order": ["name", "location", "time_zone"],
                        "properties": {
                            "name": name("Weather", "Such as Weather at home"),
                            "location": location,
                            "time_zone": {"type": "string", "title": "Time zone", "enum": zones, "default": zone,
                                          "description": "The forecast's days begin at midnight here."}
                        }
                    }),
                )
            }
            FlowState::Solar => {
                location["description"] = json!(
                    "Latitude and longitude as a map shows them, such as 51.5169, -0.1342. Forecast.Solar gets them rounded to about 100 m."
                );
                Step::form(
                    "A solar forecast",
                    Some(note.unwrap_or_else(|| {
                        "Forecast.Solar estimates what the panels will produce today and tomorrow, from the weather forecast. For panels facing two ways, add each side on its own. It needs the internet.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "location", "tilt", "direction", "power"],
                        "order": ["name", "location", "tilt", "direction", "power"],
                        "properties": {
                            "name": name("Solar panels", "Such as Roof, south side"),
                            "location": location,
                            "tilt": {"type": "integer", "title": "Tilt", "minimum": 0, "maximum": 90,
                                     "default": given("tilt").unwrap_or(json!(30)),
                                     "description": "Degrees from flat: 0 lies flat, 90 stands upright."},
                            "direction": {"type": "integer", "title": "Facing", "minimum": 0, "maximum": 359,
                                          "default": given("direction").unwrap_or(json!(180)),
                                          "description": "The compass direction the panels face, in degrees: 90 east, 180 south, 270 west."},
                            "power": {"type": "number", "title": "Peak power in kWp", "minimum": 0.01, "maximum": 1000,
                                      "default": given("power").unwrap_or(json!(5)),
                                      "description": "From the panels' data sheet or the installer's papers."}
                        }
                    }),
                )
            }
            _ => {
                location["description"] = json!(
                    "Latitude and longitude, such as 51.5169, -0.1342. It is used once to find the grid's zone; only the zone is kept."
                );
                Step::form(
                    "The grid's carbon intensity",
                    Some(note.unwrap_or_else(|| {
                        "Electricity Maps says how much carbon dioxide the grid's electricity emits now. It needs your own API key, free for personal use from app.electricitymaps.com, and the internet.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "key", "location"],
                        "order": ["name", "key", "location"],
                        "properties": {
                            "name": name("Electricity grid", "Such as Grid"),
                            "key": {"type": "string", "title": "API key", "format": "password", "minLength": 1, "maxLength": 200,
                                    "description": "Kept only in this module's data folder and sent only to Electricity Maps."},
                            "location": location
                        }
                    }),
                )
            }
        }
    }

    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        if self.mcp.has_flow(&flow_id) {
            return self.mcp_setup_step(&flow_id, &p.input);
        }
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let state = flow.state.clone();
        let input = &p.input;
        let step = match state {
            FlowState::Weather | FlowState::OpenWeather | FlowState::Solar => {
                match self.add_forecast(&state, input) {
                    Ok(step) => {
                        self.flows.remove(&flow_id);
                        step
                    }
                    Err(note) => self.form(&state, Some(note), input),
                }
            }
            FlowState::Carbon => match self.try_key(&flow_id, input) {
                Ok(step) => step,
                Err(note) => self.form(&state, Some(note), input),
            },
            FlowState::CarbonChecking { .. } => waiting(
                "Asking Electricity Maps",
                Some("The key and the place are being tried.".into()),
            ),
            FlowState::CarbonAgain => {
                if let Some(f) = self.flows.get_mut(&flow_id) {
                    f.state = FlowState::Carbon;
                    f.at = Instant::now();
                }
                self.form(&FlowState::Carbon, None, &Default::default())
            }
            FlowState::RadioForm
            | FlowState::RadioSearching(_)
            | FlowState::RadioFound(_)
            | FlowState::RadioAgain
            | FlowState::RadioRemove => self.radio_setup_step(&flow_id, state, input),
            FlowState::Prices | FlowState::WebValue => match self.extra_try(&flow_id, &state, input) {
                Ok(step) => step,
                Err(note) => self.form(&state, Some(note), input),
            },
            FlowState::Checking { what, .. } => services::checking(&what),
            FlowState::Ai(maker) => match self.ai_try(maker, &flow_id, input) {
                Ok(step) => step,
                Err(note) => self.form(&state, Some(note), input),
            },
            FlowState::AiChecking { what, .. } => ai::checking(ai_maker(&what)),
            FlowState::AiAgain { maker, values } => {
                if let Some(f) = self.flows.get_mut(&flow_id) {
                    f.state = FlowState::Ai(maker);
                    f.at = Instant::now();
                }
                self.ai_form(maker, None, &values)
            }
            FlowState::CheckAgain { form, values } => {
                if let Some(f) = self.flows.get_mut(&flow_id) {
                    f.state = (*form).clone();
                    f.at = Instant::now();
                }
                self.form(&form, None, &values)
            }
            FlowState::Voice => match self.voice_try(&flow_id, input) {
                Ok(step) => step,
                // A key is never given back: it is typed again.
                Err(note) => {
                    let mut values = input.clone();
                    values.remove("key");
                    self.voice_form(Some(note), &values)
                }
            },
            FlowState::VoiceChecking { .. } => waiting(
                "Asking ElevenLabs",
                Some("The key is tried and the account's voices are read.".into()),
            ),
            FlowState::VoiceChoose { name, key, voices } => {
                self.voice_chosen(&flow_id, name, key, voices, input)
            }
            FlowState::VoiceAgain => {
                if let Some(f) = self.flows.get_mut(&flow_id) {
                    f.state = FlowState::Voice;
                    f.at = Instant::now();
                }
                self.voice_form(None, &Default::default())
            }
        };
        SetupStep::new(flow_id, step)
    }

    /// Adds a weather or a solar forecast from its form.
    fn add_forecast(
        &mut self,
        state: &FlowState,
        input: &serde_json::Map<String, Value>,
    ) -> Result<Step, String> {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Give it a name of up to 60 characters.".into());
        }
        let (latitude, longitude) = parse_location(&text(input, "location"))?;
        let (prefix, what) = match state {
            FlowState::Weather => {
                let zone = text(input, "time_zone");
                if TimeZone::named(&zone).is_none() {
                    return Err(format!("{zone} is not a time zone this program knows."));
                }
                (
                    "weather",
                    What::Weather {
                        latitude,
                        longitude,
                        time_zone: zone,
                        owm: None,
                    },
                )
            }
            FlowState::OpenWeather => {
                let zone = text(input, "time_zone");
                if TimeZone::named(&zone).is_none() {
                    return Err(format!("{zone} is not a time zone this program knows."));
                }
                let key = text(input, "key");
                if !(16..=64).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err("Paste the key as OpenWeather shows it: letters and digits.".into());
                }
                let one_call = match text(input, "plan").as_str() {
                    "" | "one_call" => true,
                    "free" => false,
                    _ => return Err("Choose one_call or free.".into()),
                };
                (
                    "weather",
                    What::Weather {
                        latitude,
                        longitude,
                        time_zone: zone,
                        owm: Some(store::Owm {
                            key: Key(key),
                            one_call,
                        }),
                    },
                )
            }
            _ => {
                let int = |k: &str, max: i64| {
                    input
                        .get(k)
                        .and_then(Value::as_f64)
                        .filter(|v| v.fract() == 0.0 && (0.0..=max as f64).contains(v))
                        .map(|v| v as u32)
                };
                let tilt = int("tilt", 90).ok_or("The tilt is a whole number of degrees from 0 to 90.")?;
                let direction = int("direction", 359)
                    .ok_or("The direction is a whole number of degrees from 0 to 359.")?;
                let kwp = input
                    .get("power")
                    .and_then(Value::as_f64)
                    .filter(|v| (0.01..=1000.0).contains(v))
                    .ok_or("The peak power is a number of kWp from 0.01 to 1,000.")?;
                (
                    "solar",
                    What::Solar {
                        latitude,
                        longitude,
                        tilt,
                        direction,
                        kwp,
                    },
                )
            }
        };
        let id = format!("{prefix}_{}", homesm_base::ids::random(6));
        let s = Service { id: id.clone(), what };
        self.store.services.push(s.clone());
        self.save();
        self.names.insert(id.clone(), name.clone());
        self.add_live(&s, Cached::default(), now_ms());
        self.announce(&s);
        self.report_health();
        tracing::info!("added {id}");
        Ok(match state {
            FlowState::OpenWeather => Step::done(
                format!("{name} added"),
                Some(format!(
                    "The forecast for {latitude:.3}, {longitude:.3} comes from OpenWeather and arrives in a moment; a key it refuses shows in the module's health. Weather data provided by OpenWeather."
                )),
            ),
            FlowState::Weather => Step::done(
                format!("{name} added"),
                Some(format!(
                    "The forecast for {latitude:.3}, {longitude:.3} comes from MET Norway and arrives in a moment. Data: MET Norway, CC BY 4.0."
                )),
            ),
            _ => Step::done(
                format!("{name} added"),
                Some("The estimate comes from Forecast.Solar and arrives in a moment; it is renewed every hour.".into()),
            ),
        })
    }

    /// Tries a carbon key: the first request finds the zone.
    fn try_key(&mut self, flow_id: &str, input: &serde_json::Map<String, Value>) -> Result<Step, String> {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Give it a name of up to 60 characters.".into());
        }
        let key = text(input, "key");
        if key.is_empty() || key.len() > 200 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Paste the API key as Electricity Maps shows it, without spaces.".into());
        }
        let (latitude, longitude) = parse_location(&text(input, "location"))?;
        let job = Job {
            purpose: Purpose::CarbonSetup(flow_id.to_owned()),
            req: {
                let mut get = http::Get::new(
                    format!(
                        "{}{}",
                        self.urls.carbon,
                        carbon::path_for_place(latitude, longitude)
                    ),
                    carbon::BODY_LIMIT,
                );
                get.headers = vec![(carbon::KEY_HEADER, key.clone())];
                http::Request::from(&get)
            },
        };
        if self.jobs.try_send(job).is_err() {
            return Err("The module is busy with other requests; try again in a minute.".into());
        }
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = FlowState::CarbonChecking { name, key: Key(key) };
            f.at = Instant::now();
        }
        Ok(waiting(
            "Asking Electricity Maps",
            Some("The key and the place are being tried.".into()),
        ))
    }

    fn on_carbon_setup(&mut self, flow_id: &str, result: Result<http::Response, String>) {
        let Some(FlowState::CarbonChecking { name, key }) = self.flows.get(flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let fail = |title: &str, text: String| (Step::error(title, Some(text)), None);
        let (step, latest) = match result {
            Err(e) => fail("Electricity Maps cannot be reached", format!("{e}. Check the internet connection and try again.")),
            Ok(r) => match r.status {
                200 => match carbon::parse(&r.body) {
                    Ok(l) => (
                        Step::done(
                            format!("{name} added"),
                            Some(format!(
                                "Electricity Maps gives {} g/kWh now for the zone {}. It is renewed every hour.",
                                l.intensity.round(),
                                l.zone
                            )),
                        ),
                        Some(l),
                    ),
                    Err(e) => fail("Electricity Maps answered strangely", format!("{e}.")),
                },
                401 | 403 => fail(
                    "The key was refused",
                    "Electricity Maps did not accept this key. Check it on app.electricitymaps.com and try again.".into(),
                ),
                400 | 404 => fail(
                    "No figures for this place",
                    "Electricity Maps has no zone with figures for this place, or the key is for another zone.".into(),
                ),
                429 => fail(
                    "Electricity Maps asks to wait",
                    "Too many requests were made with this key. Try again later.".into(),
                ),
                s => fail("Electricity Maps answered with an error", format!("HTTP {s}. Try again later.")),
            },
        };
        match latest {
            Some(l) => {
                self.flows.remove(flow_id);
                let id = format!("carbon_{}", homesm_base::ids::random(6));
                let s = Service {
                    id: id.clone(),
                    what: What::Carbon {
                        zone: l.zone.clone(),
                        key,
                    },
                };
                self.store.services.push(s.clone());
                self.save();
                self.names.insert(id.clone(), name);
                let cached = Cached {
                    carbon: Some(l),
                    ..Cached::default()
                };
                self.add_live(&s, cached, now_ms() + EVERY);
                // The set-up's intensity came: the power breakdown is asked
                // beside it.
                if let Some(l) = self.live.get_mut(&id) {
                    l.side.next = Some(now_ms());
                }
                self.announce(&s);
                tracing::info!("added {id}");
                self.succeeded(&id, now_ms() + EVERY);
                self.report_health();
            }
            None => {
                if let Some(f) = self.flows.get_mut(flow_id) {
                    f.state = FlowState::CarbonAgain;
                    f.at = Instant::now();
                }
            }
        }
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
    }
}

/// A step that waits without a measure of how far it is.
/// The maker of an AI model being added.
fn ai_maker(what: &What) -> ai::Maker {
    match what {
        What::Ai { maker, .. } => *maker,
        _ => ai::Maker::Anthropic,
    }
}

pub(crate) fn waiting(title: impl Into<String>, text: Option<String>) -> Step {
    let mut s = Step::progress(title, text, 0.0);
    s.progress = None;
    s
}

fn text(input: &serde_json::Map<String, Value>, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// A latitude and longitude as people copy them from a map:
/// `51.5169, -0.1342`, `51,5169 -0,1342`, `51.5169° N 0.1342° W`. Kept to
/// three decimals, about 100 m.
fn parse_location(s: &str) -> Result<(f64, f64), String> {
    let wrong = || "Give the location as latitude and longitude, such as 51.5169, -0.1342.".to_owned();
    let s = s.replace('°', " ").replace(';', ",");
    let comma: Vec<&str> = s.split(',').map(str::trim).filter(|x| !x.is_empty()).collect();
    let parts: Vec<String> = if comma.len() == 2 {
        comma.iter().map(|x| (*x).to_owned()).collect()
    } else {
        s.split_whitespace().map(|x| x.replace(',', ".")).collect()
    };
    let parts: Vec<String> = merge_hemispheres(parts);
    let [lat, lon] = parts.as_slice() else {
        return Err(wrong());
    };
    let read = |x: &str, pos: char, neg: char| -> Option<f64> {
        let x = x.trim().to_ascii_uppercase();
        let (num, sign) = if let Some(n) = x.strip_suffix(pos) {
            (n.trim().to_owned(), 1.0)
        } else if let Some(n) = x.strip_suffix(neg) {
            (n.trim().to_owned(), -1.0)
        } else {
            (x, 1.0)
        };
        num.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * sign)
    };
    let lat = read(lat, 'N', 'S').ok_or_else(wrong)?;
    let lon = read(lon, 'E', 'W').ok_or_else(wrong)?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("The latitude is from -90 to 90 and the longitude from -180 to 180.".into());
    }
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    Ok((round(lat), round(lon)))
}

/// `51.51 N -0.14 E` split by spaces: a letter alone belongs to the number before.
fn merge_hemispheres(parts: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        let lone = p.len() == 1 && "NSEWnsew".contains(p.as_str());
        match out.last_mut() {
            Some(last) if lone => last.push_str(&p),
            _ => out.push(p),
        }
    }
    out
}

/// The time zones a form offers, by continent and city as people know
/// them, each once by today's name, and the one chosen: the one given, else
/// the machine's own (offered whatever its name), else UTC.
fn zone_choices(given: Option<String>) -> (Vec<String>, String) {
    let zone = given.or_else(machine_zone).unwrap_or_else(|| "UTC".into());
    let zone = TimeZone::todays_name(&zone).to_owned();
    let mut zones: Vec<String> = TimeZone::names()
        .filter(|z| ZONE_AREAS.iter().any(|a| z.starts_with(a)))
        .map(str::to_owned)
        .collect();
    for z in ["UTC", zone.as_str()] {
        if !zones.iter().any(|x| x == z) {
            zones.push(z.to_owned());
        }
    }
    zones.sort_unstable();
    (zones, zone)
}

/// This machine's time zone by name, where it says: `TZ`, `/etc/timezone`,
/// or the zone `/etc/localtime` links to.
fn machine_zone() -> Option<String> {
    let known = |z: &str| {
        let z = z.trim().trim_start_matches(':');
        (!z.is_empty() && TimeZone::named(z).is_some()).then(|| z.to_owned())
    };
    if let Some(z) = std::env::var("TZ").ok().as_deref().and_then(known) {
        return Some(z);
    }
    if let Some(z) = std::fs::read_to_string("/etc/timezone")
        .ok()
        .as_deref()
        .and_then(known)
    {
        return Some(z);
    }
    let link = std::fs::read_link("/etc/localtime").ok()?;
    let link = link.to_string_lossy();
    let (_, zone) = link.split_once("zoneinfo/")?;
    known(zone)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A form offers each zone once, by today's name; one given by an old name
    /// is chosen by today's, and one the table does not have as it is.
    #[test]
    fn a_form_offers_each_zone_once() {
        let count = |zones: &[String], name: &str| zones.iter().filter(|z| *z == name).count();
        for given in ["Europe/Kiev", "Europe/Kyiv"] {
            let (zones, zone) = zone_choices(Some(given.into()));
            assert_eq!(zone, "Europe/Kyiv");
            assert_eq!(count(&zones, "Europe/Kyiv"), 1);
            assert_eq!(count(&zones, "UTC"), 1);
            for not in [
                "Europe/Kiev",
                "Asia/Calcutta",
                "America/Coral_Harbour",
                "Europe/Moscow",
                "Europe/Minsk",
            ] {
                assert_eq!(count(&zones, not), 0, "{not}");
            }
        }
        let (zones, zone) = zone_choices(Some("Etc/GMT-3".into()));
        assert_eq!((zone.as_str(), count(&zones, "Etc/GMT-3")), ("Etc/GMT-3", 1));
    }

    /// A Google calendar handed over names the device client its token was
    /// issued to, never the web client new sign-ins use.
    #[test]
    fn a_handed_over_google_calendar_names_the_device_client() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
        assert_eq!(
            google_client(&a(&[
                "--google-client-id",
                "web.apps",
                "--google-device-client-id",
                "device.apps"
            ]))
            .as_deref(),
            Some("device.apps")
        );
        assert_ne!(
            google_client(&a(&["--google-client-id", "web.apps"])).as_deref(),
            Some("web.apps")
        );
    }

    #[test]
    fn locations() {
        assert_eq!(parse_location("51.5169, -0.1342"), Ok((51.517, -0.134)));
        assert_eq!(parse_location("51,5169 -0,1342"), Ok((51.517, -0.134)));
        assert_eq!(parse_location("51.5169 -0.1342"), Ok((51.517, -0.134)));
        assert_eq!(parse_location("51.5169° N, 0.1342° W"), Ok((51.517, -0.134)));
        assert_eq!(parse_location("33.8688 S 151.2093 E"), Ok((-33.869, 151.209)));
        assert_eq!(parse_location("-33.8688; 151.2093"), Ok((-33.869, 151.209)));
        assert!(parse_location("London").is_err());
        assert!(parse_location("95, 10").is_err());
        assert!(parse_location("1, 2, 3").is_err());
    }

    #[test]
    fn hosts_for_redirects() {
        assert_eq!(
            Urls::default().hosts(),
            vec![
                "api.met.no",
                "api.forecast.solar",
                "api.electricitymaps.com",
                "all.api.radio-browser.info",
                "api.energy-charts.info",
                "www.ecb.europa.eu",
                "api.anthropic.com",
                "generativelanguage.googleapis.com",
                "api.elevenlabs.io",
                "api.openweathermap.org"
            ]
        );
        let u = options(&["--met-url".into(), "http://127.0.0.1:9000/".into()]);
        assert_eq!(u.met, "http://127.0.0.1:9000");
        assert_eq!(u.hosts()[0], "127.0.0.1");
    }

    #[test]
    fn the_flows_are_offered() {
        let i = info();
        assert_eq!(i.id, "online");
        let ids: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "weather",
                "openweathermap",
                "solar",
                "carbon",
                "prices",
                "radio",
                "radio_remove",
                "web_value",
                "ai",
                "gemini",
                "voice",
                "mcp_server"
            ]
        );
    }
}
