//! This machine: the machine HomeSM runs on, as a device of a module named
//! `machine` that has no process (docs/contracts/capabilities.md, "Lists and
//! this machine"). It is there from the first start and cannot be removed.
//!
//! Its values are read every [`INTERVAL_MS`], on the minute, and nothing
//! reads them more often: the processor's use from the counters in
//! `/proc/stat` between two readings, the load from `/proc/loadavg`, memory
//! from `/proc/meminfo`, the core's own memory from `/proc/self/status`, the
//! free space of the file system that holds the data folder from `statvfs`,
//! temperatures from `/sys/class/thermal`. When the machine and the core
//! started comes from the boot time in `/proc/stat`, so it stays right when
//! the clock is set after the start. The readings go through the core like a
//! module's, so they are kept in history and start rules. On Windows (the
//! test build) only the core's start is known; the other values are
//! `unavailable`.
//!
//! A demo (demo.rs) shows the machine's readings and nothing that says which
//! machine it is: no name, no model, no version of its system.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol as proto;

use crate::core::Core;

pub const MODULE: &str = "machine";
/// The device's id within the module.
const DEVICE: &str = "this";
/// How often the values are read: once a minute, on the minute. History is
/// summarised per 5 minutes, so reading more often would show nothing
/// more.
pub const INTERVAL_MS: i64 = 60_000;
/// Thermal zones read, at most.
const MAX_ZONES: usize = 16;
/// The device's name where the machine has none.
const NAME: &str = "This machine";
/// The model of a machine that names none.
pub const UNKNOWN_MODEL: &str = if cfg!(target_os = "linux") { "Linux" } else { "PC" };

/// The values of one reading: (part, capability, value, data).
type Values = Vec<(String, &'static str, &'static str, Option<f64>)>;

/// Registers the device and starts reading its values.
pub fn start(core: &Arc<Core>) {
    let mut probe = Probe::new(&core.cfg.data_dir, core.started);
    if core.is_demo() {
        probe = probe.unnamed();
    }
    core.module_devices(MODULE, vec![probe.device()], true);
    let core2 = core.clone();
    tokio::spawn(async move { run(core2, probe).await });
}

async fn run(core: Arc<Core>, mut probe: Probe) {
    let first = probe.read();
    send(&core, &probe, first);
    if !probe.live() {
        // Nothing here changes while the core runs.
        return;
    }
    loop {
        let now = now_ms();
        let next = (now / INTERVAL_MS + 1) * INTERVAL_MS;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis((next - now) as u64)) => {}
            _ = core.stop.notified() => return,
        }
        let values = probe.read();
        send(&core, &probe, values);
    }
}

fn send(core: &Arc<Core>, probe: &Probe, values: Values) {
    let at = now_ms();
    let mut readings: Vec<proto::Reading> = values
        .into_iter()
        .map(|(part, capability, value, n)| {
            proto::Reading::new(
                DEVICE,
                part,
                capability,
                value,
                n.map_or(Data::Null, Data::Number),
            )
            .quality(if n.is_some() {
                Quality::Fresh
            } else {
                Quality::Unavailable
            })
            .at(at)
        })
        .collect();
    for (part, since) in [("main", probe.machine_since()), ("homesm", probe.homesm_since())] {
        readings.push(
            proto::Reading::new(
                DEVICE,
                part,
                "uptime",
                "since",
                since.map_or(Data::Null, |t| Data::Text(format_rfc3339(t))),
            )
            .quality(if since.is_some() {
                Quality::Fresh
            } else {
                Quality::Unavailable
            })
            .at(at),
        );
    }
    core.module_readings(MODULE, readings);
}

/// Rounds to `d` decimals.
fn round(x: f64, d: i32) -> f64 {
    let f = 10f64.powi(d);
    (x * f).round() / f
}

// ------------------------------------------------------------------ reading /proc

