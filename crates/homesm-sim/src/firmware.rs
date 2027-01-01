//! Firmware updates of simulated devices (docs/development/simulated-module.md,
//! "Firmware updates"). A device with `firmware` in the home file can be
//! updated: a check finds the update its entry offers; installing it sends
//! the image in steps (after the device wakes up, for one that sleeps),
//! restarts the device and reports the new version, or fails half way.

use std::time::Duration;

use homesm_protocol::{
    Firmware, FirmwareCheckParams, FirmwareUpdate, FirmwareUpdating, OpState, Operation,
    OperationStartParams, RpcError, Versions, code,
};
use tokio::time::Instant;

use crate::home::FirmwareOutcome;
use crate::sim::{MAX_OPS, Sim};
use crate::types::DeviceType;

/// How long a check takes.
const CHECK_TIME: Duration = Duration::from_millis(1500);
/// A sleeping device wakes up and asks for the update after this.
const WAKE_TIME: Duration = Duration::from_secs(8);
/// One step of sending the image, and the share of it sent per step: by a
/// device on mains power (20 s in all) and by one that sleeps (25 s).
const STEP: Duration = Duration::from_secs(1);
const STEP_MAINS: f64 = 5.0;
const STEP_SLEEPY: f64 = 4.0;
/// Where an update that fails stops.
const FAILS_AT: f64 = 40.0;
/// How long the device is gone while it restarts with the new firmware.
const RESTART: Duration = Duration::from_secs(3);

/// Where an update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// A sleeping device has not woken up yet.
    Waiting,
    Sending,
    /// The device installs it and restarts; it cannot be stopped now.
    Restarting,
}

/// An update in progress.
#[derive(Debug)]
pub(crate) struct Run {
    dev: u32,
    version: String,
    progress: f64,
    stage: Stage,
    sleepy: bool,
    fails: bool,
}

/// What a device that can be updated reports before it was looked up.
pub(crate) fn reported(version: &str) -> (Versions, Firmware) {
    (Versions::new().software(version), Firmware::new())
}

/// The update a check finds for a device of `ty`.
fn offer(ty: DeviceType, version: &str) -> FirmwareUpdate {
    let sleepy = ty.sleeps();
    FirmwareUpdate::new(version)
        .size(if sleepy { 157_312 } else { 184_320 })
        .notes("A simulated update: it changes nothing on the device.")
        .duration_s(if sleepy { 35 } else { 25 })
        .sleepy(sleepy)
        .keep_powered(!sleepy)
        // Some plugs' updates make them leave their network.
        .may_unpair(ty == DeviceType::Plug)
}

impl Sim {
    fn busy_ops(&self) -> usize {
        self.fw_checks.len() + self.fw_runs.len()
    }

