//! Devices that go on by themselves after a command: coverings and valves
//! that travel, thermostats and the rooms they heat or cool, air that
//! clears or fills, an alarm panel's exit delay, a siren's time, a robot
//! vacuum's round and a player's tracks.
//!
//! Each device has a few tracks of timed work. Starting work on a track
//! ends what was running on it: its round number moves on, and a timer of
//! an older round does nothing.

use std::collections::HashMap;
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_protocol::{CommandParams, RpcError, code};
use tokio::time::Instant;

use crate::behave::{self, Rng};
use crate::home::Place;
use crate::sim::{Behaviour, Change, SimDevice};
use crate::types::{self, DeviceType};

/// How long a track plays before the next one starts.
pub const TRACK_TIME: Duration = Duration::from_secs(210);
/// How long a robot vacuum takes back to its dock.
const RETURN_TIME: Duration = Duration::from_secs(30);
/// How long a siren sounds when no duration is given.
const SIREN_MS: i64 = 180_000;
const EXIT_DELAY_S: f64 = 30.0;
const CLEAN_MIN: f64 = 4.0;
/// A robot vacuum does not start below this battery level.
const CLEAN_FROM: f64 = 20.0;
/// How far from the setpoint a thermostat lets the room drift before it
/// heats or cools again.
const HYSTERESIS: f64 = 0.3;
/// The warmest target a household has for a room. Who asks for more in the
/// season without heating wants it heated.
const WARMEST_TARGET: f64 = 23.0;

pub const TRACKS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Track {
    Ramp = 0,
    Alarm = 1,
    Siren = 2,
    Vacuum = 3,
    Media = 4,
}

/// What a device's timed work remembers.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    rounds: [u32; TRACKS],
    arm_to: Option<String>,
    clean_left: Option<Duration>,
    clean_since: Option<Instant>,
    track: usize,
    /// The next of a language model's texts, by the group of its replies.
    turns: HashMap<usize, i64>,
}

impl Machine {
    /// Ends what runs on a track; returns the round of what starts now.
    pub fn next(&mut self, t: Track) -> u32 {
        let r = &mut self.rounds[t as usize];
        *r = r.wrapping_add(1);
        *r
    }
    /// Whose turn it is of `of` texts of a group, the next one each time;
    /// the first by `day`, so that a new day begins elsewhere.
    pub fn turn(&mut self, group: usize, of: usize, day: i64) -> usize {
        let next = self.turns.entry(group).or_insert(day);
        let now = next.rem_euclid(of.max(1) as i64);
        *next = now + 1;
        now as usize
    }
    pub fn is(&self, t: Track, round: u32) -> bool {
        self.rounds[t as usize] == round
    }
}

/// How long a ramp takes: in all, or per percent of the way.
#[derive(Debug, Clone, Copy)]
pub enum RampTime {
    Total(i64),
    PerPercent(f64),
}

/// The value that says a ramp is under way: a covering's `moving`, a
/// valve's `state`.
#[derive(Debug, Clone, Copy)]
pub enum Moving {
    Covering(usize),
    Valve(usize),
}

