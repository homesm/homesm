//! Calibration by switching against a stand-in module at its socket, as the
//! service manager would run it, with lamps that switch when told and report
//! their state, and the home's meter reporting its power: the lamps' watts
//! while on over a base, with a swing up and down in turn.
//!
//! Nothing here depends on how fast the machine runs: the job's waits end by
//! the tests' own clock ([`Drive`]), never by time. Each window asks the
//! stand-in for the meter's reports it is to hold (6, or 1 for a slow meter)
//! and ends once the job heard them all; a settling ends at once; a wait for
//! a report ends only for a command the stand-in did not report (lost, or a
//! lamp that never reports), or once the module is gone; the test that needs
//! the job held in a window holds it there.
//!
//! A 40 W lamp on a quiet 300 W home gives 40 W, on and off at the start
//! alike, and ends as it began; a dimmed lamp is offered at full brightness,
//! also one that comes on dimmed; noise above 20 % is refused `noisy`; a
//! meter reporting every 30 s (against 15 s windows) `meter_slow`, before
//! any switch, also with three phases in one report and with stale
//! re-publications between; a lamp that never reports its state `failed`,
//! put back; a switch back lost once is sent again, one lost every time and
//! a module gone mid-way end `not_back`; someone switching it mid-way, or
//! before the job listens, `interrupted`, never switched again; a stop puts
//! it back, and so does the core's stop before the modules stop; one at a
//! time in a home; refused without configure, for a part with its own
//! meter, for a device the home needs on, in a home without a meter that
//! measures power and for a meter the asker may not see; each switch's
//! activity entry names the calibration and the person; the judgement and
//! the bounds of what is kept.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
use homesm_protocol::{Incoming, method, rpc};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::api::tests::{As, Home, call, home_with, person, session};
use crate::model::Rights;

/// The stand-in takes the simulated module's id, one the core knows.
const MODULE: &str = "sim";

/// The job's own figures for `ends`: windows of 300 ms, a report awaited
/// 1 s, 50 ms to settle. Its waits end by [`Drive`], not by these.
const FAST: Timing = Timing {
    window: Duration::from_millis(300),
    answer: Duration::from_millis(1000),
    settle: Duration::from_millis(50),
};

/// The meter's reports a window asks for: enough for its mean and its
/// spread, as a meter reporting every second gives in 15 s.
const MANY: usize = 6;
/// One report a window: a meter reporting every 30 s against 15 s windows.
const SLOW: usize = 1;
/// A report of the meter's, after five stale copies of it when the bench
/// asks for them.
const STALE_THEN_FRESH: &[&str] = &["stale", "stale", "stale", "stale", "stale", "fresh"];

/// The tests' clock, which the job's waits end by: what the stand-in sent
/// and the job heard, never time.
#[derive(Debug)]
struct Drive {
    at: Mutex<Script>,
    /// Moves on each change of `at`.
    moved: watch::Sender<u64>,
    /// To the stand-in: the meter's reports to send now.
    asks: mpsc::UnboundedSender<usize>,
}

#[derive(Debug, Default)]
struct Script {
    /// The meter's reports the job heard.
    heard: usize,
    /// The windows begun, of every job.
    windows: usize,
    /// The meter's reports each window asks for.
    per_window: usize,
    /// The window (counted as `windows`) that stays open until released
    /// or the job leaves it.
    hold: Option<usize>,
    released: bool,
    /// Commands the stand-in did not report, whose waits are still to end.
    dropped: usize,
    /// The module is gone: every window and every wait for a report ends
    /// at once, as its time would with nothing more to come.
    gone: bool,
}

impl Drive {
    fn change(&self, f: impl FnOnce(&mut Script)) {
        f(&mut self.at.lock().unwrap());
        self.moved.send_modify(|n| *n += 1);
    }

    fn windows(&self) -> usize {
        self.at.lock().unwrap().windows
    }

