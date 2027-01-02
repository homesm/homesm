//! The speed test's task: a test on its schedule, on an exact timer from
//! the last one, and one whenever the module asks (a person, a rule). A
//! test it would start by itself is skipped while this machine reaches the
//! internet over mobile data; the module refuses a rule's on mobile data
//! and lets a person's through.

use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_base::time::{HOUR, now_ms};
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::speed::{self, Measured, Plan};

pub const MAIN: &str = "main";

/// Where the kernel's route table and interfaces are read, to tell mobile
/// data (`/proc/net/route`, `/sys/class/net`; elsewhere in tests).
#[derive(Debug, Clone)]
pub struct Kernel {
    pub route: PathBuf,
    pub sys_class_net: PathBuf,
}

impl Default for Kernel {
    fn default() -> Kernel {
        Kernel {
            route: PathBuf::from("/proc/net/route"),
            sys_class_net: PathBuf::from("/sys/class/net"),
        }
    }
}

impl Kernel {
    pub fn on_mobile_data(&self) -> bool {
        homesm_base::netif::on_mobile_data_in(&self.route, &self.sys_class_net)
    }
}

/// The device as the protocol describes it.
pub fn describe(id: &str, server: &str) -> Device {
    let host = server
        .split("://")
        .nth(1)
        .unwrap_or(server)
        .trim_end_matches('/')
        .to_owned();
    Device::new(
        id,
        vec![Identifier::new("vendor", format!("speedtest:{host}"))],
        Availability::Online,
        vec![Part::new(
            MAIN,
            vec![PartCapability::new("speed_test").with_values(&["jitter", "running"])],
        )],
    )
    .maker("Cloudflare")
    .model("Speed test")
    .kind("speed_test")
    .service(true)
}

/// What the module asks of the tester.
#[derive(Debug)]
pub enum ToTester {
    Run,
    Every(u32),
    Stop,
}

/// What the tester tells the module.
#[derive(Debug)]
pub enum FromTester {
    Started,
    /// A test ended, measured or not; the module keeps when.
    Ended {
        at: i64,
        result: Result<Measured, String>,
    },
}

pub struct Tester {
    id: String,
    server: String,
    plan: Plan,
    every_hours: u32,
    last_run: Option<i64>,
    kernel: Kernel,
    notifier: Notifier,
    events: mpsc::Sender<FromTester>,
}

type Running = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Measured, String>> + Send>>;

async fn opt(f: &mut Option<Running>) -> Result<Measured, String> {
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

impl Tester {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        server: String,
        plan: Plan,
        every_hours: u32,
        last_run: Option<i64>,
        kernel: Kernel,
        notifier: Notifier,
        events: mpsc::Sender<FromTester>,
    ) -> Tester {
        Tester {
            id,
            server,
            plan,
            every_hours,
            last_run,
            kernel,
            notifier,
            events,
        }
    }

    /// When the next test by itself is due: its hours after the last one,
    /// at once when there was none.
    fn next(&self) -> Option<Instant> {
        if self.every_hours == 0 {
            return None;
        }
        let wait_ms = match self.last_run {
            Some(at) => (at + i64::from(self.every_hours) * HOUR - now_ms()).max(0),
            None => 0,
        };
        Some(Instant::now() + Duration::from_millis(u64::try_from(wait_ms).unwrap_or(0)))
    }

    fn start(&mut self) -> Running {
        let _ = self.events.try_send(FromTester::Started);
        self.notifier
            .value(&self.id, MAIN, "speed_test", "running", Data::Bool(true));
        let server = self.server.clone();
        let plan = self.plan.clone();
        Box::pin(async move { speed::measure(&server, &plan).await })
    }

    fn ended(&mut self, result: Result<Measured, String>) {
        let at = now_ms();
        self.last_run = Some(at);
        self.notifier
            .value(&self.id, MAIN, "speed_test", "running", Data::Bool(false));
        match &result {
            Ok(m) => {
                let ms = |s: f64| Data::Number((s * 1000.0).round() / 1000.0);
                self.notifier.value(
                    &self.id,
                    MAIN,
                    "speed_test",
                    "download",
                    Data::Number(m.download.round()),
                );
                self.notifier.value(
                    &self.id,
                    MAIN,
                    "speed_test",
                    "upload",
                    Data::Number(m.upload.round()),
                );
                self.notifier
                    .value(&self.id, MAIN, "speed_test", "latency", ms(m.latency));
                self.notifier
                    .value(&self.id, MAIN, "speed_test", "jitter", ms(m.jitter));
                tracing::info!(
                    "measured {:.1} Mbit/s down, {:.1} Mbit/s up, {:.0} ms; {} MB received, {} MB sent",
                    m.download / 1e6,
                    m.upload / 1e6,
                    m.latency * 1000.0,
                    m.received / 1_000_000,
                    m.sent / 1_000_000
                );
            }
            Err(e) => tracing::warn!("the speed test failed: {e}"),
        }
        let _ = self.events.try_send(FromTester::Ended { at, result });
    }

    /// Serves the speed test until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToTester>) {
        self.notifier.device(describe(&self.id, &self.server));
        self.notifier
            .value(&self.id, MAIN, "speed_test", "running", Data::Bool(false));
        let mut busy: Option<Running> = None;
        let mut due = self.next();
        loop {
            tokio::select! {
                r = opt(&mut busy) => {
                    busy = None;
                    self.ended(r);
                    due = self.next();
                }
                _ = sleep_opt(due), if busy.is_none() => {
                    if self.kernel.on_mobile_data() {
                        tracing::info!("a speed test is due, but the internet is reached over mobile data: skipped");
                        self.last_run = Some(now_ms());
                        due = self.next();
                    } else {
                        busy = Some(self.start());
                        due = None;
                    }
                }
                m = rx.recv() => match m {
                    Some(ToTester::Run) => {
                        if busy.is_none() {
                            busy = Some(self.start());
                            due = None;
                        }
                    }
                    Some(ToTester::Every(h)) => {
                        self.every_hours = h;
                        if busy.is_none() {
                            due = self.next();
                        }
                    }
                    Some(ToTester::Stop) | None => return,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_test_is_one_part() {
        let d = describe("speed_test", "https://speed.cloudflare.com");
        assert_eq!(d.kind.as_deref(), Some("speed_test"));
        assert_eq!(d.identifiers[0].value, "speedtest:speed.cloudflare.com");
        assert_eq!(d.parts[0].capabilities[0].capability, "speed_test");
        assert!(d.local.is_none());
    }
}
