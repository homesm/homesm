//! The `reconnect` conversation: bringing back a device that does not
//! answer, one conversation for every kind of device, each waiting its own
//! way (`docs/development/simulated-module.md`, "Reconnecting a device").
//! A simulated person does what the steps say: a device taken offline
//! answers a few seconds into the wait; one out of reach never does, and
//! the wait ends with "Open again"; for one that broke, a different device
//! answers.

use std::time::Duration;

use homesm_protocol::{Choice, RpcError, SetupFlow, SetupStartParams, SetupStep, Step, code, purpose};
use serde_json::{Map, Value};
use tokio::time::Instant;

use crate::home::DeviceSpec;
use crate::setup::{State, picked};
use crate::sim::{Gone, Report, Sim, unique_id};
use crate::types::DeviceType;

pub const FLOW: &str = "reconnect";
const TITLE: &str = "Reconnect a device";
/// One wait, as long as the person gives it at a time: 4 minutes (a Zigbee
/// network is opened for at most 254 s at a time).
pub const WAIT: Duration = Duration::from_secs(240);
/// When a device that can come back answers after a wait starts: the
/// simulated person switched it off and on again.
pub const ANSWERS_AFTER: Duration = Duration::from_secs(6);
/// The time left is told every minute.
const TELL: Duration = Duration::from_secs(60);

/// The conversation, for `hello`: for every device of the module.
pub fn flow() -> SetupFlow {
    SetupFlow::new(FLOW, TITLE).purpose(purpose::RECONNECT)
}

/// A moment of a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Wake {
    /// The device, or another one, answers.
    Answer,
    /// The time left is told.
    Tell,
    /// The wait ends.
    End,
}

/// Where a reconnect conversation stands.
#[derive(Debug, Clone)]
pub(crate) struct Attempt {
    pub dev: String,
    /// The wait it is in; each "Open again" is the next.
    pub round: u32,
    pub ends: Instant,
    pub waiting: bool,
    /// Its end, once it ended, answered again to anyone who asks.
    pub done: Option<Box<Step>>,
}

/// How the device is reached, which decides what the steps say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Zigbee,
    Bluetooth,
    Wifi,
    Other,
}

fn way(spec: &DeviceSpec) -> Way {
    match spec.network.as_deref() {
        Some(n) if crate::networks::is_zigbee(n) => Way::Zigbee,
        Some(crate::networks::BLUETOOTH) => Way::Bluetooth,
        Some("lan") => Way::Wifi,
        _ if spec.id.starts_with("wifi_") => Way::Wifi,
        _ => Way::Other,
    }
}

/// How the model is reset, as a maker's manual says it.
fn reset(ty: DeviceType) -> &'static str {
    match ty {
        DeviceType::ColorLamp | DeviceType::WhiteLamp | DeviceType::DimmableLamp | DeviceType::LedStrip => {
            "switch it off and on 5 times, a second each, until it blinks"
        }
        _ if ty.has_battery() => "hold its button for 5 seconds until its light blinks",
        _ => "hold its button for 10 seconds until its light blinks fast",
    }
}