    /// Ends when `done` holds of the script, which it may change.
    fn when(self: &Arc<Self>, done: impl Fn(&mut Script) -> bool + Send + 'static) -> Until {
        let d = self.clone();
        Box::pin(async move {
            let mut moved = d.moved.subscribe();
            loop {
                if done(&mut d.at.lock().unwrap()) {
                    return;
                }
                if moved.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

/// [`Drive`] as the job's clock.
#[derive(Debug)]
struct Driven(Arc<Drive>);

impl Clock for Driven {
    fn until(&self, what: Wait, _: Instant) -> Until {
        match what {
            Wait::Window => {
                let (k, n, target) = {
                    let mut s = self.0.at.lock().unwrap();
                    s.windows += 1;
                    (s.windows, s.per_window, s.heard + s.per_window)
                };
                self.0.asks.send(n).unwrap();
                self.0
                    .when(move |s| s.gone || (s.heard >= target && (s.hold != Some(k) || s.released)))
            }
            Wait::Settle => Box::pin(std::future::ready(())),
            // A report that will come ends the wait first; one the stand-in
            // did not send ends it.
            Wait::Answer => self.0.when(|s| {
                let none = s.dropped > 0;
                s.dropped = s.dropped.saturating_sub(1);
                none || s.gone
            }),
            // The stand-in answers every command it gets.
            Wait::Command => Box::pin(std::future::pending()),
        }
    }

    fn heard(&self) {
        self.0.change(|s| s.heard += 1);
    }
}

/// What the stand-in module is and does.
struct Bench {
    /// Each lamp by its module id: on, its watts when on.
    lamps: BTreeMap<String, (bool, f64)>,
    /// The home's power without the lamps.
    base: f64,
    /// The meter's readings swing by this, up and down in turn.
    swing: f64,
    /// A lamp that never reports its state.
    silent: Option<String>,
    /// How many of the next `turn_on`s of `lamp` are lost: answered, never
    /// carried out.
    lose_on: usize,
    /// The brightness `lamp` comes on at, reported with its state, and
    /// what it draws then of its 40 W (as Adaptive Lighting sets it).
    comes_on_at: Option<f64>,
    /// The meter's parts: `main`, or three phases `l1` to `l3` in one
    /// report, each a third of the power.
    phases: bool,
    /// Each report of the meter's power sent five times as stale first.
    stale: bool,
    /// Every command it was sent, as its module got it.
    commands: Vec<Json>,
}

type Shared = Arc<Mutex<Bench>>;

fn reading(device: &str, cap: &str, value: &str, data: Json) -> Json {
    reading_of(device, "main", cap, value, data, "fresh")
}

fn reading_of(device: &str, part: &str, cap: &str, value: &str, data: Json, quality: &str) -> Json {
    json!({ "device": device, "part": part, "capability": cap, "value": value, "data": data,
            "at": now_ms(), "quality": quality })
}

/// The meter's readings of the home's power `w`, of each of its parts.
fn meter_readings(phases: bool, w: f64, quality: &str) -> Vec<Json> {
    if phases {
        ["l1", "l2", "l3"]
            .iter()
            .map(|p| reading_of("meter", p, "power_measurement", "power", json!(w / 3.0), quality))
            .collect()
    } else {
        vec![reading_of(
            "meter",
            "main",
            "power_measurement",
            "power",
            json!(w),
            quality,
        )]
    }
}

/// The stand-in: answers the core, switches a lamp when told and reports it
/// (but the silent one, which `drive` is told of before the command is
/// answered), and sends the meter's power as many times as `drive` asks.
async fn stand_in(
    mut listener: Listener,
    devices: Json,
    bench: Shared,
    drive: Arc<Drive>,
    mut asks: mpsc::UnboundedReceiver<usize>,
) {
    let stream = listener.accept(None).await.unwrap();
    let mut ws = ws_server(stream).await.unwrap();
    let mut seq = 1;
    let mut cursor = move || {
        seq += 1;
        json!({ "session": "s1", "seq": seq })
    };
    let mut up = false;
    loop {
        tokio::select! {
            msg = ws.next() => {
                let Some(Ok(msg)) = msg else { return };
                let Message::Text(text) = msg else { continue };
                let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                    continue;
                };
                let first: Vec<Json> = {
                    let b = bench.lock().unwrap();
                    b.lamps.iter().map(|(d, (on, _))| reading(d, "onoff", "on", json!(on))).collect()
                };
                let result = match method.as_str() {
                    method::HELLO => json!({ "protocol": 1, "module": { "id": MODULE, "name": MODULE, "version": "1", "offers": [] } }),
                    method::INVENTORY_SNAPSHOT => json!({ "cursor": cursor(), "devices": devices }),
                    method::VALUES_SNAPSHOT => json!({ "cursor": cursor(), "readings": first }),
                    method::HEALTH => json!({ "state": "ok" }),
                    _ => json!({}),
                };
                if method != method::COMMAND {
                    ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
                    continue;
                }
                let dev = params["device"].as_str().unwrap_or_default().to_owned();
                let on = params["command"] == "turn_on";
                let (lost, report, level) = {
                    let mut b = bench.lock().unwrap();
                    b.commands.push(params.clone());
                    let lost = on && dev == "lamp" && b.lose_on > 0;
                    if lost {
                        b.lose_on -= 1;
                    }
                    let level = b.comes_on_at.filter(|_| on && dev == "lamp" && !lost);
                    if let Some(l) = level
                        && let Some(lamp) = b.lamps.get_mut(&dev)
                    {
                        lamp.1 = 40.0 * l / 100.0;
                    }
                    if let Some(l) = b.lamps.get_mut(&dev).filter(|_| !lost) {
                        l.0 = on;
                    }
                    (lost, b.silent.as_deref() != Some(dev.as_str()), level)
                };
                // Before the command is answered, so that the job's wait
                // for its report knows none will come.
                if lost || !report {
                    drive.change(|s| s.dropped += 1);
                }
                ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
                // Lost on the way: answered, never carried out nor reported.
                if lost {
                    continue;
                }
                let op = json!({ "op": params["op"], "state": "confirmed", "evidence": "Done.", "at": 1 });
                ws.send(Message::text(rpc::notification(method::OPERATION_UPDATED, &op))).await.unwrap();
                if report {
                    let mut readings = vec![reading(&dev, "onoff", "on", json!(on))];
                    if let Some(l) = level {
                        readings.push(reading(&dev, "level", "level", json!(l)));
                    }
                    let r = json!({ "cursor": cursor(), "readings": readings });
                    ws.send(Message::text(rpc::notification(method::VALUES_CHANGED, &r))).await.unwrap();
                }
            }
            Some(n) = asks.recv() => {
                for _ in 0..n {
                    up = !up;
                    let (w, phases, stale) = {
                        let b = bench.lock().unwrap();
                        let lamps: f64 = b.lamps.values().filter(|(on, _)| *on).map(|(_, w)| w).sum();
                        (b.base + lamps + if up { b.swing } else { -b.swing }, b.phases, b.stale)
                    };
                    // A stale re-publication of the same power, five times
                    // before each fresh report: in the window, never counted.
                    let qualities = if stale { STALE_THEN_FRESH } else { &STALE_THEN_FRESH[5..] };
                    for q in qualities {
                        let r = json!({ "cursor": cursor(), "readings": meter_readings(phases, w, q) });
                        if ws.send(Message::text(rpc::notification(method::VALUES_CHANGED, &r))).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn device(id: &str, kind: &str, caps: &[&str]) -> Json {
    device_of(id, kind, &["main"], caps)
}

/// A device with these parts, each with these capabilities.
fn device_of(id: &str, kind: &str, parts: &[&str], caps: &[&str]) -> Json {
    let caps: Vec<Json> = caps.iter().map(|c| json!({ "capability": c })).collect();
    let parts: Vec<Json> = parts
        .iter()
        .map(|p| json!({ "part": p, "capabilities": caps }))
        .collect();
    json!({ "device": id, "identifiers": [{ "scheme": "vendor", "value": id }], "availability": "online",
            "kind": kind, "parts": parts })
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A home with the stand-in: lamps `lamp` (40 W) and `lamp2` (25 W), a plug
/// that measures its own power, a plug that does not (`rplug`, 10 W, on),
/// the meter (`grid` when asked), Amy, its administrator, signed in.
struct Setup {
    h: Home,
    bench: Shared,
    /// The job's clock.
    drive: Arc<Drive>,
    amy: String,
    lamp: String,
    lamp2: String,
    plug: String,
    rplug: String,
    meter: String,
}

impl Setup {
    fn core(&self) -> &Arc<Core> {
        &self.h.core
    }
    async fn as_amy(&self, method: &str, path: &str, body: Option<Json>) -> crate::api::tests::Answer {
        call(self.core(), As::Cookie(&self.amy), None, method, path, body, &[]).await
    }
    /// Starts a calibration of a lamp's main part as Amy: its id.
    async fn start(&self, device: &str) -> String {
        let a = self
            .as_amy(
                "POST",
                "/energy/calibrate",
                Some(json!({ "device": device, "part": "main" })),
            )
            .await;
        assert_eq!(a.status, StatusCode::ACCEPTED, "{}", a.json);
        fits("EnergyCalibration", &a.json);
        assert_eq!(a.json["state"], "running");
        assert_eq!(a.json["step"], 1);
        a.json["id"].as_str().unwrap().to_owned()
    }
    /// The job once it ended.
    async fn ended(&self, id: &str) -> Json {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let a = self.as_amy("GET", &format!("/energy/calibrate/{id}"), None).await;
            assert_eq!(a.status, StatusCode::OK, "{}", a.json);
            if a.json["state"] != "running" {
                fits("EnergyCalibration", &a.json);
                return a.json;
            }
            assert!(tokio::time::Instant::now() < deadline, "never ended: {}", a.json);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    /// A lamp's state as the core knows it.
    fn on(&self, device: &str) -> Option<bool> {
        let key = (
            device.to_owned(),
            "main".to_owned(),
            "onoff".to_owned(),
            "on".to_owned(),
        );
        match lock(&self.core().model).values.get(&key).map(|v| v.data.clone()) {
            Some(Data::Bool(b)) => Some(b),
            _ => None,
        }
    }
    /// Holds the job in its `k`th window (of every job's) until released.
    fn hold(&self, k: usize) {
        self.drive.change(|s| s.hold = Some(k));
    }
    fn release(&self) {
        self.drive.change(|s| s.released = true);
    }
    /// Once the job is in its `k`th window, of every job's.
    async fn in_window(&self, k: usize) {
        until(&format!("window {k}"), || self.drive.windows() >= k).await;
    }
    /// The commands the module was sent for a device, by their command.
    fn sent(&self, device_module_id: &str) -> Vec<Json> {
        self.bench
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| c["device"] == device_module_id)
            .cloned()
            .collect()
    }
}

/// The stand-in's bench: lamps on or off, the meter's base and swing, its
/// reports in each window, and whether the meter is the home's grid part.
async fn bench(lamp_on: bool, swing: f64, per_window: usize, grid: bool, dimmed: Option<f64>) -> Setup {
    bench_of(lamp_on, swing, per_window, grid, dimmed, false).await
}

/// [`bench`], with a meter of three phases when `phases`, each a grid part.
async fn bench_of(
    lamp_on: bool,
    swing: f64,
    per_window: usize,
    grid: bool,
    dimmed: Option<f64>,
    phases: bool,
) -> Setup {
    let h = home_with(vec![MODULE.into()]).await;
    let core = h.core.clone();
    let run_dir = h.dir.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let (asks, asked) = mpsc::unbounded_channel();
    let drive = Arc::new(Drive {
        at: Mutex::new(Script {
            per_window,
            ..Script::default()
        }),
        moved: watch::channel(0).0,
        asks,
    });
    {
        let mut c = lock(&core.calibrations);
        c.timing = FAST;
        c.clock = Arc::new(Driven(drive.clone()));
    }
    let mut lamps = BTreeMap::new();
    // A dimmed lamp draws its share of 40 W.
    lamps.insert(
        "lamp".to_owned(),
        (lamp_on, 40.0 * dimmed.unwrap_or(100.0) / 100.0),
    );
    lamps.insert("lamp2".to_owned(), (true, 25.0));
    lamps.insert("rplug".to_owned(), (true, 10.0));
    let shared = Arc::new(Mutex::new(Bench {
        lamps,
        base: 300.0,
        swing,
        silent: None,
        lose_on: 0,
        comes_on_at: None,
        phases,
        stale: false,
        commands: Vec::new(),
    }));
    let lamp_caps: &[&str] = if dimmed.is_some() {
        &["onoff", "level"]
    } else {
        &["onoff"]
    };
    let meter = if phases {
        device_of(
            "meter",
            "power_meter",
            &["l1", "l2", "l3"],
            &["power_measurement"],
        )
    } else {
        device("meter", "power_meter", &["energy_meter", "power_measurement"])
    };
    let devices = json!([
        device("lamp", "light", lamp_caps),
        device("lamp2", "light", &["onoff"]),
        device("plug", "plug", &["onoff", "power_measurement"]),
        device("rplug", "plug", &["onoff"]),
        meter,
    ]);
    let listener = Listener::bind(&endpoint_for(&run_dir, MODULE)).unwrap();
    tokio::spawn(stand_in(listener, devices, shared.clone(), drive.clone(), asked));
    crate::host::Host::start(&core, MODULE);
    let did = |d: &str| lock(&core.model).device_id_for(MODULE, d).cloned();
    until("the devices", || {
        ["lamp", "lamp2", "plug", "rplug", "meter"]
            .iter()
            .all(|d| did(d).is_some())
            && core.host.is_running(MODULE)
    })
    .await;
    let (lamp, lamp2, plug, rplug, meter) = (
        did("lamp").unwrap(),
        did("lamp2").unwrap(),
        did("plug").unwrap(),
        did("rplug").unwrap(),
        did("meter").unwrap(),
    );
    let amy = person(&core, "amy", Rights::administrator()).await;
    let amy = session(&core, &amy);
    let s = Setup {
        h,
        bench: shared,
        drive,
        amy,
        lamp,
        lamp2,
        plug,
        rplug,
        meter,
    };
    until("the lamps' states", || {
        s.on(&s.lamp).is_some() && s.on(&s.lamp2).is_some() && s.on(&s.rplug).is_some()
    })
    .await;
    if let Some(l) = dimmed {
        let key = (
            s.lamp.clone(),
            "main".to_owned(),
            "level".to_owned(),
            "level".to_owned(),
        );
        lock(&core.model).values.insert(
            key.into(),
            crate::model::ValueState {
                data: Data::Number(l),
                quality: homesm_base::Quality::Fresh,
                at: now_ms(),
                since: now_ms(),
            },
        );
    }
    if grid && phases {
        // Each phase a grid part, as the roles net them.
        let mut m = lock(&core.model);
        let d = m.devices.get_mut(&s.meter).unwrap();
        for p in ["l1", "l2", "l3"] {
            d.parts.entry(p.to_owned()).or_default().energy = Some(crate::energy::roles::PartEnergy {
                role: Some(crate::energy::roles::Role::Grid),
                ..Default::default()
            });
        }
    } else if grid {
        let a = s
            .as_amy(
                "PATCH",
                &format!("/devices/{}", s.meter),
                Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
            )
            .await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    }
    s
}

/// Whether `v` fits a schema of the API's contract, by the energy tests'
/// reading of it.
fn fits(name: &str, v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::super::tests::conforms(&root["components"]["schemas"][name], v, &root, "", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

fn near(v: &Json, x: f64, within: f64) -> bool {
    v.as_f64().is_some_and(|y| (y - x).abs() <= within)
}

/// Each command's `command`, in order.
fn commands_of(sent: &[Json]) -> Vec<String> {
    sent.iter()
        .map(|c| c["command"].as_str().unwrap_or_default().to_owned())
        .collect()
}

const QUIET: f64 = 0.5;

#[tokio::test]
async fn a_40_w_lamp_on_a_quiet_300_w_home_measures_40_w_and_ends_on_as_it_began() {
    let s = bench(true, QUIET, MANY, true, None).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert!(near(&j["watts"], 40.0, 0.5), "{j}");
    assert_eq!(j["estimate_w"], j["watts"], "not dimmed: offered as measured");
    let steps = j["measured_w"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert!(steps.iter().all(|x| near(x, 40.0, 0.5)), "{j}");
    assert!(near(&j["noise_w"], 1.0, 0.01), "{j}");
    assert_eq!(j["was_on"], true);
    assert_eq!(j["step"], 3);
    assert!(j.get("reason").is_none() && j.get("level").is_none());
    assert_eq!(j["meters"], json!([{ "device": s.meter, "part": "main" }]));
    // Off and on three times, and on as it was found.
    assert_eq!(
        commands_of(&s.sent("lamp")),
        [
            "turn_off", "turn_on", "turn_off", "turn_on", "turn_off", "turn_on"
        ]
    );
    assert_eq!(s.on(&s.lamp), Some(true));
    assert!(s.sent("lamp2").is_empty(), "nothing else is touched");
}

#[tokio::test]
async fn a_lamp_found_off_is_measured_the_same_and_ends_off() {
    let s = bench(false, QUIET, MANY, true, None).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert!(near(&j["watts"], 40.0, 0.5), "{j}");
    assert_eq!(j["was_on"], false);
    assert_eq!(
        commands_of(&s.sent("lamp")),
        [
            "turn_on", "turn_off", "turn_on", "turn_off", "turn_on", "turn_off"
        ]
    );
    assert_eq!(s.on(&s.lamp), Some(false));
}

#[tokio::test]
async fn a_dimmed_lamp_is_measured_at_its_level_and_offered_at_full_brightness() {
    // A 40 W lamp at 50 % draws 20 W; its estimate counts half of its watts.
    let s = bench(true, QUIET, MANY, true, Some(50.0)).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["level"], 50.0);
    assert!(near(&j["watts"], 20.0, 0.5), "{j}");
    assert!(near(&j["estimate_w"], 40.0, 1.0), "{j}");
}

#[tokio::test]
async fn a_lamp_found_off_that_comes_on_at_40_percent_offers_its_full_watts() {
    // Found off at 100 %; it comes on at 40 % (as Adaptive Lighting sets
    // it), drawing 16 W of its 40 W.
    let s = bench(false, QUIET, MANY, true, Some(100.0)).await;
    s.bench.lock().unwrap().comes_on_at = Some(40.0);
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["level"], 40.0, "the level it was measured at: {j}");
    assert!(near(&j["watts"], 16.0, 0.5), "{j}");
    assert!(near(&j["estimate_w"], 40.0, 1.5), "{j}");
    assert_eq!(s.on(&s.lamp), Some(false));
}

#[tokio::test]
async fn noise_above_20_percent_of_the_step_is_refused_noisy_with_the_figures() {
    // The readings swing by 5 W up and down: a spread of 10 W against 40 W.
    let s = bench(true, 5.0, MANY, true, None).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "refused", "{j}");
    assert_eq!(j["reason"], "noisy");
    assert_eq!(
        j["measured_w"].as_array().unwrap().len(),
        3,
        "the steps it measured"
    );
    assert!(near(&j["watts"], 40.0, 1.0), "{j}");
    assert!(near(&j["noise_w"], 10.0, 0.01), "{j}");
    assert!(j.get("estimate_w").is_none(), "nothing is offered");
    assert_eq!(s.on(&s.lamp), Some(true));
}

#[tokio::test]
async fn a_meter_reporting_every_30_s_is_refused_meter_slow_before_any_switch() {
    let s = bench(true, QUIET, SLOW, true, None).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "refused", "{j}");
    assert_eq!(j["reason"], "meter_slow");
    assert_eq!(j["step"], 1);
    assert_eq!(j["measured_w"], json!([]));
    assert!(s.sent("lamp").is_empty(), "nothing was switched");
}

#[tokio::test]
async fn a_three_phase_meter_reporting_every_30_s_in_one_report_is_meter_slow() {
    // Each report holds the three phases: one reading, not three.
    let s = bench_of(true, QUIET, SLOW, true, None, true).await;
    let list = s.as_amy("GET", "/energy/calibrate", None).await;
    let parts: Vec<&Json> = list.json["meters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["part"])
        .collect();
    assert_eq!(parts, [&json!("l1"), &json!("l2"), &json!("l3")], "{}", list.json);
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(
        (&j["state"], &j["reason"]),
        (&json!("refused"), &json!("meter_slow")),
        "{j}"
    );
    assert!(s.sent("lamp").is_empty(), "nothing was switched");
}

#[tokio::test]
async fn a_three_phase_meter_reporting_often_measures_the_phases_added_up() {
    let s = bench_of(true, QUIET, MANY, true, None, true).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert!(near(&j["watts"], 40.0, 0.5), "{j}");
}

#[tokio::test]
async fn stale_re_publications_are_no_readings() {
    // One fresh report a window, each after five stale copies of it.
    let s = bench(true, QUIET, SLOW, true, None).await;
    s.bench.lock().unwrap().stale = true;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(
        (&j["state"], &j["reason"]),
        (&json!("refused"), &json!("meter_slow")),
        "{j}"
    );
    assert!(s.sent("lamp").is_empty(), "nothing was switched");
}

#[tokio::test]
async fn a_lamp_that_never_reports_its_state_fails_and_is_switched_back_at_once() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.bench.lock().unwrap().silent = Some("lamp".into());
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "failed", "{j}");
    assert_eq!(j["reason"], "no_answer");
    // Put back at once, and twice more as no report comes; the core still
    // holds it on, as nothing said otherwise.
    assert_eq!(
        commands_of(&s.sent("lamp")),
        ["turn_off", "turn_on", "turn_on", "turn_on"]
    );
    assert!(
        s.bench.lock().unwrap().lamps["lamp"].0,
        "on again, as it was found"
    );
}

#[tokio::test]
async fn a_switch_back_lost_once_is_sent_again_and_the_job_goes_on() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.bench.lock().unwrap().lose_on = 1;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    assert!(near(&j["watts"], 40.0, 0.5), "{j}");
    assert_eq!(
        commands_of(&s.sent("lamp")),
        [
            "turn_off", "turn_on", "turn_on", "turn_off", "turn_on", "turn_off", "turn_on"
        ]
    );
    assert_eq!(s.on(&s.lamp), Some(true));
}

#[tokio::test]
async fn a_stop_with_its_switch_back_lost_once_still_says_stopped_once_it_is_back() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    assert_eq!(s.on(&s.lamp), Some(false));
    s.bench.lock().unwrap().lose_on = 1;
    let a = s.as_amy("DELETE", &format!("/energy/calibrate/{id}"), None).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    let j = s.ended(&id).await;
    assert_eq!(
        (&j["state"], &j["reason"]),
        (&json!("interrupted"), &json!("stopped")),
        "{j}"
    );
    assert_eq!(commands_of(&s.sent("lamp")), ["turn_off", "turn_on", "turn_on"]);
    assert_eq!(s.on(&s.lamp), Some(true), "heard back before it ended");
}

#[tokio::test]
async fn a_switch_back_lost_every_time_ends_not_back_never_as_it_was() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.bench.lock().unwrap().lose_on = usize::MAX;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "failed", "{j}");
    assert_eq!(j["reason"], "not_back", "{j}");
    // Three switches back in the answer time, then nothing more.
    assert_eq!(
        commands_of(&s.sent("lamp")),
        ["turn_off", "turn_on", "turn_on", "turn_on"]
    );
    assert_eq!(s.on(&s.lamp), Some(false), "it may still be off");
}

#[tokio::test]
async fn the_module_gone_mid_way_ends_not_back() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    assert_eq!(s.on(&s.lamp), Some(false));
    crate::host::Host::stop(s.core(), MODULE).await;
    until("the module stopped", || !s.core().host.is_running(MODULE)).await;
    // Nothing more comes: the window ends, and each switch back is refused.
    s.drive.change(|x| x.gone = true);
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "failed", "{j}");
    assert_eq!(j["reason"], "not_back", "{j}");
    assert_eq!(commands_of(&s.sent("lamp")), ["turn_off"], "none reached it");
    assert!(!s.bench.lock().unwrap().lamps["lamp"].0, "still off");
}

#[tokio::test]
async fn someone_switching_it_mid_way_interrupts_it_and_it_is_not_switched_again() {
    let s = bench(true, QUIET, MANY, true, None).await;
    let bo = person(
        s.core(),
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let bo = session(s.core(), &bo);
    s.hold(2);
    let id = s.start(&s.lamp).await;
    // The job switched it off; Bo turns it on again while it measures.
    s.in_window(2).await;
    assert_eq!(s.sent("lamp").len(), 1);
    let a = call(
        s.core(),
        As::Cookie(&bo),
        None,
        "POST",
        &format!("/devices/{}/command", s.lamp),
        Some(json!({ "part": "main", "capability": "onoff", "command": "turn_on" })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::ACCEPTED, "{}", a.json);
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "interrupted", "{j}");
    assert_eq!(j["reason"], "changed");
    // Nothing more from the job: its one switch, then Bo's.
    let sent = s.sent("lamp");
    assert_eq!(commands_of(&sent), ["turn_off", "turn_on"]);
    assert_eq!(sent[0]["cause"]["parent"], id.as_str());
    assert_eq!(sent[1]["cause"]["id"], "u_bo");
    assert!(sent[1]["cause"].get("parent").is_none());
    assert_eq!(s.on(&s.lamp), Some(true));
}

#[tokio::test]
async fn a_switch_between_the_start_and_the_job_listening_ends_it_changed() {
    let s = bench(true, QUIET, MANY, true, None).await;
    let amy = crate::pictures::asker(&lock(&s.core().model), crate::model::FIRST_HOME, "u_amy").unwrap();
    // Started; before its task runs, a report of the lamp switched off by
    // hand reaches the model (and the bus, before the job listens).
    let j = begin(s.core(), &amy, &s.lamp, "main").unwrap();
    let id = j["id"].as_str().unwrap().to_owned();
    if let Some(v) = lock(&s.core().model).values.get_mut(&(
        s.lamp.clone(),
        "main".to_owned(),
        "onoff".to_owned(),
        "on".to_owned(),
    )) {
        v.data = Data::Bool(false);
    }
    let j = s.ended(&id).await;
    assert_eq!(
        (&j["state"], &j["reason"]),
        (&json!("interrupted"), &json!("changed")),
        "{j}"
    );
    assert!(s.sent("lamp").is_empty(), "nothing was switched");
}

#[tokio::test]
async fn the_core_stopping_waits_until_the_lamp_is_back_before_the_modules_stop() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    assert_eq!(s.on(&s.lamp), Some(false));
    // As the core's stop: its signal, then the wait before the modules stop.
    s.core().stop.notify_waiters();
    let began = tokio::time::Instant::now();
    stopping(s.core()).await;
    assert!(began.elapsed() < FAST.answer + STOP_MARGIN);
    // Ended and back on as soon as the wait is over.
    let j = s
        .as_amy("GET", &format!("/energy/calibrate/{id}"), None)
        .await
        .json;
    assert_eq!(
        (&j["state"], &j["reason"]),
        (&json!("interrupted"), &json!("stopped")),
        "{j}"
    );
    assert_eq!(commands_of(&s.sent("lamp")), ["turn_off", "turn_on"]);
    assert_eq!(s.on(&s.lamp), Some(true), "back on before the modules stop");
    assert!(s.core().host.is_running(MODULE));
    // With none running it does not wait.
    let began = tokio::time::Instant::now();
    stopping(s.core()).await;
    assert!(began.elapsed() < Duration::from_millis(100));
}

#[tokio::test]
async fn the_core_stopping_waits_no_longer_than_the_answer_time_and_its_margin() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    // A job that never ends, as one stuck in a switch would be.
    let stuck = {
        let mut c = lock(&s.core().calibrations);
        let rec = Rec {
            id: "cal_stuck".into(),
            ..c.get_mut(&id).unwrap().rec.clone()
        };
        c.jobs.push(Job {
            home: "p_other".into(),
            rec,
            stop: Arc::new(Notify::new()),
        });
        c.timing.answer = Duration::from_millis(100);
        Duration::from_millis(100) + STOP_MARGIN
    };
    let began = tokio::time::Instant::now();
    stopping(s.core()).await;
    let took = began.elapsed();
    assert!(took >= stuck && took < stuck + Duration::from_secs(2), "{took:?}");
    assert_eq!(s.ended(&id).await["reason"], "stopped");
}

#[tokio::test]
async fn a_stop_puts_the_lamp_back_as_it_was() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    assert_eq!(s.on(&s.lamp), Some(false));
    let a = s.as_amy("DELETE", &format!("/energy/calibrate/{id}"), None).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    fits("EnergyCalibration", &a.json);
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "interrupted", "{j}");
    assert_eq!(j["reason"], "stopped");
    assert_eq!(commands_of(&s.sent("lamp")), ["turn_off", "turn_on"]);
    assert_eq!(
        s.on(&s.lamp),
        Some(true),
        "back on, reported before the job ended"
    );
    // A job that ended is left as it was.
    let again = s.as_amy("DELETE", &format!("/energy/calibrate/{id}"), None).await;
    assert_eq!(again.json["reason"], "stopped");
    assert_eq!(s.sent("lamp").len(), 2);
}

