//! Broken input never ends the module: what SLZB devices, SMHUBs and the
//! update server send, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_protocol::Availability;
use serde_json::Value;

use crate::slzb::model as slzb;
use crate::smhub::model as smhub;
use crate::updates;

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

macro_rules! fixtures {
    ($dir:literal: $($name:literal),*) => {
        [$(($name, include_str!(concat!("../tests/fixtures/", $dir, "/", $name, ".json")))),*]
    };
}

fn read(t: &str) -> Value {
    serde_json::from_str(t).unwrap()
}

#[test]
fn a_slzbs_resources() {
    let all = fixtures!("ultima3": "system", "network", "internet", "radios", "radioflash", "ota", "leds", "updates",
        "lte", "otbr", "zhb");
    for (name, seed) in all {
        let mut whole = slzb::Resources::default();
        for (n, t) in all {
            whole.set(n, read(t));
        }
        broken::json(name, &[seed], 1_000, |t| {
            let v = read(t);
            // Read whole, and pushed as a change.
            let mut res = whole.clone();
            res.set(name, v.clone());
            whole.apply(name, &v);
            for res in [&res, &whole] {
                let seen = res.seen();
                res.chip_mac();
                res.extra();
                slzb::describe(
                    "slzb_x",
                    "a842e3c3a1b2",
                    &seen,
                    Availability::Online,
                    &|_| Availability::Online,
                    &BTreeMap::new(),
                    None,
                );
                slzb::system_values(res.get("system"), &seen);
                slzb::network_values(res.get("network"), res.get("lte"), &seen);
                slzb::internet_values(res.get("internet"), false);
                slzb::led_values(res.get("leds"));
                slzb::leds_patch("night_mode", true, res.get("leds"));
                slzb::radio_values(res.get("radios"), "192.168.1.70");
                slzb::radio_down(res, 0);
            }
            // Its own, so that the next change meets a whole one.
            whole.set(name, read(seed));
        });
    }
}

#[test]
fn an_smhubs_resources() {
    let all = fixtures!("smhub": "apps", "metrics", "network", "radios", "services", "system", "updates");
    let mut whole = smhub::HubResources::default();
    for (n, t) in all {
        whole.set(n, read(t));
    }
    let mut seen = smhub::HubSeen::default();
    for (name, seed) in all {
        broken::json(name, &[seed], 1_200, |t| {
            let v = read(t);
            let mut res = whole.clone();
            res.set(name, v);
            seen = res.seen(&seen);
            res.mac();
            res.radio_user(0);
            smhub::is_system(res.get("system"));
            smhub::ethernet_mac(res.get("network"));
            smhub::describe(
                "smhub_x",
                "a842e3c3a1b2",
                &seen,
                false,
                Availability::Online,
                &BTreeMap::new(),
            );
            smhub::metrics_values(res.get("metrics"));
            smhub::network_values(res.get("network"));
            smhub::program_values(&res, &seen);
            smhub::radio_values(res.get("radios"));
        });
    }
}

#[test]
fn the_update_servers_lists() {
    let seeds = fixtures!("ultima3": "esps3", "zb0", "zb1").map(|(_, t)| t);
    broken::json("update list", &seeds, 3_000, |t| {
        let v = read(t);
        for channel in ["release", "dev", ""] {
            updates::core_offer(&v, "v3.0.0", channel, true);
            for mode in ["coordinator", "router", "thread_rcp", "zwave_eu"] {
                updates::radio_offer(&v, mode, Some(20_200_101), channel);
            }
        }
    });
    let seeds = [
        "v3.4.5.dev1",
        "1.0.3-2~dev3",
        "<p>New &amp; &#8364; &#x20AC;<br>€</p>",
    ];
    broken::text("version", &seeds, 40_000, |t| {
        updates::Version::parse(t);
        updates::plain_text(t);
        updates::cut(t, 5);
        smhub::newer(t, "1.0.3");
        smhub::part_id("program_", t);
        slzb::mac12(t).map(|m| slzb::colons(&m));
    });
}