/// The processor's counters: (busy, all), in clock ticks since boot.
pub fn cpu_counters(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let n: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse().ok())
        .collect();
    if n.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest is inside user).
    let all: u64 = n.iter().take(8).sum();
    let idle = n[3] + n.get(4).copied().unwrap_or(0);
    Some((all.saturating_sub(idle), all))
}

/// The boot time from `/proc/stat`, seconds since 1970.
pub fn boot_time(stat: &str) -> Option<i64> {
    stat.lines()
        .find_map(|l| l.strip_prefix("btime "))
        .and_then(|x| x.trim().parse().ok())
}

/// A field of `/proc/meminfo` or `/proc/self/status` in bytes (given in kB).
pub fn kib_field(text: &str, name: &str) -> Option<f64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|x| x.parse::<f64>().ok())
        .map(|k| k * 1024.0)
}

/// The three load averages of `/proc/loadavg`.
pub fn loads(text: &str) -> Option<[f64; 3]> {
    let mut it = text.split_whitespace().map(|x| x.parse::<f64>().ok());
    Some([it.next()??, it.next()??, it.next()??])
}

/// What is known about the machine, and the counters of the last reading.
struct Probe {
    data_dir: PathBuf,
    /// (part, file with millidegrees, the zone's type).
    zones: Vec<(String, PathBuf, String)>,
    name: String,
    model: String,
    os: Option<String>,
    /// The core's start: seconds since boot (Linux), else the wall clock.
    core_up_s: Option<f64>,
    core_started: i64,
    boot_s: Option<i64>,
    last_cpu: Option<(u64, u64)>,
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn first_line(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!s.is_empty()).then(|| s.chars().take(60).collect())
}