#[tokio::test]
async fn one_calibration_at_a_time_in_a_home_and_the_list_shows_it() {
    let s = bench(true, QUIET, MANY, true, None).await;
    // Held in its first window while the second is asked for.
    s.hold(1);
    let id = s.start(&s.lamp).await;
    let a = s
        .as_amy(
            "POST",
            "/energy/calibrate",
            Some(json!({ "device": s.lamp2, "part": "main" })),
        )
        .await;
    assert_eq!(a.status, StatusCode::CONFLICT, "{}", a.json);
    let list = s.as_amy("GET", "/energy/calibrate", None).await;
    assert_eq!(list.status, StatusCode::OK);
    fits("EnergyCalibrations", &list.json);
    assert_eq!(
        list.json["meters"],
        json!([{ "device": s.meter, "part": "main" }])
    );
    assert_eq!(list.json["jobs"][0]["id"], id.as_str());
    assert_eq!(list.json["jobs"][0]["state"], "running");
    s.release();
    s.ended(&id).await;
    // Once it ended, the next may start.
    let next = s.start(&s.lamp2).await;
    let list = s.as_amy("GET", "/energy/calibrate", None).await;
    let ids: Vec<&str> = list.json["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [next.as_str(), id.as_str()], "the newest first");
    s.ended(&next).await;
    assert!(s.sent("lamp2").len() == 6 && s.sent("lamp").len() == 6);
}

#[tokio::test]
async fn refused_without_configure_for_a_part_with_its_own_meter_and_without_a_meter_that_measures_power() {
    let s = bench(true, QUIET, MANY, false, None).await;
    let post = |who: &str, device: &str| {
        let (core, who, device) = (s.core().clone(), who.to_owned(), device.to_owned());
        async move {
            call(
                &core,
                As::Cookie(&who),
                None,
                "POST",
                "/energy/calibrate",
                Some(json!({ "device": device, "part": "main" })),
                &[],
            )
            .await
        }
    };
    // No grid part yet: nothing to read the step on.
    let a = post(&s.amy, &s.lamp).await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        "{}",
        a.json
    );
    assert_eq!(a.json["error"]["field"], "/device");
    let list = s.as_amy("GET", "/energy/calibrate", None).await;
    assert_eq!(list.json, json!({ "meters": [], "jobs": [] }));
    // The meter becomes the grid part.
    let g = s
        .as_amy(
            "PATCH",
            &format!("/devices/{}", s.meter),
            Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        )
        .await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.json);
    // A plug that measures its own power takes no estimate.
    let a = post(&s.amy, &s.plug).await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        "{}",
        a.json
    );
    assert_eq!(a.json["error"]["field"], "/part");
    // Neither does the meter itself.
    let a = post(&s.amy, &s.meter).await;
    assert_eq!(a.json["error"]["field"], "/part");
    // Bo may control the lamp, not configure it.
    let bo = person(
        s.core(),
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let bo = session(s.core(), &bo);
    let a = post(&bo, &s.lamp).await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        a.json
    );
    assert!(s.sent("lamp").is_empty() && s.sent("plug").is_empty());
}

