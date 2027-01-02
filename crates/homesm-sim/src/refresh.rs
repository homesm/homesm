//! A device that is back: brought back online with or without a report,
//! and read again when the core asks (`device.refresh`), as a module reads
//! a device that is back after it could not be reached
//! (`docs/development/simulated-module.md`, "Diagnostics").

use homesm_protocol::{Availability, RpcError, code};

use crate::sim::{Report, Sim, send};

impl Sim {
    /// Brings a device back online. With [`Report::All`] it reports every
    /// value, as a device that is back does; otherwise it reports nothing,
    /// and with [`Report::None`] it answers no read either until it reports
    /// by itself.
    pub(crate) fn back(&mut self, key: u32, report: Report) {
        // Nothing on a network that is stopped or starting answers.
        if self.devices.get(&key).is_some_and(|d| self.network_down(d)) {
            return;
        }
        if report == Report::All {
            self.set_online(key, true);
            if let Some(d) = self.devices.get_mut(&key) {
                d.quiet = false;
            }
            return;
        }
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        dev.quiet = report == Report::None;
        if dev.online {
            return;
        }
        dev.online = true;
        dev.device.availability = Availability::Online;
        if dev.device.left_at.is_some() {
            dev.device.left_at = None;
            dev.device.joined_at = Some(crate::clock::now_ms());
            self.notifier.device(dev.device.clone());
        } else {
            self.notifier.availability(&dev.id, Availability::Online);
        }
        tracing::info!("{} is online and reported nothing", dev.id);
    }

    /// `device.refresh`: the device reports every value again. One with a
    /// battery sleeps and is not read on request; one that is offline, or
    /// back but quiet, does not answer the read.
    pub(crate) fn refresh(&mut self, id: &str) -> Result<(), RpcError> {
        let key = self.key_of(id)?;
        let Some(dev) = self.devices.get(&key) else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        };
        if dev.values.iter().any(|v| v.capability == "battery") {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{id} sleeps and is not read on request; it reports when it wakes up"),
            ));
        }
        if !dev.online || dev.quiet {
            tracing::info!("{id} did not answer the read");
            return Ok(());
        }
        for i in 0..dev.values.len() {
            send(&self.notifier, dev, i, None);
        }
        tracing::info!("{id} was read again");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::home::DeviceSpec;
    use crate::sim::Action;
    use crate::types::DeviceType;

    fn sim() -> Sim {
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let dir = std::env::temp_dir().join(format!("homesm-sim-refresh-{}", homesm_base::ids::random(8)));
        Sim::new(&dir, notifier)
    }

    async fn with(s: &mut Sim, ty: DeviceType, id: &str) -> u32 {
        let dev = s.build(&DeviceSpec::new(ty, id, id, None), false, None).unwrap();
        s.add(dev).await;
        s.by_id[id]
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_device_back_without_a_report_answers_a_read_or_not() {
        let mut s = sim();
        let plug = with(&mut s, DeviceType::Plug, "plug").await;
        let sensor = with(&mut s, DeviceType::ClimateSensor, "cellar").await;
        let off = |dev: &str| Action::Offline {
            dev: Some(dev.into()),
            seconds: None,
            stay: false,
        };
        let on = |dev: &str, report| Action::Online {
            dev: Some(dev.into()),
            report,
        };

        s.act(off("plug"), None).await.unwrap();
        assert!(
            s.refresh("plug").is_ok(),
            "an offline device does not answer, but is asked"
        );
        s.act(on("plug", Report::Read), None).await.unwrap();
        let d = &s.devices[&plug];
        assert!(d.online && !d.quiet);
        assert_eq!(d.device.availability, Availability::Online);
        assert!(s.refresh("plug").is_ok());

        s.act(off("plug"), None).await.unwrap();
        s.act(on("plug", Report::None), None).await.unwrap();
        assert!(
            s.devices[&plug].quiet,
            "back, and silent until it reports by itself"
        );
        s.act(on("plug", Report::All), None).await.unwrap();
        assert!(!s.devices[&plug].quiet);

        let e = s.refresh("cellar").unwrap_err();
        assert_eq!(e.code, code::UNSUPPORTED_COMMAND, "a battery device sleeps");
        assert!(s.devices[&sensor].online);
        assert_eq!(s.refresh("nowhere").unwrap_err().code, code::UNKNOWN_DEVICE);
    }
}