/// "4 minutes", "1 minute", "less than a minute": the time left, to the
/// nearest minute (a timer that fires a moment late still says "1 minute").
fn left(d: Duration) -> String {
    let secs = d.as_millis().div_ceil(1000);
    if secs < 60 {
        return "less than a minute".into();
    }
    match (secs + 30) / 60 {
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

fn waiting_step(label: &str, spec: &DeviceSpec, time_left: Duration) -> Step {
    let power = if spec.ty.has_battery() {
        "Take its battery out and put it back, or put in a new one."
    } else {
        "Switch it off at the wall and on again."
    };
    let text = match way(spec) {
        Way::Zigbee => format!(
            "The Zigbee network is open for it for {}. {power} If it does not come back, reset it: {}.",
            left(time_left),
            reset(spec.ty)
        ),
        Way::Bluetooth => format!(
            "Listening for it through everything that listens, for {}. Bring it closer, or put in a new battery.",
            left(time_left)
        ),
        Way::Wifi => format!(
            "Searching the home network for it by its hardware address, also at a new address, for {}. {power} Check that it is on your Wi-Fi.",
            left(time_left)
        ),
        Way::Other => format!("Waiting for it to answer, for {}. {power}", left(time_left)),
    };
    // Waiting has no per cent done: the text says how long it waits.
    let mut step = Step::progress(format!("Waiting for “{label}”"), Some(text), 0.0);
    step.progress = None;
    step
}

fn not_back_step(label: &str, spec: &DeviceSpec) -> Step {
    let (text, again) = match way(spec) {
        Way::Zigbee => (
            "The network is closed again. Check that it has power and is not too far from the hub, then open it again.",
            "Open again",
        ),
        Way::Bluetooth => (
            "Bring it closer or put in a new battery, then listen again.",
            "Listen again",
        ),
        Way::Wifi => (
            "Check that it has power and is on your Wi-Fi, then search again.",
            "Search again",
        ),
        Way::Other => ("Check that it has power, then try again.", "Try again"),
    };
    Step::choice(
        format!("“{label}” did not come back"),
        Some(text.into()),
        vec![
            Choice::new("again", again).text(format!("For {} more", left(WAIT))),
            Choice::new("stop", "Stop"),
        ],
    )
}

impl Sim {
    /// Starts the conversation for the device the core names.
    pub(crate) fn reconnect_start(&mut self, p: &SetupStartParams) -> Result<SetupStep, RpcError> {
        let Some(id) = p.device_id() else {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(
                    "Which device?",
                    Some("This is started from a device that does not answer, on its page.".into()),
                ),
            ));
        };
        let key = self.key_of(id)?;
        let Some(d) = self.devices.get(&key) else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        };
        if d.generated {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "a generated sensor is made by number and is not reconnected",
            ));
        }
        if self.network_down(d) {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(
                    "Its network is stopped",
                    Some("Start the network on its page; the device comes back with it.".into()),
                ),
            ));
        }
        if d.online && d.gone == Gone::No {
            let step = Step::done(
                format!("“{}” answers", d.label()),
                Some("It is connected.".into()),
            )
            .device(id);
            let flow = self.open(State::Reconnect(Attempt {
                dev: id.to_owned(),
                round: 0,
                ends: Instant::now(),
                waiting: false,
                done: Some(Box::new(step.clone())),
            }));
            return Ok(SetupStep::new(flow, step));
        }
        let flow = self.open(State::Reconnect(Attempt {
            dev: id.to_owned(),
            round: 0,
            ends: Instant::now(),
            waiting: false,
            done: None,
        }));
        let step = self.wait(&flow, id.to_owned(), 1);
        Ok(SetupStep::new(flow, step))
    }

    /// Starts wait `round`: its timers, and the step that says what to do.
    fn wait(&mut self, flow: &str, dev: String, round: u32) -> Step {
        let now = Instant::now();
        let ends = now + WAIT;
        let comes_back = self
            .by_id
            .get(&dev)
            .and_then(|k| self.devices.get(k))
            .is_some_and(|d| d.gone != Gone::OutOfReach);
        if comes_back {
            self.reconnect_at(now + ANSWERS_AFTER, flow, round, Wake::Answer);
        }
        let mut at = now + TELL;
        while at < ends {
            self.reconnect_at(at, flow, round, Wake::Tell);
            at += TELL;
        }
        self.reconnect_at(ends, flow, round, Wake::End);
        let step = self.waiting(&dev, WAIT);
        self.keep(
            flow,
            State::Reconnect(Attempt {
                dev,
                round,
                ends,
                waiting: true,
                done: None,
            }),
        );
        step
    }

    fn waiting(&self, dev: &str, time_left: Duration) -> Step {
        match self.by_id.get(dev).and_then(|k| self.devices.get(k)) {
            Some(d) => waiting_step(&d.label(), &d.spec, time_left),
            None => Step::error("The device is gone", Some("It was removed meanwhile.".into())),
        }
    }

    /// The person's answer to a step of the conversation.
    pub(crate) fn reconnect_step(&mut self, flow: &str, a: Attempt, input: &Map<String, Value>) -> Step {
        if let Some(done) = &a.done {
            let step = Step::clone(done);
            self.keep(flow, State::Reconnect(a));
            return step;
        }
        if a.waiting {
            let step = self.waiting(&a.dev, a.ends.saturating_duration_since(Instant::now()));
            self.keep(flow, State::Reconnect(a));
            return step;
        }
        let spec = self
            .by_id
            .get(&a.dev)
            .and_then(|k| self.devices.get(k))
            .map(|d| (d.label(), d.spec.clone()));
        let Some((label, spec)) = spec else {
            return Step::error("The device is gone", Some("It was removed meanwhile.".into()));
        };
        match picked(input).as_deref() {
            Some("again") => self.wait(flow, a.dev.clone(), a.round + 1),
            Some("stop") => {
                let step = Step::done(
                    "Not reconnected",
                    Some(format!(
                        "“{label}” did not answer. When it has power again, reconnect it from its page."
                    )),
                );
                self.keep(
                    flow,
                    State::Reconnect(Attempt {
                        done: Some(Box::new(step.clone())),
                        ..a
                    }),
                );
                step
            }
            _ => {
                self.keep(flow, State::Reconnect(a));
                not_back_step(&label, &spec)
            }
        }
    }

    /// A moment of a wait has come.
    pub(crate) async fn reconnect_wake(&mut self, flow: &str, round: u32, wake: Wake) {
        let Some(State::Reconnect(a)) = self.flow_state(flow) else {
            return;
        };
        if a.round != round || !a.waiting || a.done.is_some() {
            return;
        }
        let Some(key) = self.by_id.get(&a.dev).copied() else {
            return;
        };
        let Some((label, spec, gone)) = self
            .devices
            .get(&key)
            .map(|d| (d.label(), d.spec.clone(), d.gone.clone()))
        else {
            return;
        };
        let step = match wake {
            Wake::Tell => self.waiting(&a.dev, a.ends.saturating_duration_since(Instant::now())),
            Wake::End => {
                self.keep(flow, State::Reconnect(Attempt { waiting: false, ..a }));
                not_back_step(&label, &spec)
            }
            Wake::Answer => {
                let step = match gone {
                    Gone::Broken { new } => match self.another(&spec, new).await {
                        Ok((id, title)) => Step::done(
                            "A different device answered",
                            Some(format!(
                                "A new {title} joined instead of “{label}”. If it takes its place, put it in its place: its name, room, rules and history stay."
                            )),
                        )
                        .device(id),
                        Err(e) => Step::error("Nothing answered", Some(e)),
                    },
                    _ => {
                        self.back(key, Report::All);
                        if let Some(d) = self.devices.get_mut(&key) {
                            d.gone = Gone::No;
                        }
                        Step::done(
                            format!("“{label}” is back"),
                            Some("It answers again; its name, room, rules and history are as they were.".into()),
                        )
                        .device(a.dev.clone())
                    }
                };
                self.keep(
                    flow,
                    State::Reconnect(Attempt {
                        waiting: false,
                        done: Some(Box::new(step.clone())),
                        ..a
                    }),
                );
                step
            }
        };
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    /// The device that answers in place of a broken one: the one the fault
    /// brought for it while it is there, else a new one of its type that
    /// joins now. Its id and what it is.
    async fn another(
        &mut self,
        spec: &DeviceSpec,
        brought: Option<String>,
    ) -> Result<(String, String), String> {
        let title = spec.ty.title().to_lowercase();
        if let Some(id) = brought.filter(|id| self.by_id.contains_key(id)) {
            return Ok((id, title));
        }
        let id = unique_id(&format!("{} new", spec.id), &self.taken_ids());
        let mut new = spec.clone();
        new.id = id.clone();
        new.label = None;
        new.room = None;
        self.add_listed(vec![new]).await?;
        self.report_health();
        Ok((id, title))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::sim::Action;
    use homesm_protocol::StepKind;
    use serde_json::json;

    fn sim() -> Sim {
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let dir = std::env::temp_dir().join(format!("homesm-sim-reconnect-{}", homesm_base::ids::random(8)));
        Sim::new(&dir, notifier)
    }

    async fn with(s: &mut Sim, ty: DeviceType, id: &str, network: Option<&str>) -> u32 {
        let mut spec = DeviceSpec::new(ty, id, id, None);
        spec.network = network.map(str::to_owned);
        s.add_listed(vec![spec]).await.unwrap();
        s.by_id[id]
    }

    fn start(s: &mut Sim, dev: &str) -> SetupStep {
        s.reconnect_start(&SetupStartParams::new(FLOW).device(dev))
            .unwrap()
    }

    /// Lets the simulation run `secs` seconds, its timers and the moments of
    /// its waits.
    async fn pass(s: &mut Sim, secs: u64) {
        for _ in 0..secs {
            tokio::time::advance(Duration::from_secs(1)).await;
            s.fire();
            while let Some((flow, round, wake)) = s.reconnecting.pop() {
                s.reconnect_wake(&flow, round, wake).await;
            }
        }
    }

    fn answer(s: &mut Sim, flow: &str, v: Value) -> Step {
        let Some(State::Reconnect(a)) = s.flow_state(flow) else {
            panic!("no conversation {flow}");
        };
        s.reconnect_step(flow, a, v.as_object().unwrap())
    }

    fn attempt(s: &Sim, flow: &str) -> Attempt {
        match s.flow_state(flow) {
            Some(State::Reconnect(a)) => a,
            _ => panic!("no conversation {flow}"),
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_device_taken_offline_comes_back_during_the_wait() {
        let mut s = sim();
        let plug = with(&mut s, DeviceType::Plug, "kettle", None).await;
        s.act(
            Action::Offline {
                dev: Some("kettle".into()),
                seconds: None,
                stay: false,
            },
            None,
        )
        .await
        .unwrap();
        let first = start(&mut s, "kettle");
        assert_eq!(first.step.kind, StepKind::Progress);
        assert!(
            first.step.text.as_deref().unwrap().contains("4 minutes"),
            "{first:?}"
        );
        pass(&mut s, ANSWERS_AFTER.as_secs()).await;
        let a = attempt(&s, &first.flow_id);
        let done = a.done.unwrap();
        assert_eq!(
            (done.kind, done.device.as_deref()),
            (StepKind::Done, Some("kettle"))
        );
        assert!(s.devices[&plug].online);
        // Asked again, the end is the same.
        let again = answer(&mut s, &first.flow_id, json!({}));
        assert_eq!(again.device.as_deref(), Some("kettle"));
        // A device that answers already is done at once.
        let now = start(&mut s, "kettle");
        assert_eq!(
            (now.step.kind, now.step.device.as_deref()),
            (StepKind::Done, Some("kettle"))
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn one_out_of_reach_ends_the_wait_and_is_opened_again_by_the_person() {
        let mut s = sim();
        with(&mut s, DeviceType::WhiteLamp, "lamp", Some("zigbee")).await;
        s.act(
            Action::Offline {
                dev: Some("lamp".into()),
                seconds: None,
                stay: true,
            },
            None,
        )
        .await
        .unwrap();
        let first = start(&mut s, "lamp");
        let text = first.step.text.clone().unwrap();
        assert!(
            text.contains("Zigbee network is open") && text.contains("5 times"),
            "{text}"
        );
        pass(&mut s, 61).await;
        assert!(attempt(&s, &first.flow_id).waiting);
        let wait = answer(&mut s, &first.flow_id, json!({}));
        assert!(wait.text.unwrap().contains("3 minutes"));
        pass(&mut s, WAIT.as_secs()).await;
        let a = attempt(&s, &first.flow_id);
        assert!(!a.waiting && a.done.is_none(), "the wait ended without it");
        let not_back = answer(&mut s, &first.flow_id, json!({}));
        assert_eq!(not_back.kind, StepKind::Choice);
        assert_eq!(not_back.choices.unwrap()[0].title, "Open again");
        let again = answer(&mut s, &first.flow_id, json!({"choice": "again"}));
        assert_eq!(again.kind, StepKind::Progress);
        assert_eq!(attempt(&s, &first.flow_id).round, 2);
        let stop = {
            pass(&mut s, WAIT.as_secs()).await;
            answer(&mut s, &first.flow_id, json!({"choice": "stop"}))
        };
        assert_eq!((stop.kind, stop.device), (StepKind::Done, None));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn for_a_broken_device_a_different_one_answers() {
        let mut s = sim();
        with(&mut s, DeviceType::Plug, "heater", Some("zigbee")).await;
        s.act(
            Action::Replacement {
                dev: "heater".into(),
                ty: None,
            },
            None,
        )
        .await
        .unwrap();
        let first = start(&mut s, "heater");
        pass(&mut s, ANSWERS_AFTER.as_secs()).await;
        let done = attempt(&s, &first.flow_id).done.unwrap();
        assert_eq!(done.title, "A different device answered");
        assert_eq!(
            done.device.as_deref(),
            Some("heater_new"),
            "the one the fault brought"
        );
        assert!(!s.devices[&s.by_id["heater"]].online, "the broken one stays away");

        // Without one brought for it, a new one joins.
        s.remove("heater_new").unwrap();
        let second = start(&mut s, "heater");
        pass(&mut s, ANSWERS_AFTER.as_secs()).await;
        let done = attempt(&s, &second.flow_id).done.unwrap();
        let other = done.device.unwrap();
        assert_ne!(other, "heater");
        assert!(s.by_id.contains_key(&other));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn what_is_not_reconnected() {
        let mut s = sim();
        s.set_generated(Some(crate::home::Generate {
            climate_sensors: 1,
            report_s: None,
            rooms: None,
            removed: Vec::new(),
        }))
        .await
        .unwrap();
        let generated = s.reconnect_start(&SetupStartParams::new(FLOW).device("gen_0001"));
        assert_eq!(generated.unwrap_err().code, code::UNSUPPORTED_COMMAND);
        let unknown = s.reconnect_start(&SetupStartParams::new(FLOW).device("nowhere"));
        assert_eq!(unknown.unwrap_err().code, code::UNKNOWN_DEVICE);
        let none = s.reconnect_start(&SetupStartParams::new(FLOW)).unwrap();
        assert_eq!(none.step.kind, StepKind::Error);
    }

    #[test]
    fn time_left_in_words() {
        assert_eq!(left(Duration::from_secs(240)), "4 minutes");
        assert_eq!(left(Duration::from_secs(61)), "1 minute");
        assert_eq!(left(Duration::from_millis(59_900)), "1 minute");
        assert_eq!(left(Duration::from_secs(179)), "3 minutes");
        assert_eq!(left(Duration::from_secs(60)), "1 minute");
        assert_eq!(left(Duration::from_secs(59)), "less than a minute");
    }
}
