//! The sources: who made them, how each is reached, why one cannot be read,
//! and the task that reads every source behind one address in turn over
//! one connection: power every 5 s (Huawei's dongle every 10 s), totals
//! every 60 s; a source that does not answer three reads, or for 60 s, is
//! told and tried again after 5 s, then 30 s, then every minute.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::modbus::{Client, Pace};
use crate::model::Thing;
use crate::{fronius, huawei, sungrow, sunspec, tesla};

/// Who made a source, and so how it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Maker {
    Sunspec,
    Fronius,
    Tesla,
    Huawei,
    Sungrow,
}

/// The way in, where a maker has two.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// The maker's one way.
    #[default]
    Direct,
    /// Huawei's SDongle on the home network.
    Dongle,
    /// A Huawei inverter's own Wi-Fi access point or LAN port.
    Inverter,
    /// Sungrow's WiNet-S dongle.
    Winet,
    /// A Sungrow inverter's LAN port.
    Lan,
}

impl Maker {
    pub fn name(self) -> &'static str {
        match self {
            Maker::Sunspec => "SunSpec",
            Maker::Fronius => "Fronius",
            Maker::Tesla => "Tesla",
            Maker::Huawei => "Huawei",
            Maker::Sungrow => "Sungrow",
        }
    }

    pub fn modbus(self) -> bool {
        matches!(self, Maker::Sunspec | Maker::Huawei | Maker::Sungrow)
    }

    /// The ways in to ask between, where there are two.
    pub fn ways(self) -> &'static [Way] {
        match self {
            Maker::Huawei => &[Way::Dongle, Way::Inverter],
            Maker::Sungrow => &[Way::Winet, Way::Lan],
            _ => &[],
        }
    }

    /// The port it answers on unless the address names another.
    pub fn port(self, way: Way) -> u16 {
        match (self, way) {
            (Maker::Fronius, _) => 80,
            (Maker::Tesla, _) => 443,
            // Huawei's inverter itself: 6607 since its firmware of December
            // 2021, 502 before.
            (Maker::Huawei, Way::Inverter) => 6607,
            _ => 502,
        }
    }

    /// The Modbus unit id it answers as unless the person gives another.
    pub fn unit(self, way: Way) -> u8 {
        match (self, way) {
            (Maker::Huawei, Way::Inverter) => 0,
            _ => 1,
        }
    }

    /// The pause its Modbus needs: Huawei's a second after connecting and
    /// 50 ms between requests, its dongle slow to answer; Sungrow's WiNet-S
    /// dongle more than its LAN port.
    pub fn pace(self, way: Way) -> Pace {
        match (self, way) {
            (Maker::Huawei, Way::Dongle) => Pace::new(1000, 50, 15_000),
            (Maker::Huawei, _) => Pace::new(1000, 50, 10_000),
            (Maker::Sungrow, Way::Winet) => Pace::new(3000, 50, 10_000),
            (Maker::Sungrow, _) => Pace::new(1000, 10, 5_000),
            _ => Pace::new(0, 20, 5_000),
        }
    }

    /// How often its power is read.
    pub fn every(self, way: Way) -> Duration {
        match (self, way) {
            (Maker::Huawei, Way::Dongle) => Duration::from_secs(10),
            _ => Duration::from_secs(5),
        }
    }
}

/// Why a source cannot be read, in plain words.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// Nothing answered, or not as asked.
    Unreachable(String),
    /// Something answered, but not this maker's device.
    NotThis(String),
    /// The password was refused.
    Refused(String),
    /// Too many sign-ins in a short time.
    /// The time the device asked to wait, where it said one.
    Locked(String, Option<Duration>),
    /// Another certificate than when it was added.
    Certificate(String),
}

impl Failure {
    pub fn words(&self) -> &str {
        match self {
            Failure::Unreachable(w)
            | Failure::NotThis(w)
            | Failure::Refused(w)
            | Failure::Locked(w, _)
            | Failure::Certificate(w) => w,
        }
    }

    /// Told at once, without waiting for three reads.
    pub fn at_once(&self) -> bool {
        !matches!(self, Failure::Unreachable(_))
    }
}

/// A source's reader.
pub enum Reader {
    SunSpec(sunspec::Reader),
    Fronius(Box<fronius::Reader>),
    Tesla(Box<tesla::Reader>),
    Huawei(huawei::Reader),
    Sungrow(sungrow::Reader),
}