/// A number moving to a target over time: a fading level, a covering, a
/// valve.
#[derive(Debug, Clone)]
pub struct Ramp {
    pub val: usize,
    from: f64,
    to: f64,
    start: Instant,
    end: Instant,
    step: Duration,
    pub cause: Option<Cause>,
    moving: Option<Moving>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VacuumCmd {
    Start,
    /// Cleans for so many seconds: some of its rooms, or what is left of a round.
    For(u64),
    Pause,
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCmd {
    Play,
    /// Plays the address just set as the title, which does not move on.
    PlayUrl,
    Pause,
    Stop,
    Next,
    Previous,
    Off,
    Toggle,
}

/// What a change did: values to report, words for the evidence, a reason
/// the command failed, and timers to set.
#[derive(Debug, Default)]
pub struct Effect {
    pub changed: Vec<usize>,
    pub notes: Vec<String>,
    pub failure: Option<String>,
    pub ticks: Vec<(Instant, Track, u32)>,
}

fn text_of(dev: &SimDevice, cap: &str, val: &str) -> Option<String> {
    dev.idx(cap, val)
        .and_then(|i| dev.values[i].data.as_str().map(str::to_owned))
}

fn num_of(dev: &SimDevice, cap: &str, val: &str) -> Option<f64> {
    dev.idx(cap, val).and_then(|i| dev.values[i].data.as_f64())
}

fn bool_of(dev: &SimDevice, cap: &str, val: &str) -> Option<bool> {
    dev.idx(cap, val).and_then(|i| dev.values[i].data.as_bool())
}

fn set(dev: &mut SimDevice, cap: &str, val: &str, d: Data, out: &mut Vec<usize>) {
    if let Some(i) = dev.idx(cap, val) {
        dev.values[i].set(d);
        out.push(i);
    }
}

fn set_text(dev: &mut SimDevice, cap: &str, val: &str, s: &str, out: &mut Vec<usize>) {
    set(dev, cap, val, Data::Text(s.into()), out);
}

fn unsupported(dev: &SimDevice, cap: &str, val: &str) -> RpcError {
    RpcError::new(
        code::UNSUPPORTED_COMMAND,
        format!("{} has no {cap}.{val}", dev.id),
    )
}

/// The changes of a command to one of the devices in this file; `None`
/// when the command is not theirs.
pub fn plan(dev: &SimDevice, p: &CommandParams) -> Option<Result<Vec<Change>, RpcError>> {
    plan_inner(dev, p).transpose()
}

fn plan_inner(dev: &SimDevice, p: &CommandParams) -> Result<Option<Vec<Change>>, RpcError> {
    let ty = dev.spec.ty;
    let need = |cap: &str, val: &str| dev.idx(cap, val).ok_or_else(|| unsupported(dev, cap, val));
    let num = |k: &str| p.args.get(k).and_then(Data::as_f64).unwrap_or(0.0);
    let txt = |k: &str| {
        p.args
            .get(k)
            .and_then(Data::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let travel = |val: usize, moving: Moving, to: f64| Change::Ramp {
        val,
        to,
        time: RampTime::PerPercent(types::travel_s(&dev.spec) * 10.0),
        step_ms: 1000,
        moving: Some(moving),
    };
    let on = |v: bool| dev.idx("onoff", "on").map(|i| Change::Set(i, Data::Bool(v)));
    let changes = match (p.capability.as_str(), p.command.as_str()) {
        ("onoff", c) if ty.is_media() => vec![Change::Media(match c {
            "turn_on" => MediaCmd::Play,
            "turn_off" => MediaCmd::Off,
            _ => MediaCmd::Toggle,
        })],
        ("window_covering", c) => {
            let pos = need("window_covering", "position")?;
            let moving = Moving::Covering(need("window_covering", "moving")?);
            match c {
                "open" => vec![travel(pos, moving, 100.0)],
                "close" => vec![travel(pos, moving, 0.0)],
                "set_position" => vec![travel(pos, moving, num("position"))],
                "stop" => vec![Change::Halt { val: pos }],
                "set_tilt" => vec![Change::Set(
                    need("window_covering", "tilt")?,
                    Data::Number(num("tilt")),
                )],
                _ => return Ok(None),
            }
        }
        ("valve", c) => {
            let level = need("valve", "level")?;
            let moving = Moving::Valve(need("valve", "state")?);
            let to = match c {
                "open" => 100.0,
                "close" => 0.0,
                "set_level" => num("level"),
                _ => return Ok(None),
            };
            vec![travel(level, moving, to)]
        }
        ("thermostat", "set_setpoint") => vec![Change::Set(
            need("thermostat", "setpoint")?,
            Data::Number(num("setpoint")),
        )],
        ("thermostat", "set_mode") => {
            let mode = txt("mode");
            let mut out = vec![Change::Set(need("thermostat", "mode")?, Data::Text(mode.clone()))];
            out.extend(on(mode != "off"));
            out
        }
        ("fan", "set_speed") => {
            let speed = num("speed");
            let mut out = vec![Change::Set(need("fan", "speed")?, Data::Number(speed))];
            if speed > 0.0 {
                out.extend(on(true));
            }
            let mode = match ty {
                DeviceType::AirConditioner if speed <= 33.0 => Some("low"),
                DeviceType::AirConditioner if speed <= 66.0 => Some("medium"),
                DeviceType::AirConditioner => Some("high"),
                DeviceType::AirPurifier => Some("manual"),
                _ => None,
            };
            if let (Some(m), Some(i)) = (mode, dev.idx("fan", "mode")) {
                out.push(Change::Set(i, Data::Text(m.into())));
            }
            out
        }
        ("fan", "set_mode") => {
            let mode = txt("mode");
            let mut out = vec![Change::Set(need("fan", "mode")?, Data::Text(mode.clone()))];
            out.extend(on(true));
            let speed = match (ty, mode.as_str()) {
                (DeviceType::AirConditioner, "low") => Some(33.0),
                (DeviceType::AirConditioner, "medium") => Some(66.0),
                (DeviceType::AirConditioner, "high") => Some(100.0),
                (DeviceType::AirPurifier, "sleep") => Some(20.0),
                (DeviceType::AirPurifier, "auto") => Some(40.0),
                _ => None,
            };
            if let (Some(s), Some(i)) = (speed, dev.idx("fan", "speed")) {
                out.push(Change::Set(i, Data::Number(s)));
            }
            out
        }
        // A car: each command shows at once in what it reports.
        ("vehicle", c) => {
            let set_bool = |v: &str, b: bool| -> Result<Change, RpcError> {
                Ok(Change::Set(need("vehicle", v)?, Data::Bool(b)))
            };
            match c {
                "lock" => vec![set_bool("locked", true)?],
                "unlock" => vec![set_bool("locked", false)?],
                "climate_on" => vec![set_bool("climate", true)?],
                "climate_off" => vec![set_bool("climate", false)?],
                "start_charging" => vec![
                    Change::Set(need("vehicle", "charging")?, Data::Text("charging".into())),
                    Change::Set(
                        need("vehicle", "charge_power")?,
                        Data::Number(if dev.led.is_some() { 3_680.0 } else { 11_000.0 }),
                    ),
                ],
                "stop_charging" => vec![
                    Change::Set(need("vehicle", "charging")?, Data::Text("stopped".into())),
                    Change::Set(need("vehicle", "charge_power")?, Data::Number(0.0)),
                ],
                "set_charge_limit" => vec![Change::Set(
                    need("vehicle", "charge_limit")?,
                    Data::Number(num("limit")),
                )],
                _ => return Ok(None),
            }
        }
        // An EV charger: three phases at 230 V, so 690 W for each ampere of
        // its limit while it charges; each command shows at once.
        ("ev_charger", c) => {
            let state = |s: &str| -> Result<Change, RpcError> {
                Ok(Change::Set(need("ev_charger", "state")?, Data::Text(s.into())))
            };
            let power = |w: f64| -> Result<Change, RpcError> {
                Ok(Change::Set(need("ev_charger", "power")?, Data::Number(w)))
            };
            // A household's charger has one phase.
            let per_ampere = if dev.led.is_some() { 230.0 } else { 690.0 };
            let limit = num_of(dev, "ev_charger", "current_limit").unwrap_or(16.0);
            let charging = text_of(dev, "ev_charger", "state").as_deref() == Some("charging");
            match c {
                "start" => vec![state("charging")?, power(per_ampere * limit)?],
                "stop" | "disable" => vec![
                    state(if c == "stop" {
                        "suspended_by_charger"
                    } else {
                        "unavailable"
                    })?,
                    power(0.0)?,
                ],
                "enable" => vec![state("suspended_by_charger")?],
                "set_current_limit" => {
                    let a = num("current_limit");
                    let mut out = vec![Change::Set(need("ev_charger", "current_limit")?, Data::Number(a))];
                    if charging {
                        out.push(power(per_ampere * a)?);
                    }
                    out
                }
                "set_mode" => {
                    let mode = txt("mode");
                    let mut out = vec![Change::Set(need("ev_charger", "mode")?, Data::Text(mode.clone()))];
                    match mode.as_str() {
                        "now" => out.extend([state("charging")?, power(per_ampere * limit)?]),
                        "off" => out.extend([state("suspended_by_charger")?, power(0.0)?]),
                        _ => {}
                    }
                    out
                }
                _ => return Ok(None),
            }
        }
        ("lock", "lock") => vec![Change::Lock("locked".into())],
        ("lock", "unlock") => vec![Change::Lock("unlocked".into())],
        ("siren", "start") => {
            let ms = crate::commands::duration_ms(&p.args, "duration");
            vec![Change::Siren(Some(if ms > 0 { ms } else { SIREN_MS }))]
        }
        ("siren", "stop") => vec![Change::Siren(None)],
        ("alarm_panel", "arm") => vec![Change::Arm(txt("mode"))],
        ("alarm_panel", "disarm") => vec![Change::Disarm],
        // Tuned in: the simulated directory gives the same address again.
        ("radio_station", "tune") => {
            let i = need("radio_station", "url")?;
            vec![Change::Set(i, dev.values[i].data.clone())]
        }
        // A made-up answer at once, and the day's questions and tokens counted.
        ("language_model", "ask") => {
            let prompt = txt("prompt");
            let count = |v: &str, by: f64| -> Result<Change, RpcError> {
                let i = need("language_model", v)?;
                Ok(Change::Set(
                    i,
                    Data::Number(dev.values[i].data.as_f64().unwrap_or(0.0) + by),
                ))
            };
            vec![
                Change::Set(
                    need("language_model", "answer")?,
                    Data::Text(format!(
                        "A simulated answer to: {}",
                        prompt.chars().take(60).collect::<String>()
                    )),
                ),
                count("requests_today", 1.0)?,
                count("input_tokens_today", (prompt.chars().count() / 4 + 40) as f64)?,
                count("output_tokens_today", 12.0)?,
            ]
        }
        // At once: 200, and what it was sent as its answer.
        ("web_request", "request") => vec![
            Change::Set(need("web_request", "last_status")?, Data::Number(200.0)),
            Change::Answer(
                serde_json::json!({ "method": txt("method").to_uppercase(), "path": txt("path"), "body": txt("body") })
                    .to_string(),
            ),
        ],
        // At once: exit code 0, and the input as what it printed.
        ("command_line", "run") => vec![
            Change::Set(need("command_line", "exit_code")?, Data::Number(0.0)),
            Change::Set(
                need("command_line", "output")?,
                Data::Text(format!("ran {}", txt("input")).trim().to_owned()),
            ),
        ],
        // Read again: the simulated address gives the same value.
        ("web_value", "fetch") => {
            let i = need("web_value", "number")?;
            vec![Change::Set(i, dev.values[i].data.clone())]
        }
        // An address played: the address is what plays, until something else is.
        ("media_playback", "play_url") => vec![
            Change::Set(need("media_playback", "title")?, Data::Text(txt("url"))),
            Change::Media(MediaCmd::PlayUrl),
        ],
        ("media_playback", c) => vec![Change::Media(match c {
            "play" => MediaCmd::Play,
            "pause" => MediaCmd::Pause,
            "stop" => MediaCmd::Stop,
            "next" => MediaCmd::Next,
            "previous" => MediaCmd::Previous,
            _ => return Ok(None),
        })],
        ("volume", "set_volume") => vec![Change::Set(
            need("volume", "volume")?,
            Data::Number(num("volume")),
        )],
        ("volume", "mute") => {
            let muted = p.args.get("muted").and_then(Data::as_bool).unwrap_or(true);
            vec![Change::Set(need("volume", "muted")?, Data::Bool(muted))]
        }
        // An appliance's program: it runs, pauses and stops at once.
        ("operational_state", c) => {
            let state = match c {
                "start" | "resume" => "running",
                "pause" => "paused",
                "stop" => "idle",
                _ => return Ok(None),
            };
            let mut out = vec![Change::Set(
                need("operational_state", "state")?,
                Data::Text(state.into()),
            )];
            let program = txt("program");
            if let (true, false, Some(i)) = (
                c == "start",
                program.is_empty(),
                dev.idx("operational_state", "program"),
            ) {
                out.push(Change::Set(i, Data::Text(program)));
            }
            out
        }
        ("vacuum", "clean_rooms") => {
            let (wanted, all) = (txt("rooms"), dev.spec.rooms.clone().unwrap_or_default());
            let rooms: Vec<&str> = wanted.split(',').map(str::trim).filter(|r| !r.is_empty()).collect();
            if let Some(r) = rooms.iter().find(|r| !all.iter().any(|a| a == *r)) {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("its map has no room {r:?}"),
                ));
            }
            if rooms.is_empty() {
                return Err(RpcError::new(code::INVALID_ARGUMENTS, "no room is named"));
            }
            let whole = dev.spec.clean_min.unwrap_or(CLEAN_MIN) * 60.0;
            let s = whole * rooms.len() as f64 / all.len().max(1) as f64;
            vec![Change::Vacuum(VacuumCmd::For(s.max(1.0) as u64))]
        }
        ("vacuum", "set_fan_speed") => vec![Change::Set(
            need("vacuum", "fan_speed")?,
            Data::Text(txt("fan_speed")),
        )],
        ("vacuum", c) => vec![Change::Vacuum(match c {
            "start" => VacuumCmd::Start,
            "pause" => VacuumCmd::Pause,
            "return_to_dock" => VacuumCmd::Return,
            _ => return Ok(None),
        })],
        _ => return Ok(None),
    };
    Ok(Some(changes))
}

/// Starts a ramp from where the value is now.
#[allow(clippy::too_many_arguments)]
pub fn start_ramp(
    dev: &mut SimDevice,
    val: usize,
    to: f64,
    time: RampTime,
    step_ms: u64,
    moving: Option<Moving>,
    now: Instant,
    cause: Option<Cause>,
    out: &mut Effect,
) {
    let round = dev.machine.next(Track::Ramp);
    let from = dev.values[val].num;
    let dist = (to - from).abs();
    let ms = match time {
        RampTime::Total(ms) => ms,
        RampTime::PerPercent(ms) => (dist * ms).round() as i64,
    };
    out.changed.push(val);
    if ms <= 0 || dist < 0.5 {
        dev.ramp = None;
        dev.values[val].set(Data::Number(to));
        if let Some(m) = moving {
            end_moving(dev, m, to, out);
        }
        return;
    }
    let total = Duration::from_millis(ms as u64);
    let step = Duration::from_millis(step_ms.max(100)).min(total);
    if let Some(m) = moving {
        let i = match m {
            Moving::Covering(i) | Moving::Valve(i) => i,
        };
        let s = if to > from { "opening" } else { "closing" };
        dev.values[i].set(Data::Text(s.into()));
        out.changed.push(i);
        out.notes.push(format!("{s} to {to} %"));
    } else {
        out.notes
            .push(format!("and is fading to {to} % over {} s", ms as f64 / 1000.0));
    }
    dev.ramp = Some(Ramp {
        val,
        from,
        to,
        start: now,
        end: now + total,
        step,
        cause,
        moving,
    });
    out.ticks.push((now + step, Track::Ramp, round));
}

fn end_moving(dev: &mut SimDevice, m: Moving, at: f64, out: &mut Effect) {
    let (i, s) = match m {
        Moving::Covering(i) => (i, "stopped"),
        Moving::Valve(i) if at > 0.0 => (i, "open"),
        Moving::Valve(i) => (i, "closed"),
    };
    dev.values[i].set(Data::Text(s.into()));
    out.changed.push(i);
}

/// Where a ramp is now.
fn ramp_at(r: &Ramp, now: Instant) -> (f64, bool) {
    let total = r.end.saturating_duration_since(r.start).as_secs_f64().max(1e-3);
    let done = now.saturating_duration_since(r.start).as_secs_f64() / total;
    if done >= 1.0 {
        (r.to, true)
    } else {
        ((r.from + (r.to - r.from) * done).round(), false)
    }
}

/// Makes a change of the devices in this file. Returns false when the
/// change is not one of theirs.
pub fn apply(
    dev: &mut SimDevice,
    c: &Change,
    now: Instant,
    cause: &Option<Cause>,
    rng: &mut Rng,
    out: &mut Effect,
) -> bool {
    match c {
        Change::Ramp {
            val,
            to,
            time,
            step_ms,
            moving,
        } => start_ramp(
            dev,
            *val,
            to.clamp(0.0, 100.0),
            *time,
            *step_ms,
            *moving,
            now,
            cause.clone(),
            out,
        ),
        Change::Halt { val } => {
            dev.machine.next(Track::Ramp);
            if let Some(r) = dev.ramp.take()
                && r.val == *val
            {
                let (x, _) = ramp_at(&r, now);
                dev.values[*val].set(Data::Number(x));
            }
            out.changed.push(*val);
            set_text(dev, "window_covering", "moving", "stopped", &mut out.changed);
        }
        Change::Arm(mode) => {
            let round = dev.machine.next(Track::Alarm);
            let exit = dev.spec.exit_delay_s.unwrap_or(EXIT_DELAY_S);
            if exit <= 0.0 {
                set_text(dev, "alarm_panel", "state", mode, &mut out.changed);
            } else {
                dev.machine.arm_to = Some(mode.clone());
                set_text(dev, "alarm_panel", "state", "arming", &mut out.changed);
                out.notes
                    .push(format!("and arms as {} in {exit} s", mode.replace('_', " ")));
                out.ticks.push((now + behave::secs(exit), Track::Alarm, round));
            }
        }
        Change::Disarm => {
            dev.machine.next(Track::Alarm);
            dev.machine.arm_to = None;
            set_text(dev, "alarm_panel", "state", "disarmed", &mut out.changed);
        }
        Change::Siren(Some(ms)) => {
            let round = dev.machine.next(Track::Siren);
            set(dev, "siren", "active", Data::Bool(true), &mut out.changed);
            out.notes.push(format!("for {} s", ms / 1000));
            out.ticks.push((
                now + Duration::from_millis((*ms).max(1) as u64),
                Track::Siren,
                round,
            ));
        }
        Change::Siren(None) => {
            dev.machine.next(Track::Siren);
            set(dev, "siren", "active", Data::Bool(false), &mut out.changed);
        }
        Change::Lock(target) => {
            let jam = dev.spec.jam_chance.unwrap_or(0.0);
            if jam > 0.0 && rng.unit() < jam {
                set_text(dev, "lock", "state", "jammed", &mut out.changed);
                out.failure = Some("The simulated lock jammed.".into());
            } else {
                set_text(dev, "lock", "state", target, &mut out.changed);
            }
        }
        Change::Vacuum(cmd) => vacuum(dev, *cmd, now, out),
        Change::Media(cmd) => media(dev, *cmd, now, out),
        _ => return false,
    }
    true
}

fn vacuum(dev: &mut SimDevice, cmd: VacuumCmd, now: Instant, out: &mut Effect) {
    let state = text_of(dev, "vacuum", "state").unwrap_or_default();
    match cmd {
        VacuumCmd::Start | VacuumCmd::For(_) => {
            if num_of(dev, "battery", "level").unwrap_or(100.0) < CLEAN_FROM {
                out.failure = Some("The battery is too low to clean.".into());
                return;
            }
            let full =
                behave::secs(dev.spec.clean_min.unwrap_or(CLEAN_MIN) * 60.0).max(Duration::from_secs(1));
            let left = match (cmd, &*state, dev.machine.clean_left) {
                (VacuumCmd::For(s), _, _) => Duration::from_secs(s.max(1)),
                (_, "paused", Some(l)) if !l.is_zero() => l,
                _ => full,
            };
            let round = dev.machine.next(Track::Vacuum);
            dev.machine.clean_left = Some(left);
            dev.machine.clean_since = Some(now);
            set_text(dev, "vacuum", "state", "cleaning", &mut out.changed);
            out.notes
                .push(format!("for {:.1} min", left.as_secs_f64() / 60.0));
            out.ticks.push((now + left, Track::Vacuum, round));
        }
        VacuumCmd::Pause => {
            if state == "cleaning" || state == "returning" {
                dev.machine.next(Track::Vacuum);
                if let (Some(left), Some(since)) = (dev.machine.clean_left, dev.machine.clean_since) {
                    dev.machine.clean_left = Some(left.saturating_sub(now.saturating_duration_since(since)));
                }
                set_text(dev, "vacuum", "state", "paused", &mut out.changed);
            } else {
                out.changed.extend(dev.idx("vacuum", "state"));
            }
        }
        VacuumCmd::Return => {
            if state == "docked" {
                out.changed.extend(dev.idx("vacuum", "state"));
                return;
            }
            let round = dev.machine.next(Track::Vacuum);
            dev.machine.clean_left = None;
            set_text(dev, "vacuum", "state", "returning", &mut out.changed);
            out.ticks.push((now + RETURN_TIME, Track::Vacuum, round));
        }
    }
}

/// Shows the track it is at, with who made it when that is known.
fn show_track(dev: &mut SimDevice, changed: &mut Vec<usize>) {
    let titles = types::titles(&dev.spec);
    let at = dev.machine.track % titles.len().max(1);
    let t = titles.get(at).cloned().unwrap_or_default();
    set_text(dev, "media_playback", "title", &t, changed);
    if let Some(song) = dev.spec.songs.as_ref().and_then(|s| s.get(at)).cloned() {
        for (of, word) in [("artist", song.artist), ("album", song.album)] {
            set(
                dev,
                "media_playback",
                of,
                word.map_or(Data::Null, Data::Text),
                changed,
            );
        }
    }
}

/// A household's player that stopped names nothing: its next song may be
/// hours away.
fn nothing_on(dev: &mut SimDevice, changed: &mut Vec<usize>) {
    if dev.spec.led {
        for of in ["title", "artist", "album"] {
            set(dev, "media_playback", of, Data::Null, changed);
        }
    }
}

/// The changes that bring a value to what its plan says, as a command
/// would: a blind travels, a player plays, a robot goes out.
pub fn planned(dev: &SimDevice, i: usize, to: &Data) -> Vec<Change> {
    let Some(v) = dev.values.get(i) else {
        return Vec::new();
    };
    let travel = |to: f64, moving: Moving| Change::Ramp {
        val: i,
        to,
        time: RampTime::PerPercent(types::travel_s(&dev.spec) * 10.0),
        step_ms: 1000,
        moving: Some(moving),
    };
    match (v.capability, v.value, to) {
        ("window_covering", "position", Data::Number(n)) => match dev.idx("window_covering", "moving") {
            Some(m) => vec![travel(*n, Moving::Covering(m))],
            None => vec![Change::Set(i, to.clone())],
        },
        ("valve", "level", Data::Number(n)) => match dev.idx("valve", "state") {
            Some(m) => vec![travel(*n, Moving::Valve(m))],
            None => vec![Change::Set(i, to.clone())],
        },
        ("media_playback", "state", Data::Text(s)) => vec![Change::Media(match s.as_str() {
            "playing" => MediaCmd::Play,
            "paused" => MediaCmd::Pause,
            "stopped" => MediaCmd::Stop,
            _ => MediaCmd::Off,
        })],
        ("vacuum", "state", Data::Text(s)) => vec![Change::Vacuum(if s == "cleaning" {
            VacuumCmd::Start
        } else {
            VacuumCmd::Return
        })],
        ("onoff", "on", Data::Bool(on)) if dev.spec.ty.is_media() => {
            vec![Change::Media(if *on { MediaCmd::Play } else { MediaCmd::Off })]
        }
        _ => vec![Change::Set(i, to.clone())],
    }
}

/// Carbon dioxide a room settles at with people in it, and without.
pub fn co2_with(near: bool) -> f64 {
    if near { 1080.0 } else { 460.0 }
}

/// Ends what is on its way at once: a blind is where it was going, a lamp
/// as bright as it was to be, an alarm that was arming is armed, a siren
/// is silent, a robot in its dock.
pub fn arrive(dev: &mut SimDevice) {
    let mut out = Effect::default();
    if let Some(r) = dev.ramp.take() {
        dev.machine.next(Track::Ramp);
        dev.values[r.val].set(Data::Number(r.to));
        if let Some(m) = r.moving {
            end_moving(dev, m, r.to, &mut out);
        }
    }
    if let Some(to) = dev.machine.arm_to.take() {
        dev.machine.next(Track::Alarm);
        set_text(dev, "alarm_panel", "state", &to, &mut out.changed);
    }
    if bool_of(dev, "siren", "active") == Some(true) {
        dev.machine.next(Track::Siren);
    }
    if text_of(dev, "vacuum", "state").as_deref() != Some("docked") {
        dev.machine.next(Track::Vacuum);
        dev.machine.clean_left = None;
    }
    settle(dev);
}

/// Has a value be what its plan has said for `for_ms`, without the way
/// there. `tick` takes the timers of what goes on from here: the robot's
/// round that is under way, a player's tracks.
pub fn stand(
    dev: &mut SimDevice,
    i: usize,
    to: Data,
    for_ms: i64,
    now: Instant,
    tick: &mut dyn FnMut(Instant, Track, u32),
) {
    let Some((capability, value)) = dev.values.get(i).map(|v| (v.capability, v.value)) else {
        return;
    };
    let mut out = Effect::default();
    match (capability, value) {
        ("vacuum", "state") => {
            let round = round_s(dev);
            let gone = for_ms as f64 / 1000.0;
            let cleans = to.as_str() == Some("cleaning");
            if let Some(b) = dev.idx("battery", "level") {
                let used = |s: f64| charge_a_minute("cleaning", dev) * s / 60.0;
                let level = match cleans {
                    false => 100.0,
                    true if gone < round => 100.0 + used(gone),
                    true => 100.0 + used(round) + charge_a_minute("docked", dev) * (gone - round) / 60.0,
                };
                dev.values[b].set_num(level.clamp(0.0, 100.0));
                dev.values[b].last = now;
            }
            if cleans && round - gone > 60.0 {
                vacuum(dev, VacuumCmd::For((round - gone) as u64), now, &mut out);
            } else {
                dev.values[i].set(Data::Text("docked".into()));
            }
        }
        ("media_playback", "state") | ("onoff", "on") if dev.spec.ty.is_media() => {
            let plays = to.as_str() == Some("playing") || to.as_bool() == Some(true);
            let played = text_of(dev, "media_playback", "state").as_deref() == Some("playing");
            if plays == played {
                dev.values[i].set(to);
            } else {
                for c in planned(dev, i, &to) {
                    if let Change::Media(cmd) = c {
                        media(dev, cmd, now, &mut out);
                    }
                }
            }
        }
        ("valve", "level") => {
            let open = to.as_f64().unwrap_or(0.0) > 0.0;
            dev.values[i].set(to);
            let s = if open { "open" } else { "closed" };
            set_text(dev, "valve", "state", s, &mut out.changed);
        }
        _ => dev.values[i].set(to),
    }
    for (at, track, round) in out.ticks {
        tick(at, track, round);
    }
}

/// Has a room's thermostat go with the season: when its household no longer
/// heats, it is switched off, and on again when it does. What someone sets
/// in between stays. Returns what changed.
pub fn season(dev: &mut SimDevice, rests: bool) -> Option<usize> {
    let was = std::mem::replace(&mut dev.rests, rests);
    let a = dev.idx("thermostat", "action")?;
    let m = dev.idx("thermostat", "mode")?;
    if was == rests || !matches!(dev.values[a].behaviour, Behaviour::Action) {
        return None;
    }
    let off = dev.values[m].data.as_str() == Some("off");
    let heats = dev.values[m].data.as_str() == Some("heat");
    // One that is off as the season begins was switched off for it, before a
    // restart.
    let rested = std::mem::replace(&mut dev.rested, rests && (off || heats));
    let to = match rests {
        true if heats => "off",
        false if off && rested => "heat",
        _ => return None,
    };
    dev.values[m].set(Data::Text(to.into()));
    Some(m)
}

/// Has a room with a thermostat be as warm as it is at the moment the clock
/// was set to: about what it is heated to, or what it is without heating.
pub fn stand_room(dev: &mut SimDevice, i: usize, unheated: Option<f64>) {
    // Whatever was set on it since is gone: it heats in the season for it.
    (dev.rests, dev.rested) = (unheated.is_none(), true);
    season(dev, unheated.is_some());
    let x = dev.values[i].num;
    let target = num_of(dev, "thermostat", "setpoint").unwrap_or(x);
    dev.values[i].set_num(unheated.unwrap_or_else(|| x.clamp(target - 0.2, target + 0.3)));
}

/// What a robot vacuum's battery gains or loses in a minute, in percent.
fn charge_a_minute(state: &str, dev: &SimDevice) -> f64 {
    match state {
        // A long round is what one charge lasts for.
        "cleaning" => -(4200.0 / round_s(dev).max(1.0)).min(3.0),
        "returning" => -1.0,
        "docked" => 2.0,
        _ => -0.1,
    }
}

/// How long a robot vacuum's round takes, in seconds.
pub fn round_s(dev: &SimDevice) -> f64 {
    dev.spec.clean_min.unwrap_or(CLEAN_MIN) * 60.0
}

/// A player whose plan has it playing from the start shows its track.
pub fn begin(dev: &mut SimDevice) {
    let mut sink = Vec::new();
    if dev.spec.ty.is_media()
        && text_of(dev, "media_playback", "state").as_deref() == Some("playing")
        && dev
            .idx("media_playback", "title")
            .is_some_and(|i| dev.values[i].data.is_null())
    {
        set(dev, "onoff", "on", Data::Bool(true), &mut sink);
        show_track(dev, &mut sink);
    }
}

fn media(dev: &mut SimDevice, cmd: MediaCmd, now: Instant, out: &mut Effect) {
    let ty = dev.spec.ty;
    let titles = types::titles(&dev.spec);
    let n = titles.len().max(1);
    let cmd = match cmd {
        MediaCmd::Toggle if bool_of(dev, "onoff", "on") == Some(true) => MediaCmd::Off,
        MediaCmd::Toggle => MediaCmd::Play,
        c => c,
    };
    let playing = text_of(dev, "media_playback", "state").as_deref() == Some("playing");
    let mut retick = false;
    match cmd {
        MediaCmd::Play | MediaCmd::PlayUrl => {
            set(dev, "onoff", "on", Data::Bool(true), &mut out.changed);
            set_text(dev, "media_playback", "state", "playing", &mut out.changed);
            if dev
                .idx("media_playback", "title")
                .is_some_and(|i| dev.values[i].data.is_null())
            {
                show_track(dev, &mut out.changed);
            } else {
                out.changed.extend(dev.idx("media_playback", "title"));
            }
            if cmd == MediaCmd::PlayUrl {
                // A track that was playing does not move on over the address,
                // whose maker nobody knows.
                dev.machine.next(Track::Media);
                for of in ["artist", "album"] {
                    set(dev, "media_playback", of, Data::Null, &mut out.changed);
                }
            }
            retick = cmd == MediaCmd::Play;
        }
        MediaCmd::Pause | MediaCmd::Stop => {
            dev.machine.next(Track::Media);
            let s = if cmd == MediaCmd::Pause {
                "paused"
            } else {
                "stopped"
            };
            set_text(dev, "media_playback", "state", s, &mut out.changed);
            if cmd == MediaCmd::Stop {
                nothing_on(dev, &mut out.changed);
            }
        }
        MediaCmd::Next | MediaCmd::Previous => {
            dev.machine.track = if cmd == MediaCmd::Next {
                (dev.machine.track + 1) % n
            } else {
                (dev.machine.track + n - 1) % n
            };
            show_track(dev, &mut out.changed);
            retick = playing;
        }
        MediaCmd::Off | MediaCmd::Toggle => {
            dev.machine.next(Track::Media);
            set(dev, "onoff", "on", Data::Bool(false), &mut out.changed);
            set_text(dev, "media_playback", "state", "off", &mut out.changed);
            nothing_on(dev, &mut out.changed);
        }
    }
    // A TV stays on its channel; a speaker moves on to the next track.
    if retick && ty != DeviceType::Tv {
        let round = dev.machine.next(Track::Media);
        out.ticks.push((now + TRACK_TIME, Track::Media, round));
    }
}

/// What is due on a track. Returns the values that changed, the cause to
/// report them with, and when the track is due again.
pub fn tick(dev: &mut SimDevice, track: Track, now: Instant) -> (Vec<usize>, Option<Cause>, Option<Instant>) {
    let mut out = Effect::default();
    let mut cause = None;
    let mut next = None;
    match track {
        Track::Ramp => {
            let Some(r) = dev.ramp.clone() else {
                return (Vec::new(), None, None);
            };
            let (x, done) = ramp_at(&r, now);
            dev.values[r.val].set(Data::Number(x));
            out.changed.push(r.val);
            cause = r.cause.clone();
            if done {
                dev.ramp = None;
                if let Some(m) = r.moving {
                    end_moving(dev, m, r.to, &mut out);
                }
            } else {
                next = Some((now + r.step).min(r.end));
            }
        }
        Track::Alarm => {
            if text_of(dev, "alarm_panel", "state").as_deref() == Some("arming") {
                let to = dev.machine.arm_to.take().unwrap_or_else(|| "armed_away".into());
                set_text(dev, "alarm_panel", "state", &to, &mut out.changed);
            }
        }
        Track::Siren => set(dev, "siren", "active", Data::Bool(false), &mut out.changed),
        Track::Vacuum => match text_of(dev, "vacuum", "state").as_deref() {
            Some("cleaning") => {
                dev.machine.clean_left = None;
                set_text(dev, "vacuum", "state", "returning", &mut out.changed);
                next = Some(now + RETURN_TIME);
            }
            Some("returning") => set_text(dev, "vacuum", "state", "docked", &mut out.changed),
            _ => {}
        },
        Track::Media => {
            if text_of(dev, "media_playback", "state").as_deref() == Some("playing") {
                let n = types::titles(&dev.spec).len().max(1);
                dev.machine.track = (dev.machine.track + 1) % n;
                show_track(dev, &mut out.changed);
                next = Some(now + TRACK_TIME);
            }
        }
    }
    (out.changed, cause, next)
}

/// Moves a value whose behaviour is one of this file's. Returns false
/// when it is not. `unheated` is how warm the rooms are in the season
/// nobody heats them.
pub fn moves(
    dev: &mut SimDevice,
    i: usize,
    now: Instant,
    place: &Place,
    unheated: Option<f64>,
    rng: &mut Rng,
) -> bool {
    let b = dev.values[i].behaviour.clone();
    if !matches!(
        b,
        Behaviour::Room { .. } | Behaviour::Purify | Behaviour::Co2 | Behaviour::Charge
    ) {
        return false;
    }
    let dt = now.saturating_duration_since(dev.values[i].last).as_secs_f64();
    let pinned = dev.values[i].pinned_until.is_some_and(|p| p > now);
    if !pinned {
        let now_ms = crate::clock::now_ms();
        let x = dev.values[i].num;
        let n = match b {
            Behaviour::Room { ambient, rate } => {
                let noise = rng.range(-0.02, 0.02);
                match text_of(dev, "thermostat", "action").as_deref() {
                    Some("heating") => x + rate * dt / 3600.0 + noise,
                    Some("cooling") => x - rate * dt / 3600.0 + noise,
                    _ => {
                        let amb = unheated.unwrap_or_else(|| {
                            behave::daily(ambient[0], ambient[1], 15.0, now_ms, place.longitude)
                        });
                        x + (amb - x) * (1.0 - (-dt / 7200.0).exp()) + noise
                    }
                }
            }
            Behaviour::Purify => {
                let on = bool_of(dev, "onoff", "on").unwrap_or(false);
                let speed = num_of(dev, "fan", "speed").unwrap_or(50.0).max(10.0);
                let (target, tau) = if on {
                    (3.0, 600.0 * 100.0 / speed)
                } else {
                    (18.0, 3600.0)
                };
                (target + (x - target) * (-dt / tau).exp() + rng.range(-0.3, 0.3)).max(0.0)
            }
            Behaviour::Co2 => {
                let target = match dev.near {
                    Some(near) => co2_with(near),
                    None => co2_target(behave::solar_hour(now_ms, place.longitude)),
                };
                (target + (x - target) * (-dt / 1800.0).exp() + rng.range(-8.0, 8.0)).clamp(400.0, 5000.0)
            }
            Behaviour::Charge => {
                let state = text_of(dev, "vacuum", "state").unwrap_or_default();
                let per_min = charge_a_minute(&state, dev);
                (x + per_min * dt / 60.0).clamp(0.0, 100.0)
            }
            _ => x,
        };
        dev.values[i].set_num(n);
    }
    dev.values[i].last = now;
    true
}

/// Carbon dioxide a room settles at over the day: people up in the
/// morning, away during the day, home in the evening, asleep at night.
pub fn co2_target(hour: f64) -> f64 {
    match hour {
        h if (7.0..9.0).contains(&h) => 800.0,
        h if (9.0..17.0).contains(&h) => 450.0,
        h if (17.0..23.0).contains(&h) => 1150.0,
        _ => 950.0,
    }
}

const LEVELS: [&str; 6] = ["good", "fair", "moderate", "poor", "very_poor", "extremely_poor"];

fn grade(v: f64, steps: [f64; 5]) -> usize {
    steps.iter().position(|s| v < *s).unwrap_or(5)
}

/// What a thermostat does, from its mode, setpoint and the room.
pub fn action_for(on: bool, mode: &str, setpoint: f64, t: f64, now: &str) -> &'static str {
    if !on {
        return "idle";
    }
    let heat = || {
        if t < setpoint - HYSTERESIS {
            "heating"
        } else if t >= setpoint {
            "idle"
        } else if now == "heating" {
            "heating"
        } else {
            "idle"
        }
    };
    let cool = || {
        if t > setpoint + HYSTERESIS {
            "cooling"
        } else if t <= setpoint {
            "idle"
        } else if now == "cooling" {
            "cooling"
        } else {
            "idle"
        }
    };
    match mode {
        "heat" => heat(),
        "cool" | "dry" => cool(),
        "auto" if t < setpoint => heat(),
        "auto" => cool(),
        "fan_only" => "fan",
        _ => "idle",
    }
}

/// Brings the values that follow others up to date: what a thermostat is
/// doing, coarse particles, the air quality. Returns those that changed.
pub fn derived(dev: &mut SimDevice) -> Vec<usize> {
    let mut out = Vec::new();
    if let Some(a) = dev.idx("thermostat", "action")
        && matches!(dev.values[a].behaviour, Behaviour::Action)
    {
        let on = bool_of(dev, "onoff", "on").unwrap_or(true);
        let mode = text_of(dev, "thermostat", "mode").unwrap_or_default();
        let sp = num_of(dev, "thermostat", "setpoint").unwrap_or(21.0);
        let t = dev
            .idx("temperature_measurement", "temperature")
            .map(|i| dev.values[i].num)
            .unwrap_or(sp);
        let now = text_of(dev, "thermostat", "action").unwrap_or_default();
        let next = match action_for(on, &mode, sp, t, &now) {
            "heating" if dev.rests && sp <= WARMEST_TARGET => "idle",
            next => next,
        };
        if now != next {
            dev.values[a].set(Data::Text(next.into()));
            out.push(a);
        }
    }
    if let (Some(p10), Some(p25)) = (
        dev.idx("pm10_measurement", "pm10"),
        dev.idx("pm25_measurement", "pm25"),
    ) && matches!(dev.values[p10].behaviour, Behaviour::Pm10)
    {
        let before = dev.values[p10].data.clone();
        let n = dev.values[p25].num * 1.35;
        dev.values[p10].set_num(n);
        if dev.values[p10].data != before {
            out.push(p10);
        }
    }
    if let Some(q) = dev.idx("air_quality", "level")
        && matches!(dev.values[q].behaviour, Behaviour::Quality)
    {
        let mut worst = 0;
        if let Some(c) = num_of(dev, "co2_measurement", "co2") {
            worst = worst.max(grade(c, [800.0, 1000.0, 1400.0, 2000.0, 5000.0]));
        }
        if let Some(p) = num_of(dev, "pm25_measurement", "pm25") {
            worst = worst.max(grade(p, [10.0, 25.0, 50.0, 75.0, 150.0]));
        }
        if let Some(v) = num_of(dev, "tvoc_measurement", "tvoc") {
            worst = worst.max(grade(v, [0.3, 0.5, 1.0, 3.0, 10.0]));
        }
        let level = Data::Text(LEVELS[worst].into());
        if dev.values[q].data != level {
            dev.values[q].set(level);
            out.push(q);
        }
    }
    out
}

/// Ends work that a restart cut short: a covering or valve stops where it
/// is, an alarm that was arming is disarmed, a siren is silent, a robot
/// vacuum is on its dock.
pub fn settle(dev: &mut SimDevice) {
    let mut sink = Vec::new();
    if matches!(
        text_of(dev, "window_covering", "moving").as_deref(),
        Some("opening" | "closing")
    ) {
        set_text(dev, "window_covering", "moving", "stopped", &mut sink);
    }
    if matches!(
        text_of(dev, "valve", "state").as_deref(),
        Some("opening" | "closing")
    ) {
        let open = num_of(dev, "valve", "level").unwrap_or(0.0) > 0.0;
        set_text(
            dev,
            "valve",
            "state",
            if open { "open" } else { "closed" },
            &mut sink,
        );
    }
    if matches!(
        text_of(dev, "alarm_panel", "state").as_deref(),
        Some("arming" | "pending")
    ) {
        set_text(dev, "alarm_panel", "state", "disarmed", &mut sink);
    }
    if bool_of(dev, "siren", "active") == Some(true) {
        set(dev, "siren", "active", Data::Bool(false), &mut sink);
    }
    if matches!(
        text_of(dev, "vacuum", "state").as_deref(),
        Some("cleaning" | "returning" | "paused")
    ) {
        set_text(dev, "vacuum", "state", "docked", &mut sink);
    }
}

/// Whether a player is playing tracks that move on by themselves.
pub fn plays_tracks(dev: &SimDevice) -> bool {
    dev.spec.ty != DeviceType::Tv
        && dev.spec.ty.is_media()
        && text_of(dev, "media_playback", "state").as_deref() == Some("playing")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thermostat_heats_with_some_slack() {
        assert_eq!(action_for(true, "heat", 21.0, 19.0, "idle"), "heating");
        assert_eq!(action_for(true, "heat", 21.0, 20.9, "heating"), "heating");
        assert_eq!(action_for(true, "heat", 21.0, 20.9, "idle"), "idle");
        assert_eq!(action_for(true, "heat", 21.0, 21.0, "heating"), "idle");
        assert_eq!(action_for(true, "off", 21.0, 15.0, "heating"), "idle");
        assert_eq!(action_for(false, "cool", 21.0, 28.0, "idle"), "idle");
        assert_eq!(action_for(true, "cool", 24.0, 26.0, "idle"), "cooling");
        assert_eq!(action_for(true, "auto", 22.0, 18.0, "idle"), "heating");
        assert_eq!(action_for(true, "auto", 22.0, 26.0, "idle"), "cooling");
        assert_eq!(action_for(true, "fan_only", 22.0, 26.0, "idle"), "fan");
    }

    #[test]
    fn people_at_home_raise_the_co2() {
        assert!(co2_target(20.0) > co2_target(12.0) + 500.0);
        assert!(co2_target(3.0) > co2_target(12.0));
        assert_eq!(grade(450.0, [800.0, 1000.0, 1400.0, 2000.0, 5000.0]), 0);
        assert_eq!(grade(1200.0, [800.0, 1000.0, 1400.0, 2000.0, 5000.0]), 2);
        assert_eq!(grade(9000.0, [800.0, 1000.0, 1400.0, 2000.0, 5000.0]), 5);
    }
}