    /// `firmware.check`: the devices asked for are looked up after a short
    /// while.
    pub(crate) fn firmware_check(&mut self, p: FirmwareCheckParams) -> Result<(), RpcError> {
        let keys: Vec<u32> = match &p.device {
            Some(id) => {
                let key = self.key_of(id)?;
                if self.devices.get(&key).is_none_or(|d| d.spec.firmware.is_none()) {
                    return Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "this simulated device has no firmware to update",
                    ));
                }
                vec![key]
            }
            None => self
                .devices
                .iter()
                .filter(|(_, d)| d.spec.firmware.is_some())
                .map(|(k, _)| *k)
                .collect(),
        };
        if self.busy_ops() >= MAX_OPS {
            return Err(RpcError::new(code::LIMIT, "too many operations in progress"));
        }
        self.fw_checks.insert(p.op.clone(), keys);
        // At once while a story is told, as every command.
        let takes = if self.clock_is_set() {
            Duration::ZERO
        } else {
            CHECK_TIME
        };
        self.firmware_timer(Instant::now() + takes, p.op, true);
        Ok(())
    }

    /// A check's time is up: every device asked for reports what it found.
    pub(crate) fn firmware_checked(&mut self, op: &str) {
        let Some(keys) = self.fw_checks.remove(op) else {
            return;
        };
        let now = crate::clock::now_ms();
        let mut found = 0;
        for key in &keys {
            let Some(dev) = self.devices.get_mut(key) else {
                continue;
            };
            let Some(spec) = dev.spec.firmware.clone() else {
                continue;
            };
            let ty = dev.spec.ty;
            let fw = dev.device.firmware.get_or_insert_with(Box::default);
            fw.checked_at = Some(now);
            fw.update = spec.update.filter(|u| *u != spec.version).map(|u| offer(ty, &u));
            if fw.update.is_some() {
                found += 1;
            }
            self.notifier.device(dev.device.clone());
        }
        let text = match (keys.len(), found) {
            (1, 0) => "Looked the device up: it is up to date.".to_owned(),
            (1, _) => "Looked the device up: an update was found.".to_owned(),
            (n, 1) => format!("Looked {n} devices up: 1 update found."),
            (n, f) => format!("Looked {n} devices up: {f} updates found."),
        };
        self.notifier
            .operation(Operation::new(op, OpState::Done).evidence(text));
    }

    /// `operation.start` of the kind `firmware_update`.
    pub(crate) fn firmware_start(&mut self, p: &OperationStartParams) -> Result<(), RpcError> {
        let id = p
            .device
            .as_deref()
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "a firmware update names its device"))?;
        let key = self.key_of(id)?;
        let dev = self
            .devices
            .get(&key)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))?;
        let spec = dev.spec.firmware.as_ref().ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "this simulated device has no firmware to update",
            )
        })?;
        let offered = dev
            .device
            .firmware
            .as_ref()
            .and_then(|f| f.update.as_ref())
            .map(|u| u.version.clone());
        let Some(version) = offered.filter(|v| Some(v.as_str()) == p.firmware_version()) else {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "no update of that version is offered; look for updates again",
            ));
        };
        if self.fw_runs.values().any(|r| r.dev == key) {
            return Err(RpcError::new(code::BUSY, "the device is being updated already"));
        }
        let sleepy = dev.spec.ty.sleeps();
        if !dev.online && !sleepy {
            return Err(RpcError::new(code::NOT_READY, "the device cannot be reached"));
        }
        if self.busy_ops() >= MAX_OPS {
            return Err(RpcError::new(code::LIMIT, "too many operations in progress"));
        }
        let fails = spec.outcome == FirmwareOutcome::Fails;
        if let Some(dev) = self.devices.get_mut(&key) {
            let fw = dev.device.firmware.get_or_insert_with(Box::default);
            fw.updating = Some(FirmwareUpdating::new(p.op.clone(), version.clone()));
            self.notifier.device(dev.device.clone());
        }
        let (stage, first, note) = if sleepy {
            (
                Stage::Waiting,
                WAKE_TIME,
                Operation::new(&p.op, OpState::Queued)
                    .evidence("Waiting for the device to wake up; it fetches the update then."),
            )
        } else {
            (
                Stage::Sending,
                STEP,
                Operation::new(&p.op, OpState::Running)
                    .progress(0.0)
                    .evidence("Sending the new firmware to the device."),
            )
        };
        self.notifier.operation(note);
        self.fw_runs.insert(
            p.op.clone(),
            Run {
                dev: key,
                version,
                progress: 0.0,
                stage,
                sleepy,
                fails,
            },
        );
        self.firmware_timer(Instant::now() + first, p.op.clone(), false);
        tracing::info!("{id}: firmware update started");
        Ok(())
    }

    /// The next step of an update.
    pub(crate) fn firmware_step(&mut self, op: &str) {
        let Some(run) = self.fw_runs.get_mut(op) else {
            return;
        };
        let key = run.dev;
        if !self.devices.contains_key(&key) {
            self.fw_runs.remove(op);
            self.notifier.operation(
                Operation::new(op, OpState::Failed).error("The device was removed during the update."),
            );
            return;
        }
        let now = Instant::now();
        match run.stage {
            Stage::Waiting => {
                run.stage = Stage::Sending;
                self.notifier.operation(
                    Operation::new(op, OpState::Running)
                        .progress(0.0)
                        .evidence("The device woke up; sending the new firmware."),
                );
                self.firmware_timer(now + STEP, op.to_owned(), false);
            }
            Stage::Sending => {
                run.progress = (run.progress + if run.sleepy { STEP_SLEEPY } else { STEP_MAINS }).min(100.0);
                let progress = run.progress;
                if run.fails && progress >= FAILS_AT {
                    self.fw_runs.remove(op);
                    self.stop_updating(key);
                    self.notifier.operation(
                        Operation::new(op, OpState::Failed)
                            .progress(progress)
                            .error("The device refused the new firmware: its check of the image failed."),
                    );
                    return;
                }
                if progress >= 100.0 {
                    run.stage = Stage::Restarting;
                    self.notifier.operation(
                        Operation::new(op, OpState::Running)
                            .progress(100.0)
                            .evidence("The device installs the new firmware and restarts."),
                    );
                    self.set_online(key, false);
                    self.firmware_timer(now + RESTART, op.to_owned(), false);
                } else {
                    self.notifier.operation(
                        Operation::new(op, OpState::Running)
                            .progress(progress)
                            .evidence("Sending the new firmware to the device."),
                    );
                    self.firmware_timer(now + STEP, op.to_owned(), false);
                }
            }
            Stage::Restarting => {
                let Some(run) = self.fw_runs.remove(op) else {
                    return;
                };
                self.installed(key, &run.version);
                self.notifier.operation(
                    Operation::new(op, OpState::Done)
                        .progress(100.0)
                        .evidence(format!("The device restarted with firmware {}.", run.version)),
                );
            }
        }
    }

    /// `operation.cancel` of an update: stopped while it waits or is sent,
    /// refused while the device installs it. `None` for another operation.
    pub(crate) fn firmware_cancel(&mut self, op: &str) -> Option<Result<(), RpcError>> {
        if self.fw_checks.remove(op).is_some() {
            self.notifier
                .operation(Operation::new(op, OpState::Cancelled).evidence("The check was stopped."));
            return Some(Ok(()));
        }
        let run = self.fw_runs.get(op)?;
        if run.stage == Stage::Restarting {
            return Some(Err(RpcError::new(
                code::BUSY,
                "the device is installing the new firmware and cannot stop now",
            )));
        }
        let key = run.dev;
        self.fw_runs.remove(op);
        let had = self.stop_updating(key);
        self.notifier
            .operation(Operation::new(op, OpState::Cancelled).evidence(format!(
                "The update was stopped; the device keeps firmware {had}."
            )));
        Some(Ok(()))
    }

    /// Reports the device no longer updating; answers the version it runs.
    fn stop_updating(&mut self, key: u32) -> String {
        let Some(dev) = self.devices.get_mut(&key) else {
            return String::new();
        };
        if let Some(fw) = dev.device.firmware.as_mut() {
            fw.updating = None;
        }
        self.notifier.device(dev.device.clone());
        dev.spec
            .firmware
            .as_ref()
            .map(|f| f.version.clone())
            .unwrap_or_default()
    }

    /// The device runs `version` now: in the file, and as it reports itself
    /// when it is back.
    fn installed(&mut self, key: u32, version: &str) {
        let mut id = None;
        if let Some(dev) = self.devices.get_mut(&key) {
            if let Some(f) = dev.spec.firmware.as_mut() {
                f.version = version.to_owned();
                f.update = None;
            }
            let (versions, _) = reported(version);
            dev.device.versions = Some(versions);
            if let Some(fw) = dev.device.firmware.as_mut() {
                fw.update = None;
                fw.updating = None;
            }
            // Too old before, it is new enough now: reported so before it is read again.
            if dev.device.firmware_required.take().is_some() {
                self.notifier.device(dev.device.clone());
            }
            id = Some(dev.id.clone());
        }
        if let Some(id) = id {
            if let Some(spec) = self.home.devices.iter_mut().find(|d| d.id == id)
                && let Some(f) = spec.firmware.as_mut()
            {
                f.version = version.to_owned();
                f.update = None;
            }
            self.save_home();
        }
        self.set_online(key, true);
        if let Some(dev) = self.devices.get(&key) {
            self.notifier.device(dev.device.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_protocol::OperationKind;

    async fn demo() -> Sim {
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let dir = std::env::temp_dir().join(format!("homesm-sim-fw-{}", homesm_base::ids::random(8)));
        let mut s = Sim::new(&dir, notifier);
        s.add_listed(crate::home::demo()).await.unwrap();
        s
    }

    async fn pass(s: &mut Sim, secs: u32) {
        for _ in 0..secs * 2 {
            tokio::time::advance(Duration::from_millis(500)).await;
            s.fire();
        }
    }

    fn fw(s: &Sim, id: &str) -> Firmware {
        let d = &s.devices[&s.by_id[id]];
        d.device.firmware.as_deref().cloned().unwrap_or_default()
    }

    fn update(op: &str, id: &str, version: &str) -> OperationStartParams {
        OperationStartParams::new(op, OperationKind::FirmwareUpdate)
            .device(id)
            .options(serde_json::json!({ "version": version }).as_object().cloned())
    }

    /// A check finds the updates the demo home offers; the lamp's installs
    /// and restarts it with the new version, which the file keeps.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_check_finds_the_demo_updates_and_the_lamp_installs_its_own() {
        let mut s = demo().await;
        assert!(
            fw(&s, "hall_lamp").update.is_none(),
            "nothing is known before a check"
        );
        assert!(s.devices[&s.by_id["living_ceiling"]].device.firmware.is_none());
        s.firmware_check(FirmwareCheckParams::new("op_c")).unwrap();
        pass(&mut s, 2).await;
        let lamp = fw(&s, "hall_lamp");
        assert_eq!(lamp.update.as_ref().map(|u| u.version.as_str()), Some("1.3.0"));
        assert!(lamp.checked_at.is_some());
        assert!(lamp.update.as_ref().is_some_and(|u| u.keep_powered && !u.sleepy));
        assert!(fw(&s, "hall_motion").update.as_ref().is_some_and(|u| u.sleepy));
        assert!(
            fw(&s, "kitchen_kettle")
                .update
                .as_ref()
                .is_some_and(|u| u.may_unpair)
        );
        assert!(fw(&s, "bedroom_lamp").update.is_none(), "up to date");
        // Another version than the one offered is refused.
        let e = s
            .firmware_start(&update("op_u", "hall_lamp", "9.9.9"))
            .unwrap_err();
        assert_eq!(e.code, code::INVALID_ARGUMENTS);
        s.firmware_start(&update("op_u", "hall_lamp", "1.3.0")).unwrap();
        assert_eq!(
            fw(&s, "hall_lamp").updating.map(|u| u.op).as_deref(),
            Some("op_u")
        );
        assert_eq!(
            s.firmware_start(&update("op_v", "hall_lamp", "1.3.0"))
                .unwrap_err()
                .code,
            code::BUSY
        );
        pass(&mut s, 20).await;
        // Installing: it restarts and cannot be stopped.
        assert!(!s.devices[&s.by_id["hall_lamp"]].online);
        assert_eq!(
            s.firmware_cancel("op_u").map(|r| r.unwrap_err().code),
            Some(code::BUSY)
        );
        pass(&mut s, 4).await;
        let d = &s.devices[&s.by_id["hall_lamp"]];
        assert!(d.online);
        assert_eq!(
            d.device.versions.as_ref().and_then(|v| v.software.as_deref()),
            Some("1.3.0")
        );
        let lamp = fw(&s, "hall_lamp");
        assert!(lamp.update.is_none() && lamp.updating.is_none(), "{lamp:?}");
        let listed = s.home.devices.iter().find(|d| d.id == "hall_lamp").unwrap();
        assert_eq!(
            listed
                .firmware
                .as_ref()
                .map(|f| (f.version.as_str(), f.update.is_none())),
            Some(("1.3.0", true))
        );
        assert!(s.fw_runs.is_empty());
    }

    /// The kettle's update fails half way and stays offered; the motion
    /// sensor's waits for it to wake up and can be stopped meanwhile.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn an_update_fails_and_one_waiting_is_stopped() {
        let mut s = demo().await;
        s.firmware_check(FirmwareCheckParams::new("op_c").device("kitchen_kettle"))
            .unwrap();
        s.firmware_check(FirmwareCheckParams::new("op_d").device("hall_motion"))
            .unwrap();
        pass(&mut s, 2).await;
        assert!(fw(&s, "hall_lamp").update.is_none(), "only the devices asked for");
        s.firmware_start(&update("op_k", "kitchen_kettle", "1.1.0"))
            .unwrap();
        s.firmware_start(&update("op_m", "hall_motion", "2.1.0")).unwrap();
        pass(&mut s, 4).await;
        assert_eq!(s.fw_runs.get("op_m").map(|r| r.stage), Some(Stage::Waiting));
        assert_eq!(s.firmware_cancel("op_m").map(|r| r.is_ok()), Some(true));
        assert!(fw(&s, "hall_motion").updating.is_none());
        pass(&mut s, 6).await;
        assert!(!s.fw_runs.contains_key("op_k"), "it failed at 40 %");
        let kettle = fw(&s, "kitchen_kettle");
        assert!(kettle.updating.is_none());
        assert_eq!(kettle.update.map(|u| u.version).as_deref(), Some("1.1.0"));
        let d = &s.devices[&s.by_id["kitchen_kettle"]];
        assert_eq!(
            d.device.versions.as_ref().and_then(|v| v.software.as_deref()),
            Some("1.0.4")
        );
        // A device without firmware is not looked up.
        let e = s
            .firmware_check(FirmwareCheckParams::new("op_e").device("living_ceiling"))
            .unwrap_err();
        assert_eq!(e.code, code::UNSUPPORTED_COMMAND);
    }
}