impl Reader {
    /// Reads it once: its power, and its totals too with `totals`.
    pub async fn read(&mut self, c: Option<&mut Client>, totals: bool) -> Result<Vec<Thing>, Failure> {
        let no = || Failure::Unreachable("no Modbus connection".into());
        match self {
            Reader::SunSpec(r) => r.read(c.ok_or_else(no)?, totals).await,
            Reader::Huawei(r) => r.read(c.ok_or_else(no)?, totals).await,
            Reader::Sungrow(r) => r.read(c.ok_or_else(no)?, totals).await,
            Reader::Fronius(r) => r.read(totals).await,
            Reader::Tesla(r) => r.read(totals).await,
        }
    }
}

/// What a task tells the module.
#[derive(Debug)]
pub enum FromLink {
    Read {
        id: String,
        things: Vec<Thing>,
        totals: bool,
    },
    Down {
        id: String,
        why: Failure,
    },
}

/// How long things take (shorter in tests).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The power's interval, where not the maker's own.
    pub every: Option<Duration>,
    pub totals: Duration,
    /// No answer for this long and the source is told.
    pub silence: Duration,
    /// The first pause before trying again; then 6 and 12 times it.
    pub retry: Duration,
    /// The wait after a Modbus connection opens, where not the maker's own.
    pub settle: Option<Duration>,
    /// How long a source that refused its password waits before it is
    /// tried again.
    pub refused: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            every: None,
            totals: Duration::from_secs(60),
            silence: Duration::from_secs(60),
            retry: Duration::from_secs(5),
            settle: None,
            refused: Duration::from_secs(30 * 60),
        }
    }
}

/// How long a source locked out by too many sign-ins waits at least.
pub const LOCKED: Duration = Duration::from_secs(5 * 60);
/// The longest wait a device may ask for.
pub const MAX_WAIT: Duration = Duration::from_secs(60 * 60);

/// A lock-out's wait: 5 minutes, or the device's own where longer, at most
/// an hour.
pub fn locked_wait(asked: Option<Duration>) -> Duration {
    LOCKED.max(asked.unwrap_or_default()).min(MAX_WAIT)
}

/// The pauses before a source is tried again, as many times the first.
const PAUSES: [u32; 3] = [1, 6, 12];

impl Timing {
    pub fn pause(&self, failures: usize) -> Duration {
        self.retry * PAUSES[failures.clamp(1, PAUSES.len()) - 1]
    }

    /// The pause after a source was told it cannot be read, the `told`th
    /// time since it last answered: 5 s, 30 s, then every minute; a
    /// refused password waits [`Timing::refused`], as asking again with it
    /// only locks the sign-in.
    pub fn after_told(&self, why: &Failure, told: usize) -> Duration {
        match why {
            Failure::Refused(_) => self.refused,
            // Locked out by too many sign-ins: its own wait where longer.
            Failure::Locked(_, wait) => locked_wait(*wait),
            _ => self.pause(told),
        }
    }

    /// A maker's pace with this timing's wait after connecting.
    pub fn pace(&self, p: Pace) -> Pace {
        Pace {
            settle: self.settle.unwrap_or(p.settle),
            ..p
        }
    }
}

/// A source read by an address's task.
pub struct Member {
    pub id: String,
    pub reader: Reader,
    pub every: Duration,
}

struct Turn {
    m: Member,
    next: Instant,
    totals_at: Option<Instant>,
    failures: usize,
    /// Times it was told since it last answered.
    told: usize,
    last_ok: Instant,
}

/// Starts the task of one address: its sources read in turn, one request at
/// a time, over one Modbus connection where they speak Modbus.
pub fn spawn(
    client: Option<Client>,
    members: Vec<Member>,
    tx: mpsc::Sender<FromLink>,
    timing: Timing,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run(client, members, tx, timing))
}