#[tokio::test]
async fn a_plug_on_a_router_stays_on() {
    let s = bench(true, QUIET, MANY, true, None).await;
    // A plug that measures nothing, its part marked as the router it powers.
    let a = s
        .as_amy(
            "PATCH",
            &format!("/devices/{}", s.rplug),
            Some(json!({ "parts": { "main": { "kind": "router" } } })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    let a = s
        .as_amy(
            "POST",
            "/energy/calibrate",
            Some(json!({ "device": s.rplug, "part": "main" })),
        )
        .await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        "{}",
        a.json
    );
    assert_eq!(a.json["error"]["field"], "/part");
    assert!(
        a.json["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("this device stays on"),
        "{}",
        a.json
    );
    // The same plug on a lamp may be measured.
    let a = s
        .as_amy(
            "PATCH",
            &format!("/devices/{}", s.rplug),
            Some(json!({ "parts": { "main": { "kind": "light" } } })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    let id = s.start(&s.rplug).await;
    s.ended(&id).await;
    assert_eq!(s.sent("rplug").len(), 6);
}

#[tokio::test]
async fn a_meter_the_asker_may_not_see_is_refused() {
    let s = bench(true, QUIET, MANY, true, None).await;
    // Cy may configure the lamp alone: the meter is not hers to see.
    let mut devices = BTreeMap::new();
    devices.insert(s.lamp.clone(), Right::Configure);
    let cy = person(
        s.core(),
        "cy",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    let cy = session(s.core(), &cy);
    let a = call(
        s.core(),
        As::Cookie(&cy),
        None,
        "POST",
        "/energy/calibrate",
        Some(json!({ "device": s.lamp, "part": "main" })),
        &[],
    )
    .await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        "{}",
        a.json
    );
    assert_eq!(a.json["error"]["field"], "/device");
    let list = call(
        s.core(),
        As::Cookie(&cy),
        None,
        "GET",
        "/energy/calibrate",
        None,
        &[],
    )
    .await;
    assert_eq!(list.json["meters"], json!([]));
    assert!(s.sent("lamp").is_empty());
}

#[tokio::test]
async fn each_switch_in_the_activity_log_names_the_calibration_and_the_person() {
    let s = bench(true, QUIET, MANY, true, None).await;
    let id = s.start(&s.lamp).await;
    let j = s.ended(&id).await;
    assert_eq!(j["state"], "done", "{j}");
    let cause = json!({ "by": "person", "id": "u_amy", "parent": id });
    for c in s.sent("lamp") {
        assert_eq!(c["cause"], cause, "as the module got it");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let a = s
            .as_amy("GET", &format!("/history/activity?device={}", s.lamp), None)
            .await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.json);
        let list = a.json["entries"].as_array().unwrap();
        let commands: Vec<&Json> = list.iter().filter(|e| e["what"] == "command").collect();
        let changes: Vec<&Json> = list.iter().filter(|e| e["what"] == "change").collect();
        // The newest first: the six changes it made, then the lamp's first report.
        if commands.len() == 6 && changes.len() >= 6 {
            assert!(
                commands.iter().chain(&changes[..6]).all(|e| e["cause"] == cause),
                "{list:#?}"
            );
            assert!(changes[6..].iter().all(|e| e["cause"] != cause), "{list:#?}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{list:#?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn the_steps_are_judged_in_order_unclear_too_small_noisy() {
    assert_eq!(judge(&[42.0, 46.0, 47.0], 4.0), (46.0, None));
    // Two of three the wrong way: unclear, whatever the median.
    assert_eq!(judge(&[40.0, -3.0, -8.0], 1.0), (-3.0, Some("unclear")));
    assert_eq!(judge(&[40.0, 0.0, -1.0], 1.0).1, Some("unclear"));
    // One the wrong way: the median holds.
    assert_eq!(judge(&[40.0, -3.0, 41.0], 1.0), (40.0, None));
    assert_eq!(judge(&[1.5, 2.0, 1.8], 0.1), (1.8, Some("too_small")));
    assert_eq!(judge(&[2.1, 2.2, 2.3], 0.4), (2.2, None));
    // 20 % of 46 W is 9.2 W.
    assert_eq!(judge(&[42.0, 46.0, 47.0], 9.2).1, None);
    assert_eq!(judge(&[42.0, 46.0, 47.0], 9.3).1, Some("noisy"));
    assert_eq!(spread(&[300.0, 312.5, 299.5]), 13.0);
    assert_eq!(spread(&[]), 0.0);
}

#[test]
fn a_home_keeps_its_10_newest_ended_jobs_for_15_minutes_and_the_running_one() {
    let rec = |id: usize, state: &'static str, ends: i64| Rec {
        id: format!("cal_{id}"),
        device: "d_lamp".into(),
        part: "main".into(),
        by: "u_amy".into(),
        state,
        reason: None,
        message: None,
        step: 3,
        started: ends - 1000,
        ends,
        was_on: true,
        level: None,
        share: 1.0,
        measured: Vec::new(),
        watts: None,
        estimate: None,
        noise: None,
        meters: Vec::new(),
    };
    let now = 100 * KEEP_MS;
    let mut c = Calibrations::default();
    for i in 0..14 {
        c.jobs.push(Job {
            home: "p_home".into(),
            rec: rec(i, "done", now - 1000 + i as i64),
            stop: Arc::new(Notify::new()),
        });
    }
    c.jobs.push(Job {
        home: "p_home".into(),
        rec: rec(99, "running", now - 3 * KEEP_MS),
        stop: Arc::new(Notify::new()),
    });
    c.jobs.push(Job {
        home: "p_other".into(),
        rec: rec(50, "done", now - KEEP_MS - 1),
        stop: Arc::new(Notify::new()),
    });
    c.jobs.push(Job {
        home: "p_other".into(),
        rec: rec(51, "failed", now - KEEP_MS + 1),
        stop: Arc::new(Notify::new()),
    });
    c.prune(now);
    let ids: Vec<&str> = c.jobs.iter().map(|j| j.rec.id.as_str()).collect();
    let mut want: Vec<String> = (4..14).map(|i| format!("cal_{i}")).collect();
    want.push("cal_99".into());
    want.push("cal_51".into());
    assert_eq!(ids, want.iter().map(String::as_str).collect::<Vec<_>>());
}

/// Energy turned off in the home stops a calibration that runs, as `DELETE`
/// stops it: the lamp is put back as it was.
#[tokio::test]
async fn energy_turned_off_stops_a_calibration_and_puts_the_lamp_back() {
    let s = bench(true, QUIET, MANY, true, None).await;
    s.hold(2);
    let id = s.start(&s.lamp).await;
    s.in_window(2).await;
    assert_eq!(s.on(&s.lamp), Some(false));
    assert!(super::runs_in(s.core(), "p_home"));
    let a = s
        .as_amy("PATCH", "/system", Some(json!({ "energy_on": false })))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    until("the job ended", || !super::runs_in(s.core(), "p_home")).await;
    assert_eq!(commands_of(&s.sent("lamp")), ["turn_off", "turn_on"]);
    assert_eq!(s.on(&s.lamp), Some(true), "back on, as it began");
    // On again: the job reads as stopped.
    let a = s
        .as_amy("PATCH", "/system", Some(json!({ "energy_on": true })))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    let j = s.ended(&id).await;
    assert_eq!(
        (j["state"].as_str(), j["reason"].as_str()),
        (Some("interrupted"), Some("stopped")),
        "{j}"
    );
}
