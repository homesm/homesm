//! One Broadlink remote, served by a task of its own: read on an exact
//! timer, as a Broadlink pushes nothing; its codes sent one after another;
//! its learning followed while a conversation waits for a button.
//!
//! - **The timer:** every 60 s the heartbeat its firmware wants when it
//!   cannot reach Broadlink's cloud (every two minutes at least, or some
//!   firmware restarts), and a read: the cable sensor of an RM4, the state
//!   of the others (an RM pro's thermometer is in it). The read is also
//!   what tells whether it answers.
//! - **Learning:** the remote is told to learn, then asked once a second
//!   whether it has, for at most 30 s. A radio button is first found by a
//!   sweep across the bands while the person holds it down, then learned on
//!   the frequency found while they press it once.

use std::net::SocketAddr;
use std::time::Duration;

use homesm_base::{Data, Quality};
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, OpState, Operation, Reading};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api;
use crate::link::{Failure, Link, TRIES};
use crate::models::Climate;
use crate::packet::rm;
use crate::store::Remote;

/// How often a remote is read.
pub const INTERVAL: Duration = Duration::from_secs(60);
/// After a failed read, the next one this soon.
const RETRY: Duration = Duration::from_secs(5);
/// Offline after this many failed reads in a row.
const OFFLINE_AFTER: u32 = 2;
/// After this many failed reads in a row, and every `LOST_EVERY` more, the
/// module looks for it on the network by its MAC address.
const LOST_AFTER: u32 = 3;
const LOST_EVERY: u32 = 20;
/// How long learning waits for a button, and how often it asks.
pub const LEARN: Duration = Duration::from_secs(30);
pub const POLL: Duration = Duration::from_secs(1);
/// The wait for one answer before a request is asked again.
pub const ANSWER: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub interval: Duration,
    pub answer: Duration,
    pub learn: Duration,
    pub poll: Duration,
}

/// Whether a remote can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Unknown,
    Online,
    Offline,
    /// It answers, but refuses: it is locked in Broadlink's app.
    Locked,
}

/// What the module asks of a remote's task.
#[derive(Debug)]
pub enum ToDevice {
    /// Learn a button for a conversation: infrared, or radio (a sweep
    /// first).
    Learn {
        flow: String,
        radio: bool,
    },
    /// The conversation no longer waits.
    StopLearning {
        flow: String,
    },
    /// It answers here now.
    Target(SocketAddr),
    Stop,
}

/// A code to send.
#[derive(Debug)]
pub struct Job {
    /// The command's operation; none for a try from a conversation.
    pub op: Option<String>,
    pub code: Vec<u8>,
    pub deadline: Option<Instant>,
    /// The button, for the outcome: "Power (2 times)".
    pub what: String,
    /// The outcome's evidence once the remote took it.
    pub sent: String,
}

/// How learning goes, for the conversation that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// The remote listens now.
    Listening,
    /// The sweep found the button's frequency (kHz, when the remote says).
    Found(Option<u32>),
    /// The code learned, as the remote gave it.
    Code(Vec<u8>),
    Failed(String),
    /// Nothing within the time; in which step.
    TimedOut(Phase),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Infrared,
    /// Radio: the sweep, while the button is held.
    Sweep,
    /// Radio: found; the person lets go before the packet is asked for.
    Found,
    /// Radio: the packet, while the button is pressed once.
    Radio,
}

/// What a remote's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    Reach {
        id: String,
        reach: Reach,
    },
    /// What it is changed (its firmware, a sensor shown): keep it.
    Changed {
        remote: Box<Remote>,
    },
    /// It has not answered for a while: look for it by its MAC address.
    Lost {
        id: String,
    },
    Learning {
        flow: String,
        news: News,
    },
}

struct Learning {
    flow: String,
    phase: Phase,
    until: Instant,
    next: Instant,
    khz: Option<u32>,
}

/// One reading of what a remote measures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sample {
    /// No sensor: the cable sensor is not plugged in.
    Absent,
    /// A false reading to pass over.
    Glitch,
    Value {
        temperature: f64,
        humidity: Option<f64>,
    },
}

