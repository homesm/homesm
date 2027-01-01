//! A machine on the network, followed by its address and woken by its MAC
//! address: the device, and the task that asks it whether it answers on an
//! exact timer, as nothing tells when a machine comes or goes.

use std::net::IpAddr;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::ping::{self, Method};
use crate::store::Machine;

/// How often a machine is asked.
pub const EVERY: Duration = Duration::from_secs(30);
/// After a round without an answer, the next one this soon.
const AGAIN: Duration = Duration::from_secs(5);
/// A machine stops answering after this many rounds in a row without one.
const GONE_AFTER: u32 = 2;
/// After a wake, it is asked this often for this long, to show it coming up.
const WAKING_EVERY: Duration = Duration::from_secs(5);
const WAKING_FOR: Duration = Duration::from_secs(120);

pub const MAIN: &str = "main";

/// The kinds a person may give a machine.
pub const KINDS: &[&str] = &["computer", "tv", "router", "printer", "other"];

/// The device as the protocol describes it.
pub fn describe(m: &Machine) -> Device {
    let mut caps = Vec::new();
    if m.address.is_some() {
        caps.push(PartCapability::new("reachability").with_values(&["round_trip", "loss"]));
    }
    if m.mac.is_some() {
        caps.push(PartCapability::new("wake_on_lan"));
    }
    let mut ids = Vec::new();
    if let Some(mac) = &m.mac {
        ids.push(Identifier::new("mac", mac.clone()));
    }
    if let Some(a) = &m.address {
        ids.push(if a.parse::<IpAddr>().is_ok() {
            Identifier::new("ip", a.clone())
        } else {
            Identifier::new("vendor", format!("host:{a}"))
        });
    }
    Device::new(&m.id, ids, Availability::Online, vec![Part::new(MAIN, caps)])
        .kind(m.kind.clone())
        .local(true)
}

/// What the module asks of a machine's task.
#[derive(Debug)]
pub enum ToMachine {
    /// It was just sent a magic packet: ask it more often for a while.
    Woken,
    Stop,
}

pub struct Watch {
    id: String,
    address: String,
    method: Method,
    every: Duration,
    notifier: Notifier,
    reachable: Option<bool>,
    missed: u32,
    waking_until: Option<Instant>,
}

impl Watch {
    pub fn new(id: String, address: String, method: Method, every: Duration, notifier: Notifier) -> Watch {
        Watch {
            id,
            address,
            method,
            every,
            notifier,
            reachable: None,
            missed: 0,
            waking_until: None,
        }
    }

    fn report(&mut self, a: &ping::Answer) {
        let now_reachable = if a.reachable() {
            self.missed = 0;
            true
        } else {
            self.missed += 1;
            // A machine that never answered yet is reported at once.
            if self.missed < GONE_AFTER && self.reachable == Some(true) {
                return;
            }
            false
        };
        if self.reachable != Some(now_reachable) {
            tracing::info!(
                "{} at {} {}",
                self.id,
                self.address,
                if now_reachable {
                    "answers"
                } else {
                    "does not answer"
                }
            );
        }
        self.reachable = Some(now_reachable);
        self.notifier.value(
            &self.id,
            MAIN,
            "reachability",
            "reachable",
            Data::Bool(now_reachable),
        );
        self.notifier.value(
            &self.id,
            MAIN,
            "reachability",
            "loss",
            Data::Number(a.loss().round()),
        );
        let rtt = a.round_trip.map_or(Data::Null, |d| {
            Data::Number((d.as_secs_f64() * 1000.0).round() / 1000.0)
        });
        self.notifier
            .value(&self.id, MAIN, "reachability", "round_trip", rtt);
    }

    fn interval(&self) -> Duration {
        let waking = self.waking_until.is_some_and(|u| Instant::now() < u);
        if waking && self.reachable != Some(true) {
            WAKING_EVERY.min(self.every)
        } else if self.missed > 0 && self.missed < GONE_AFTER {
            AGAIN.min(self.every)
        } else {
            self.every
        }
    }

    /// Asks the machine until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToMachine>) {
        let mut due = Instant::now();
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(due) => {
                    let started = Instant::now();
                    let a = match ping::resolve(&self.address).await {
                        Ok(ip) => ping::round(ip, &mut self.method, ping::COUNT, ping::WAIT).await,
                        Err(e) => {
                            tracing::debug!("{}: {e}", self.id);
                            ping::Answer { sent: ping::COUNT, answered: 0, round_trip: None }
                        }
                    };
                    self.report(&a);
                    // The rhythm is kept from when the round was due.
                    let next = self.interval();
                    due = if next == self.every { due + next } else { started + next };
                    if due <= Instant::now() {
                        due = Instant::now() + next;
                    }
                }
                m = rx.recv() => match m {
                    Some(ToMachine::Woken) => {
                        self.waking_until = Some(Instant::now() + WAKING_FOR);
                        let soon = Instant::now() + WAKING_EVERY.min(self.every);
                        if soon < due {
                            due = soon;
                        }
                    }
                    Some(ToMachine::Stop) | None => return,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_has_what_it_was_given() {
        let m = Machine {
            id: "machine_001132abcdef".into(),
            address: Some("192.168.1.20".into()),
            mac: Some("00:11:32:ab:cd:ef".into()),
            wake_to: None,
            kind: "computer".into(),
        };
        let d = describe(&m);
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["reachability", "wake_on_lan"]);
        assert_eq!(d.local, Some(true));
        let only_wake = Machine {
            address: None,
            ..m.clone()
        };
        assert_eq!(describe(&only_wake).parts[0].capabilities.len(), 1);
        let named = Machine {
            mac: None,
            address: Some("nas.local".into()),
            ..m
        };
        assert_eq!(describe(&named).identifiers[0].value, "host:nas.local");
    }
}
