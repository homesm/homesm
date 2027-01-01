//! homesm-sim: the simulated-devices module (id `sim`).
//!
//! It simulates the devices of a home from `home.yaml` in its data folder
//! (`docs/development/simulated-module.md`) and speaks the full module
//! protocol through the module kit: lamps, plugs, sensors, remotes and LED
//! strips whose values follow the time of day, the sun, random walks and
//! steps; commands answered as each device is set to answer; events and
//! faults on request; any number of sensors for measurements.

mod ahead;
mod behave;
mod clock;
mod commands;
mod firmware;
mod home;
mod library;
mod living;
mod machines;
mod networks;
mod plan;
mod radar;
mod reconnect;
mod refresh;
mod replies;
mod setup;
mod sim;
mod speech;
mod stills;
#[cfg(test)]
mod story;
mod types;
mod weather;

use homesm_modkit::Args;
use homesm_protocol::{ModuleInfo, SetupFlow, connects};

/// What the module tells the core in `hello`. It connects like Zigbee,
/// Bluetooth and Wi-Fi devices, so that "Add a device" can be tried with
/// it; the core turns it on by no card.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("sim", "Simulated devices", env!("CARGO_PKG_VERSION"))
        .offers(&[
            "setup",
            "pairing",
            "remove",
            "replace",
            "firmware",
            "diagnostics",
            "refresh",
            "library",
            "forecast",
        ])
        .setup(
            setup::FLOWS
                .iter()
                .map(|(id, title)| SetupFlow::new(*id, *title))
                .chain(networks::flows())
                .chain([reconnect::flow()])
                .collect(),
        )
        .connects(&[connects::ZIGBEE, connects::BLUETOOTH, connects::LAN])
        .brands(&["Simulated devices"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("sim");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut sim = sim::Sim::new(&dir, notifier);
        sim.start().await;
        sim.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn info_lists_the_flows() {
        let i = super::info();
        assert_eq!(i.id, "sim");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            flows,
            [
                "demo",
                "add",
                "event",
                "faults",
                "scale",
                "lines",
                "zigbee",
                "channel",
                "bluetooth",
                "bluetooth_add",
                "lan",
                "reconnect"
            ]
        );
        assert_eq!(i.connects, ["zigbee", "bluetooth", "lan"]);
    }
}