fn hundredths(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// An RM4's cable sensor (request 0x24): the temperature's whole degrees
/// and hundredths, then the humidity's; all four 0 without the sensor.
pub fn cable(data: &[u8]) -> Sample {
    match data.get(..4) {
        Some(&[t, tc, h, hc]) if [t, tc, h, hc] != [0; 4] => Sample::Value {
            temperature: hundredths(f64::from(t as i8) + f64::from(tc as i8) / 100.0),
            humidity: Some(hundredths(f64::from(h) + f64::from(hc) / 100.0).clamp(0.0, 100.0)),
        },
        _ => Sample::Absent,
    }
}

/// An RM pro's thermometer (the first two bytes of its state): whole
/// degrees and tenths.
pub fn builtin(data: &[u8]) -> Sample {
    match data.get(..2) {
        Some(&[t, tc]) if [t, tc] != [0; 2] => Sample::Value {
            temperature: hundredths(f64::from(t as i8) + f64::from(tc as i8) / 10.0),
            humidity: None,
        },
        _ => Sample::Absent,
    }
}

/// Some remotes say -7 °C now and then: such a reading far from the last
/// one, or with none before it, is passed over.
pub fn glitch(s: Sample, last: Option<f64>) -> Sample {
    match s {
        Sample::Value { temperature, .. }
            if temperature == -7.0 && last.is_none_or(|p| (p - temperature).abs() > 3.0) =>
        {
            Sample::Glitch
        }
        other => other,
    }
}

pub struct Broadlink {
    remote: Remote,
    link: Link,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    opts: Options,
    reach: Reach,
    failures: u32,
    firmware_read: bool,
    last_temperature: Option<f64>,
    /// The RM4 does not know the sensor request (an RM4C without a port).
    no_sensors: bool,
    /// The address last sent as a reading.
    address_sent: Option<SocketAddr>,
    learning: Option<Learning>,
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

impl Broadlink {
    pub fn new(
        remote: Remote,
        link: Link,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
        opts: Options,
    ) -> Broadlink {
        Broadlink {
            remote,
            link,
            notifier,
            events,
            opts,
            reach: Reach::Unknown,
            failures: 0,
            firmware_read: false,
            last_temperature: None,
            no_sensors: false,
            address_sent: None,
            learning: None,
        }
    }

    fn availability(&self) -> Availability {
        match self.reach {
            Reach::Online => Availability::Online,
            Reach::Unknown => Availability::Unknown,
            Reach::Offline | Reach::Locked => Availability::Offline,
        }
    }

    fn announce(&self) {
        self.notifier
            .device(api::remote(&self.remote, self.link.model, self.availability()));
    }

    async fn tell(&self, e: FromDevice) {
        let _ = self.events.send(e).await;
    }

    async fn changed(&self) {
        self.tell(FromDevice::Changed {
            remote: Box::new(self.remote.clone()),
        })
        .await;
    }

    async fn news(&self, flow: &str, news: News) {
        self.tell(FromDevice::Learning {
            flow: flow.to_owned(),
            news,
        })
        .await;
    }

    async fn set_reach(&mut self, r: Reach) {
        if self.reach == r {
            return;
        }
        let was = self.reach;
        self.reach = r;
        if was == Reach::Unknown || (was == Reach::Online) != (r == Reach::Online) {
            self.notifier.availability(&self.remote.id, self.availability());
        }
        if r != Reach::Online {
            self.firmware_read = false;
            self.address_sent = None;
        }
        if r == Reach::Locked {
            tracing::warn!(
                "{} at {} is locked in the Broadlink app",
                self.remote.id,
                self.link.host
            );
        }
        self.tell(FromDevice::Reach {
            id: self.remote.id.clone(),
            reach: r,
        })
        .await;
    }

    /// Serves the remote until the module stops it.
    pub async fn run(
        mut self,
        mut rx: mpsc::Receiver<ToDevice>,
        mut jobs: mpsc::Receiver<crate::device::Job>,
    ) {
        self.announce();
        // Due now, then every interval from when it was due.
        let mut due = Instant::now();
        loop {
            let learn_at = self.learning.as_ref().map(|l| l.next);
            tokio::select! {
                biased;
                m = rx.recv() => match m {
                    Some(ToDevice::Learn { flow, radio }) => self.start_learning(flow, radio).await,
                    Some(ToDevice::StopLearning { flow }) => self.stop_learning(Some(&flow)).await,
                    Some(ToDevice::Target(host)) => {
                        self.link.move_to(host);
                        self.remote.host = host.to_string();
                        self.address_sent = None;
                        due = Instant::now();
                    }
                    Some(ToDevice::Stop) | None => {
                        self.stop_learning(None).await;
                        return;
                    }
                },
                Some(job) = jobs.recv() => self.send(job).await,
                _ = sleep_opt(learn_at), if learn_at.is_some() => self.learn_step().await,
                _ = tokio::time::sleep_until(due) => {
                    let after = self.read().await;
                    due = if after == self.opts.interval { due + after } else { Instant::now() + after };
                    if due <= Instant::now() {
                        due = Instant::now() + self.opts.interval;
                    }
                }
            }
        }
    }

    /// It answered: online, its firmware read once, its address told.
    async fn answered(&mut self) {
        self.failures = 0;
        if !self.firmware_read {
            self.firmware_read = true;
            if let Ok(v) = self.link.firmware().await
                && self.remote.firmware != Some(v)
            {
                self.remote.firmware = Some(v);
                self.announce();
                self.changed().await;
            }
        }
        self.set_reach(Reach::Online).await;
        if self.address_sent != Some(self.link.host) {
            self.address_sent = Some(self.link.host);
            let id = self.remote.id.clone();
            self.notifier.value(
                &id,
                api::MAIN,
                "network_link",
                "medium",
                Data::Text("wifi".into()),
            );
            self.notifier.value(
                &id,
                api::MAIN,
                "network_link",
                "address",
                Data::Text(self.link.host.ip().to_string()),
            );
        }
    }

    /// A timed read; returns when to read next.
    async fn read(&mut self) -> Duration {
        self.link.heartbeat().await;
        let sensors = self.link.model.climate == Climate::Cable && !self.no_sensors;
        let request = if sensors { rm::SENSORS } else { rm::STATUS };
        match self.link.ask(request, &[], TRIES, Duration::ZERO).await {
            Ok(data) => {
                self.answered().await;
                self.climate(&data).await;
                self.opts.interval
            }
            Err(Failure::Refused(code)) => {
                // It answered, so it is there; it does not know the request.
                if code == -4 && sensors {
                    self.no_sensors = true;
                }
                tracing::debug!("{}: {}", self.remote.id, crate::packet::error_text(code));
                self.answered().await;
                self.opts.interval
            }
            Err(Failure::Locked) => {
                self.failures = 0;
                self.set_reach(Reach::Locked).await;
                self.opts.interval
            }
            Err(e) => {
                self.failures += 1;
                if self.failures == OFFLINE_AFTER {
                    tracing::warn!("{} at {}: {}", self.remote.id, self.link.host, e.words());
                }
                if self.failures >= OFFLINE_AFTER {
                    self.set_reach(Reach::Offline).await;
                }
                if self.failures == LOST_AFTER
                    || (self.failures > LOST_AFTER && (self.failures - LOST_AFTER).is_multiple_of(LOST_EVERY))
                {
                    self.tell(FromDevice::Lost {
                        id: self.remote.id.clone(),
                    })
                    .await;
                }
                if self.failures == 1 {
                    RETRY.min(self.opts.interval)
                } else {
                    self.opts.interval
                }
            }
        }
    }

    async fn climate(&mut self, data: &[u8]) {
        let s = match self.link.model.climate {
            Climate::Cable if !self.no_sensors => cable(data),
            Climate::Temperature => builtin(data),
            _ => return,
        };
        let id = self.remote.id.clone();
        let reading = |value: &str, cap: &str, data: Data, q: Quality| {
            Reading::new(id.clone(), api::SENSOR, cap, value, data).quality(q)
        };
        match glitch(s, self.last_temperature) {
            Sample::Glitch => {}
            Sample::Absent => {
                if self.remote.temperature {
                    self.notifier.reading(reading(
                        "temperature",
                        "temperature_measurement",
                        Data::Null,
                        Quality::Unavailable,
                    ));
                }
                if self.remote.humidity {
                    self.notifier.reading(reading(
                        "humidity",
                        "humidity_measurement",
                        Data::Null,
                        Quality::Unavailable,
                    ));
                }
            }
            Sample::Value {
                temperature,
                humidity,
            } => {
                let grew = !self.remote.temperature || (humidity.is_some() && !self.remote.humidity);
                if grew {
                    self.remote.temperature = true;
                    self.remote.humidity |= humidity.is_some();
                    self.announce();
                    self.changed().await;
                }
                self.last_temperature = Some(temperature);
                self.notifier.reading(reading(
                    "temperature",
                    "temperature_measurement",
                    Data::Number(temperature),
                    Quality::Fresh,
                ));
                if let Some(h) = humidity {
                    self.notifier.reading(reading(
                        "humidity",
                        "humidity_measurement",
                        Data::Number(h),
                        Quality::Fresh,
                    ));
                }
            }
        }
    }

    async fn send(&mut self, job: Job) {
        let model = self.link.model.name;
        let outcome = if job.deadline.is_some_and(|d| Instant::now() > d) {
            Operation::new("", OpState::Failed)
                .error(format!("its deadline passed while the {model} was busy"))
        } else {
            let extra = Duration::from_micros(crate::code::duration_us(&job.code));
            match self.link.ask(rm::SEND, &job.code, 1, extra).await {
                Ok(_) => {
                    self.failures = 0;
                    self.set_reach(Reach::Online).await;
                    Operation::new("", OpState::Sent).evidence(job.sent.clone())
                }
                Err(Failure::NoAnswer) => Operation::new("", OpState::Unknown).evidence(format!(
                    "The {model} did not answer, so it is not known whether it sent {}.",
                    job.what
                )),
                Err(Failure::Locked) => {
                    self.set_reach(Reach::Locked).await;
                    Operation::new("", OpState::Failed)
                        .error(format!("the {model} is locked in the Broadlink app"))
                }
                Err(e) => Operation::new("", OpState::Failed).error(format!(
                    "the {model} did not send {}: {}",
                    job.what,
                    e.words()
                )),
            }
        };
        match job.op {
            Some(op) => {
                let mut o = outcome;
                o.op = op;
                self.notifier.operation(o);
            }
            None => {
                if let Some(e) = &outcome.error {
                    tracing::warn!("sending {} failed: {e}", job.what);
                }
            }
        }
    }

    async fn start_learning(&mut self, flow: String, radio: bool) {
        self.stop_learning(None).await;
        if radio && !self.link.model.radio {
            let text = format!("The {} has no radio.", self.link.model.name);
            self.news(&flow, News::Failed(text)).await;
            return;
        }
        let request = if radio { rm::SWEEP } else { rm::LEARN };
        match self.link.ask(request, &[], TRIES, Duration::ZERO).await {
            Ok(_) => {
                let now = Instant::now();
                self.learning = Some(Learning {
                    flow: flow.clone(),
                    phase: if radio { Phase::Sweep } else { Phase::Infrared },
                    until: now + self.opts.learn,
                    next: now + self.opts.poll,
                    khz: None,
                });
                self.news(&flow, News::Listening).await;
            }
            Err(e) => {
                if e == Failure::Locked {
                    self.set_reach(Reach::Locked).await;
                }
                self.news(&flow, News::Failed(e.words())).await;
            }
        }
    }

    /// Ends the learning of `flow` (of any conversation with `None`); a
    /// sweep is cancelled, so that the remote learns again later.
    async fn stop_learning(&mut self, flow: Option<&str>) {
        if self
            .learning
            .as_ref()
            .is_some_and(|l| flow.is_none_or(|f| l.flow == f))
            && let Some(l) = self.learning.take()
            && l.phase == Phase::Sweep
        {
            let _ = self.link.ask(rm::CANCEL_SWEEP, &[], 1, Duration::ZERO).await;
        }
    }

    async fn learn_step(&mut self) {
        let Some(mut l) = self.learning.take() else {
            return;
        };
        let now = Instant::now();
        match l.phase {
            Phase::Infrared | Phase::Radio => {
                if now >= l.until {
                    self.news(&l.flow, News::TimedOut(l.phase)).await;
                    return;
                }
                match self.link.ask(rm::CHECK, &[], 1, Duration::ZERO).await {
                    Ok(data) if crate::code::parse(&data, usize::MAX).is_ok() => {
                        self.news(&l.flow, News::Code(data)).await;
                        return;
                    }
                    // Nothing learned yet.
                    Ok(_) | Err(Failure::Refused(-10 | -5) | Failure::NoAnswer) => {}
                    Err(e) => {
                        if e == Failure::Locked {
                            self.set_reach(Reach::Locked).await;
                        }
                        self.news(&l.flow, News::Failed(e.words())).await;
                        return;
                    }
                }
            }
            Phase::Sweep => {
                if now >= l.until {
                    let _ = self.link.ask(rm::CANCEL_SWEEP, &[], 1, Duration::ZERO).await;
                    self.news(&l.flow, News::TimedOut(Phase::Sweep)).await;
                    return;
                }
                match self.link.ask(rm::CHECK_FREQUENCY, &[], 1, Duration::ZERO).await {
                    Ok(data) if data.first() == Some(&1) => {
                        l.khz = data
                            .get(1..5)
                            .and_then(|b| b.try_into().ok())
                            .map(u32::from_le_bytes)
                            .filter(|k| *k > 0);
                        l.phase = Phase::Found;
                        self.news(&l.flow, News::Found(l.khz)).await;
                    }
                    Ok(_) | Err(Failure::Refused(-10 | -5) | Failure::NoAnswer) => {}
                    Err(e) => {
                        let _ = self.link.ask(rm::CANCEL_SWEEP, &[], 1, Duration::ZERO).await;
                        self.news(&l.flow, News::Failed(e.words())).await;
                        return;
                    }
                }
            }
            Phase::Found => {
                let data = l.khz.map(|k| k.to_le_bytes().to_vec()).unwrap_or_default();
                match self.link.ask(rm::FIND_PACKET, &data, TRIES, Duration::ZERO).await {
                    Ok(_) => {
                        l.phase = Phase::Radio;
                        l.until = Instant::now() + self.opts.learn;
                    }
                    Err(e) => {
                        self.news(&l.flow, News::Failed(e.words())).await;
                        return;
                    }
                }
            }
        }
        l.next = Instant::now() + self.opts.poll;
        self.learning = Some(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_sensors_say() {
        assert_eq!(
            cable(&[21, 50, 45, 30]),
            Sample::Value {
                temperature: 21.5,
                humidity: Some(45.3)
            }
        );
        assert_eq!(cable(&[0, 0, 0, 0]), Sample::Absent, "no cable sensor");
        assert_eq!(cable(&[21, 50]), Sample::Absent);
        assert_eq!(
            cable(&[(-3i8) as u8, (-25i8) as u8, 80, 0]),
            Sample::Value {
                temperature: -3.25,
                humidity: Some(80.0)
            }
        );
        assert_eq!(
            builtin(&[22, 9, 0xff]),
            Sample::Value {
                temperature: 22.9,
                humidity: None
            }
        );
        assert_eq!(builtin(&[0, 0]), Sample::Absent);
    }

    #[test]
    fn minus_seven_is_passed_over_unless_it_is_near() {
        let seven = Sample::Value {
            temperature: -7.0,
            humidity: None,
        };
        assert_eq!(glitch(seven, Some(22.9)), Sample::Glitch);
        assert_eq!(glitch(seven, None), Sample::Glitch);
        assert_eq!(glitch(seven, Some(-6.0)), seven);
        let warm = Sample::Value {
            temperature: 22.9,
            humidity: None,
        };
        assert_eq!(glitch(warm, None), warm);
    }
}
