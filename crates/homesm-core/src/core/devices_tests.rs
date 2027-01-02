//! How devices that change together reach the screens.

use std::collections::BTreeSet;

use homesm_protocol::{Availability, Identifier, Part, PartCapability};

use super::*;
use crate::api::Principal;
use crate::api::tests::home;
use crate::model::{Right, Rights};

fn sensors(n: usize) -> Vec<proto::Device> {
    (0..n)
        .map(|i| {
            let id = format!("s{i}");
            let parts = vec![Part::new("main", vec![PartCapability::new("temperature")])];
            proto::Device::new(
                &id,
                vec![Identifier::new("mac", &id)],
                Availability::Online,
                parts,
            )
            .kind("sensor")
            .suggested_name("Sensor")
        })
        .collect()
}

fn principal(rights: Rights) -> Principal {
    Principal {
        person: "u_amy".into(),
        read_all: rights.is_admin(),
        rights,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: "p_home".into(),
        installation: Right::None,
        building: false,
    }
}

/// The devices of each frame of `devices` that `p` is sent.
fn frames(c: &Arc<Core>, p: &Principal, events: &[Arc<crate::events::Event>]) -> Vec<Vec<String>> {
    let topics: BTreeSet<String> = ["devices".to_owned()].into();
    events
        .iter()
        .filter_map(|ev| crate::ws::route(c, p, &topics, ev))
        .map(|text| {
            let frame: Json = serde_json::from_str(&text).unwrap();
            assert_eq!(
                (&frame["type"], &frame["topic"]),
                (&json!("changed"), &json!("devices"))
            );
            let ids = frame["data"].as_array().unwrap().iter();
            ids.map(|d| d["id"].as_str().unwrap().to_owned()).collect()
        })
        .collect()
}

/// A module that connects with 250 devices takes three places on the bus;
/// each person is sent those they see, and with no screen open the events
/// only name the devices.
#[tokio::test]
async fn a_networks_devices_go_in_a_few_frames() {
    let h = home().await;
    let c = &h.core;
    let of_devices = |rx: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>| {
        let mut found = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev.topic, Topic::Devices { .. }) {
                found.push(ev);
            }
        }
        found
    };
    let mut rx = c.bus.subscribe();
    c.module_devices("sim", sensors(1), false);
    let events = of_devices(&mut rx);
    assert_eq!(events.len(), 1);
    assert!(events[0].data.is_null(), "no screen is open");

    let mut rx = c.bus.subscribe_shown();
    c.module_devices("sim", sensors(251), false);
    let events = of_devices(&mut rx);
    let all: BTreeSet<String> = lock(&c.model)
        .devices
        .values()
        .filter(|d| d.module == "sim" && d.module_device != "s0")
        .map(|d| d.id.clone())
        .collect();
    let sent = frames(c, &principal(Rights::administrator()), &events);
    assert_eq!(sent.iter().map(Vec::len).collect::<Vec<_>>(), [100, 100, 50]);
    assert_eq!(sent.into_iter().flatten().collect::<BTreeSet<_>>(), all);

    // A guest of one device is sent that one alone, and of a frame that
    // names none of theirs nothing.
    let one = all.first().unwrap().clone();
    let guest = principal(Rights {
        devices: [(one.clone(), Right::See)].into(),
        ..Rights::default()
    });
    assert_eq!(frames(c, &guest, &events), [[one]]);
}
