//! One printer: read on an exact timer, as a printer pushes nothing to a
//! client that has not subscribed to its events. Each read is IPP's, then,
//! when the printer answered it, SNMP's; a printer that does not answer
//! SNMP is read over IPP alone and asked over SNMP again later.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::Quality;
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, Device, Reading};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{self, Profile, Read};
use crate::client::{self, Target, Trust};
use crate::ipp::Answer;
use crate::mib::{self, Options, Session};

/// How often a printer is read.
pub const INTERVAL: Duration = Duration::from_secs(60);
/// After a failed read, the next one this soon.
const RETRY: Duration = Duration::from_secs(5);
/// A printer is offline after this many failed reads in a row.
const OFFLINE_AFTER: u32 = 2;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// One read: IPP's answer, and SNMP's when it was asked.
type Outcome = (Answer, Option<io::Result<(Session, mib::Answer)>>);

/// What the module asks of a printer's task.
#[derive(Debug)]
pub enum ToDevice {
    /// It answers here now, with this certificate and this community.
    Target {
        host: String,
        path: String,
        pin: Option<String>,
        community: Option<String>,
    },
    Stop,
}

/// What a printer's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    /// What the printer is changed: keep it.
    Profile { id: String, profile: Box<Profile> },
    /// The printer shows another certificate than the one pinned (`true`),
    /// or the pinned one again.
    Untrusted { id: String, untrusted: bool },
}

/// How a printer answers SNMP.
#[derive(Debug, Default)]
struct Snmp {
    community: Option<String>,
    options: Options,
    session: Option<Session>,
    /// Reads in a row it did not answer.
    misses: u32,
    /// Not asked before then.
    paused: Option<Instant>,
}

impl Snmp {
    fn due(&self) -> bool {
        self.paused.is_none_or(|at| Instant::now() >= at)
    }
}

pub struct Printer {
    id: String,
    host: String,
    path: String,
    pin: Option<String>,
    profile: Profile,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    failures: u32,
    untrusted: bool,
    interval: Duration,
    request: u32,
    snmp: Snmp,
}

async fn opt<T>(f: &mut Option<BoxFuture<T>>) -> T {
    match f {
        Some(f) => f.await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Whether a failure is the printer showing another certificate.
fn bad_certificate(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|i| i.downcast_ref::<rustls::Error>())
        .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)))
}

impl Printer {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        host: String,
        path: String,
        pin: Option<String>,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Printer {
        let device = api::describe(&id, &host, &profile, Availability::Unknown);
        Printer {
            id,
            host,
            path,
            pin,
            profile,
            notifier,
            events,
            device,
            failures: 0,
            untrusted: false,
            interval: INTERVAL,
            request: 1,
            snmp: Snmp::default(),
        }
    }

    /// Reads it this often (shorter in tests).
    pub fn with_interval(mut self, interval: Duration) -> Printer {
        self.interval = interval;
        self
    }

    /// Asks it over SNMP so, with this community (`public` when none).
    pub fn with_snmp(mut self, options: Options, community: Option<String>) -> Printer {
        self.snmp.options = options;
        self.snmp.community = community;
        self
    }

    fn target(&self) -> Target {
        Target {
            host: self.host.clone(),
            path: self.path.clone(),
            tls: self.pin.clone().map(Trust::Pin),
        }
    }