impl Probe {
    fn new(data_dir: &Path, core_started: i64) -> Probe {
        let linux = cfg!(target_os = "linux");
        let mut zones = Vec::new();
        if linux && let Ok(dir) = std::fs::read_dir("/sys/class/thermal") {
            let mut found: Vec<(u32, PathBuf)> = dir
                .flatten()
                .filter_map(|e| {
                    let n = e
                        .file_name()
                        .to_string_lossy()
                        .strip_prefix("thermal_zone")?
                        .parse()
                        .ok()?;
                    Some((n, e.path()))
                })
                .collect();
            found.sort();
            for (n, path) in found.into_iter().take(MAX_ZONES) {
                let temp = path.join("temp");
                if temp.is_file() {
                    let label = first_line(&path.join("type")).unwrap_or_else(|| format!("thermal_zone{n}"));
                    zones.push((format!("thermal_{n}"), temp, label));
                }
            }
        }
        let name = if linux {
            first_line(Path::new("/proc/sys/kernel/hostname"))
        } else {
            std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty())
        }
        .unwrap_or_else(|| NAME.into());
        let model = first_line(Path::new("/proc/device-tree/model"))
            .or_else(|| first_line(Path::new("/sys/class/dmi/id/product_name")))
            .unwrap_or_else(|| UNKNOWN_MODEL.into());
        let os = first_line(Path::new("/proc/sys/kernel/osrelease")).map(|r| format!("Linux {r}"));
        let core_up_s = read("/proc/uptime")
            .and_then(|s| s.split_whitespace().next()?.parse().ok())
            .map(|up: f64| up - (now_ms() - core_started).max(0) as f64 / 1000.0);
        let stat = read("/proc/stat").unwrap_or_default();
        Probe {
            data_dir: data_dir.to_owned(),
            zones,
            name,
            model,
            os,
            core_up_s,
            core_started,
            boot_s: boot_time(&stat),
            last_cpu: cpu_counters(&stat),
        }
    }

    /// The machine as one that says nothing of itself: for a demo, which
    /// shows everyone its readings but not which machine it is.
    fn unnamed(self) -> Probe {
        Probe {
            name: NAME.into(),
            model: UNKNOWN_MODEL.into(),
            os: None,
            ..self
        }
    }

    /// Whether the values change while the core runs (not on Windows).
    fn live(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn device(&self) -> proto::Device {
        let linux = self.live();
        let mut main = vec![
            proto::PartCapability::new("processor"),
            proto::PartCapability::new("memory"),
            proto::PartCapability::new("uptime"),
        ];
        let mut data = proto::PartCapability::new("storage");
        if linux {
            main[0] = main[0].clone().with_values(&["load_1", "load_5", "load_15"]);
            main[1] = main[1].clone().with_values(&["total", "usage"]);
            data = data.with_values(&["used", "total", "usage"]);
        }
        let part = |id: &str, label: Option<&str>, caps: Vec<proto::PartCapability>| {
            proto::Part::new(id, caps).label(label)
        };
        let mut parts = vec![
            part("main", None, main),
            part("data", None, vec![data]),
            part(
                "homesm",
                Some("HomeSM"),
                vec![
                    proto::PartCapability::new("memory"),
                    proto::PartCapability::new("uptime"),
                ],
            ),
        ];
        for (id, _, label) in &self.zones {
            parts.push(part(
                id,
                Some(label),
                vec![proto::PartCapability::new("temperature_measurement")],
            ));
        }
        proto::Device::new(
            DEVICE,
            vec![proto::Identifier::new("vendor", "machine:this")],
            proto::Availability::Online,
            parts,
        )
        .model(self.model.clone())
        .versions(
            self.os
                .clone()
                .map(|software| proto::Versions::new().software(software)),
        )
        .kind("computer")
        .suggested_name(self.name.clone())
    }

    fn machine_since(&self) -> Option<i64> {
        self.boot_s.map(|b| b * 1000)
    }

    fn homesm_since(&self) -> Option<i64> {
        match (self.boot_s, self.core_up_s) {
            (Some(b), Some(up)) => Some((b as f64 + up).round() as i64 * 1000),
            _ => Some(self.core_started),
        }
    }

    /// Reads every value once.
    fn read(&mut self) -> Values {
        let mut out: Values = Vec::new();
        let main = || "main".to_owned();
        if !self.live() {
            for (part, cap, value) in [
                ("main", "processor", "usage"),
                ("main", "memory", "used"),
                ("data", "storage", "free"),
                ("homesm", "memory", "used"),
            ] {
                out.push((part.to_owned(), cap, value, None));
            }
            return out;
        }
        let stat = read("/proc/stat").unwrap_or_default();
        if let Some(b) = boot_time(&stat) {
            self.boot_s = Some(b);
        }
        let cpu = cpu_counters(&stat);
        // The first reading has no counters before it: the use comes a minute later.
        if let (Some((b1, a1)), Some((b0, a0))) = (cpu, self.last_cpu)
            && a1 > a0
        {
            let usage = (b1.saturating_sub(b0)) as f64 / (a1 - a0) as f64 * 100.0;
            out.push((
                main(),
                "processor",
                "usage",
                Some(round(usage.clamp(0.0, 100.0), 1)),
            ));
        }
        self.last_cpu = cpu.or(self.last_cpu);
        let l = read("/proc/loadavg").as_deref().and_then(loads);
        for (i, v) in ["load_1", "load_5", "load_15"].into_iter().enumerate() {
            out.push((main(), "processor", v, l.map(|x| round(x[i], 2))));
        }
        let mem = read("/proc/meminfo").unwrap_or_default();
        let total = kib_field(&mem, "MemTotal");
        let used = total
            .zip(kib_field(&mem, "MemAvailable"))
            .map(|(t, a)| (t - a).max(0.0));
        out.push((main(), "memory", "used", used));
        out.push((main(), "memory", "total", total));
        out.push((
            main(),
            "memory",
            "usage",
            used.zip(total)
                .filter(|(_, t)| *t > 0.0)
                .map(|(u, t)| round(u / t * 100.0, 1)),
        ));
        let own = read("/proc/self/status").and_then(|s| kib_field(&s, "VmRSS"));
        out.push(("homesm".into(), "memory", "used", own));
        let space = self.space();
        out.push(("data".into(), "storage", "free", space.map(|s| s.0)));
        out.push(("data".into(), "storage", "used", space.map(|s| s.1)));
        out.push(("data".into(), "storage", "total", space.map(|s| s.2)));
        out.push((
            "data".into(),
            "storage",
            "usage",
            space
                .filter(|s| s.0 + s.1 > 0.0)
                .map(|s| round(s.1 / (s.0 + s.1) * 100.0, 1)),
        ));
        for (part, file, _) in &self.zones {
            let t = std::fs::read_to_string(file)
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .map(|m| round(m / 1000.0, 1));
            out.push((part.clone(), "temperature_measurement", "temperature", t));
        }
        out
    }

    /// Free (for programs), used and all space of the data folder's file
    /// system, in bytes.
    #[cfg(unix)]
    fn space(&self) -> Option<(f64, f64, f64)> {
        let s = nix::sys::statvfs::statvfs(&self.data_dir).ok()?;
        let unit = s.fragment_size() as f64;
        let total = s.blocks() as f64 * unit;
        let free = s.blocks_available() as f64 * unit;
        let used = (s.blocks() as f64 - s.blocks_free() as f64) * unit;
        Some((free, used.max(0.0), total))
    }

    #[cfg(not(unix))]
    fn space(&self) -> Option<(f64, f64, f64)> {
        let _ = &self.data_dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  4705 356 584 3699176 23060 0 277 0 0 0\ncpu0 1393280 32966 572056 13343292 6130 0 17875 0 0 0\nintr 1462898\nbtime 1762500000\nprocesses 26442\n";

    #[test]
    fn processor_counters_and_boot_time() {
        let (busy, all) = cpu_counters(STAT).unwrap();
        assert_eq!(all, 4705 + 356 + 584 + 3699176 + 23060 + 277);
        assert_eq!(busy, 4705 + 356 + 584 + 277);
        assert_eq!(boot_time(STAT), Some(1_762_500_000));
        assert_eq!(cpu_counters("intr 1\n"), None);
    }

    #[test]
    fn memory_and_load() {
        let mem = "MemTotal:        2009644 kB\nMemFree:          123456 kB\nMemAvailable:    1004822 kB\n"; // text-spaces: meant
        assert_eq!(kib_field(mem, "MemTotal"), Some(2_009_644.0 * 1024.0));
        assert_eq!(kib_field(mem, "MemAvailable"), Some(1_004_822.0 * 1024.0));
        assert_eq!(kib_field(mem, "Mem"), None);
        let status = "Name:\thomesm\nVmRSS:\t    9876 kB\n"; // text-spaces: meant
        assert_eq!(kib_field(status, "VmRSS"), Some(9876.0 * 1024.0));
        assert_eq!(loads("0.52 0.58 0.59 1/389 12345\n"), Some([0.52, 0.58, 0.59]));
        assert_eq!(loads("0.52"), None);
        assert_eq!(round(12.345, 1), 12.3);
    }

    #[test]
    fn the_device_has_every_part() {
        let p = Probe::new(&std::env::temp_dir(), now_ms());
        let d = p.device();
        let parts: Vec<&str> = d.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(&parts[..3], ["main", "data", "homesm"]);
        assert_eq!(d.kind.as_deref(), Some("computer"));
        assert!(p.homesm_since().is_some());
        // As a demo shows it: the same parts, and nothing that says which machine.
        let unnamed = Probe::new(&std::env::temp_dir(), now_ms()).unnamed().device();
        assert_eq!(unnamed.parts.len(), d.parts.len());
        assert_eq!(unnamed.model.as_deref(), Some(UNKNOWN_MODEL));
        assert_eq!(unnamed.suggested_name.as_deref(), Some(NAME));
        assert!(unnamed.versions.is_none());
        let mut p = p;
        let values = p.read();
        assert!(values.iter().any(|v| v.0 == "data" && v.2 == "free"));
        if cfg!(target_os = "linux") {
            assert!(
                values
                    .iter()
                    .any(|v| v.1 == "memory" && v.2 == "used" && v.3.is_some())
            );
        }
    }
}