async fn run(mut client: Option<Client>, members: Vec<Member>, tx: mpsc::Sender<FromLink>, timing: Timing) {
    let now = Instant::now();
    let mut turns: Vec<Turn> = members
        .into_iter()
        .map(|m| Turn {
            m,
            next: now,
            totals_at: None,
            failures: 0,
            told: 0,
            last_ok: now,
        })
        .collect();
    loop {
        let Some(i) = (0..turns.len()).min_by_key(|i| turns[*i].next) else {
            return;
        };
        tokio::time::sleep_until(turns[i].next).await;
        let t = &mut turns[i];
        let totals = t.totals_at.is_none_or(|at| at.elapsed() >= timing.totals);
        let every = timing.every.unwrap_or(t.m.every);
        match t.m.reader.read(client.as_mut(), totals).await {
            Ok(things) => {
                t.failures = 0;
                t.told = 0;
                t.last_ok = Instant::now();
                if totals {
                    t.totals_at = Some(Instant::now());
                }
                let msg = FromLink::Read {
                    id: t.m.id.clone(),
                    things,
                    totals,
                };
                if tx.send(msg).await.is_err() {
                    return;
                }
                t.next += every;
                if t.next < Instant::now() {
                    t.next = Instant::now() + every;
                }
            }
            Err(why) => {
                t.failures += 1;
                // One failed read is tried again at the next interval; a
                // source that stays silent, or refuses, is told.
                // The Modbus connection is closed by the client itself on a
                // link error or a time-out; an exception leaves it open for
                // the address's other sources.
                let told = why.at_once() || t.failures >= 3 || t.last_ok.elapsed() > timing.silence;
                let pause = if told {
                    t.told += 1;
                    timing.after_told(&why, t.told)
                } else {
                    every
                };
                if told {
                    // Its totals are read again first once it answers.
                    t.totals_at = None;
                    if tx
                        .send(FromLink::Down {
                            id: t.m.id.clone(),
                            why,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }

                let now = Instant::now();
                t.next = now.checked_add(pause).unwrap_or(now + MAX_WAIT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counted from the first time a source is told: 5 s, 30 s, then every
    /// minute, whether it failed at once or after three reads; a refused
    /// password waits 30 minutes.
    #[test]
    fn a_told_source_backs_off_from_its_first_report() {
        let t = Timing::default();
        let down = Failure::NotThis(String::new());
        let pauses: Vec<u64> = (1..=4).map(|n| t.after_told(&down, n).as_secs()).collect();
        assert_eq!(pauses, [5, 30, 60, 60]);
        let quiet = Failure::Unreachable(String::new());
        assert_eq!(t.after_told(&quiet, 1), Duration::from_secs(5));
        assert_eq!(
            t.after_told(&Failure::Refused(String::new()), 1),
            Duration::from_secs(1800)
        );
        // Locked out: 5 minutes, or the gateway's own wait where longer.
        let locked = |w: Option<u64>| Failure::Locked(String::new(), w.map(Duration::from_secs));
        assert_eq!(t.after_told(&locked(None), 1), Duration::from_secs(300));
        assert_eq!(t.after_told(&locked(Some(60)), 2), Duration::from_secs(300));
        assert_eq!(t.after_told(&locked(Some(900)), 1), Duration::from_secs(900));
        // A wait asked past an hour is an hour.
        assert_eq!(
            t.after_told(&locked(Some(u64::MAX)), 1),
            Duration::from_secs(3600)
        );
    }

    #[test]
    fn pauses_grow() {
        let t = Timing::default();
        assert_eq!(t.pause(1), Duration::from_secs(5));
        assert_eq!(t.pause(2), Duration::from_secs(30));
        assert_eq!(t.pause(9), Duration::from_secs(60));
    }

    #[test]
    fn each_maker_has_its_ports_units_and_pace() {
        assert_eq!(Maker::Huawei.port(Way::Dongle), 502);
        assert_eq!(Maker::Huawei.port(Way::Inverter), 6607);
        assert_eq!(Maker::Huawei.unit(Way::Inverter), 0);
        assert_eq!(Maker::Huawei.unit(Way::Dongle), 1);
        assert_eq!(Maker::Sungrow.port(Way::Winet), 502);
        assert_eq!(Maker::Fronius.port(Way::Direct), 80);
        assert_eq!(Maker::Tesla.port(Way::Direct), 443);
        assert_eq!(Maker::Huawei.every(Way::Dongle), Duration::from_secs(10));
        assert_eq!(Maker::Sunspec.every(Way::Direct), Duration::from_secs(5));
        assert_eq!(Maker::Huawei.pace(Way::Dongle).settle, Duration::from_secs(1));
        assert!(Maker::Sungrow.pace(Way::Winet).gap > Maker::Sungrow.pace(Way::Lan).gap);
        assert!(Failure::Refused(String::new()).at_once());
        assert!(!Failure::Unreachable(String::new()).at_once());
    }
}