    /// Serves the printer until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        let mut busy: Option<BoxFuture<io::Result<Outcome>>> = None;
        // Due now, then every interval from when it was due.
        let mut due = Instant::now();
        let mut next: Option<Instant> = Some(due);
        loop {
            tokio::select! {
                r = opt(&mut busy) => {
                    busy = None;
                    let after = self.done(r);
                    due = if after == self.interval { due + self.interval } else { Instant::now() + after };
                    if due <= Instant::now() {
                        due = Instant::now() + self.interval;
                    }
                    next = Some(due);
                }
                _ = sleep_opt(next), if busy.is_none() => {
                    next = None;
                    let t = self.target();
                    let id = self.request;
                    self.request = self.request.wrapping_add(1).max(1);
                    let snmp = self.snmp.due().then(|| {
                        let t = mib::Target::new(&self.host, self.snmp.community.as_deref(), self.snmp.options);
                        (t, self.snmp.session)
                    });
                    busy = Some(Box::pin(async move {
                        let a = client::attributes(&t, id).await?;
                        let s = match snmp {
                            Some((t, session)) => Some(mib::read(&t, session).await),
                            None => None,
                        };
                        Ok((a, s))
                    }));
                }
                m = rx.recv() => match m {
                    Some(ToDevice::Target { host, path, pin, community }) => {
                        self.host = host;
                        self.path = path;
                        self.pin = pin;
                        // Asked over SNMP again at once, with what it learns anew.
                        self.snmp = Snmp {
                            community,
                            options: self.snmp.options,
                            ..Snmp::default()
                        };
                        if busy.is_none() {
                            due = Instant::now();
                            next = Some(due);
                        }
                    }
                    Some(ToDevice::Stop) | None => return,
                },
            }
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.id, a);
        }
    }

    fn set_untrusted(&mut self, untrusted: bool) {
        if self.untrusted != untrusted {
            self.untrusted = untrusted;
            let _ = self.events.try_send(FromDevice::Untrusted {
                id: self.id.clone(),
                untrusted,
            });
        }
    }

    /// SNMP's outcome in a read IPP answered: what it adds to the profile
    /// built from IPP's answer, and the answer to read values from. Returns
    /// whether SNMP has just stopped answering.
    fn snmp_done(
        &mut self,
        profile: &mut Profile,
        r: Option<io::Result<(Session, mib::Answer)>>,
    ) -> (Option<mib::Answer>, bool) {
        // Not asked, or not answered: described as before.
        profile.pages = self.profile.pages;
        profile.units = self.profile.units.clone();
        match r {
            None => (None, false),
            Some(Ok((session, a))) => {
                self.snmp.session = Some(session);
                self.snmp.misses = 0;
                if self.snmp.paused.take().is_some() {
                    tracing::info!("{} answers SNMP again", self.id);
                }
                let (pages, units) = mib::describe(&profile.supplies, &a);
                // A printer that says less this time keeps what it had.
                if pages || !units.is_empty() || (!profile.pages && profile.units.is_empty()) {
                    profile.pages = pages;
                    profile.units = units;
                }
                (Some(a), false)
            }
            Some(Err(e)) => {
                self.snmp.misses = self.snmp.misses.saturating_add(1);
                if self.snmp.misses < mib::MISSES {
                    tracing::debug!("{}: {e}", self.id);
                    return (None, false);
                }
                let first = self.snmp.misses == mib::MISSES;
                let retry = self.snmp.options.retry;
                self.snmp.paused = Some(Instant::now() + retry);
                self.snmp.session = None;
                if first {
                    let secs = retry.as_secs();
                    let when = if secs >= 120 {
                        format!("{} minutes", secs / 60)
                    } else {
                        format!("{secs} seconds")
                    };
                    tracing::info!(
                        "{} does not answer SNMP ({e}): read over IPP alone, and asked over SNMP again in {when}",
                        self.id
                    );
                }
                (None, first)
            }
        }
    }

    fn send(&self, at: i64, reads: Vec<Read>) {
        for r in reads {
            let quality = if r.data.is_null() {
                Quality::Unavailable
            } else {
                Quality::Fresh
            };
            self.notifier.reading(
                Reading::new(self.id.clone(), r.part, r.capability, r.value, r.data)
                    .at(at)
                    .quality(quality),
            );
        }
    }

    /// A read's outcome; returns when to read next.
    fn done(&mut self, r: io::Result<Outcome>) -> Duration {
        match r {
            Ok((a, snmp)) => {
                self.failures = 0;
                self.set_untrusted(false);
                let profile = Profile::build(&a);
                // A printer that says less this time (asleep, or busy) keeps
                // the supplies it had.
                let mut profile = if profile.supplies.is_empty() && !self.profile.supplies.is_empty() {
                    Profile {
                        supplies: self.profile.supplies.clone(),
                        ..profile
                    }
                } else {
                    profile
                };
                let (snmp, gone) = self.snmp_done(&mut profile, snmp);
                if profile != self.profile {
                    self.profile = profile;
                    let device = api::describe(&self.id, &self.host, &self.profile, self.device.availability);
                    if device != self.device {
                        self.device = device;
                        self.notifier.device(self.device.clone());
                    }
                    let _ = self.events.try_send(FromDevice::Profile {
                        id: self.id.clone(),
                        profile: Box::new(self.profile.clone()),
                    });
                }
                self.set_availability(Availability::Online);
                let at = homesm_base::time::now_ms();
                let mut reads = api::readings(&self.profile, &a);
                if let Some(s) = &snmp {
                    reads.extend(mib::readings(&self.profile, s));
                }
                if gone {
                    reads.extend(mib::unavailable(&self.profile));
                }
                self.send(at, reads);
                self.interval
            }
            Err(e) => {
                self.failures += 1;
                if bad_certificate(&e) {
                    self.set_untrusted(true);
                }
                if self.failures == OFFLINE_AFTER {
                    tracing::warn!("{} at {}: {e}", self.id, self.host);
                }
                if self.failures >= OFFLINE_AFTER {
                    self.set_availability(Availability::Offline);
                }
                if self.failures == 1 {
                    RETRY.min(self.interval)
                } else {
                    self.interval
                }
            }
        }
    }
}
