//! A radar's positions: passed to screens at most every 200 ms, the latest
//! of each; kept in memory only: not in `state.db`, history or the activity
//! log; a position that cannot be had is no position. The sensor's field
//! of view and range, and its occupancy, are kept like any value.

use std::time::Duration;

use homesm_base::time::now_ms;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::Value as Json;

use super::*;
use crate::api::tests::home;
use crate::core::lock;
use crate::events::Topic;

const MODULE: &str = "esphome";

fn radar() -> proto::Device {
    proto::Device::new(
        "radar",
        vec![Identifier::new("mac", "a8:42:e3:c3:a1:b2")],
        Availability::Online,
        vec![
            Part::new("main", vec![PartCapability::new("occupancy")]),
            Part::new(
                "target_1",
                vec![PartCapability::new("target_position").with_values(&["speed", "field", "range"])],
            ),
        ],
    )
    .kind("motion_sensor")
    .model("LD2450")
}

fn reading(part: &str, cap: &str, value: &str, data: Data) -> Reading {
    Reading::new("radar", part, cap, value, data)
        .at(now_ms())
        .quality(Quality::Fresh)
}

/// The x of every reading of the radar's values topic sent so far.
fn xs_sent(rx: &mut crate::events::Shown) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        let Topic::Values { readings, .. } = &e.topic else {
            continue;
        };
        let list: Json = serde_json::from_str(&format!("[{}]", readings.text())).unwrap();
        let xs: Vec<f64> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["value"] == "x")
            .filter_map(|r| r["data"].as_f64())
            .collect();
        if !xs.is_empty() {
            out.push(xs);
        }
    }
    out
}

#[tokio::test]
async fn positions_reach_screens_five_times_a_second_and_are_never_kept() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![radar()], true);
    let did = lock(&c.model).device_id_for(MODULE, "radar").cloned().unwrap();
    let mut rx = c.bus.subscribe_shown();

    // The field and range, and someone coming in.
    c.module_readings(
        MODULE,
        vec![
            reading("target_1", "target_position", "field", Data::Number(120.0)),
            reading("target_1", "target_position", "range", Data::Number(6.0)),
            reading("main", "occupancy", "occupied", Data::Bool(true)),
        ],
    );
    // Ten positions within a few milliseconds: the first goes at once, the
    // latest of the rest after 200 ms.
    for i in 0..10 {
        c.module_readings(
            MODULE,
            vec![
                reading("target_1", "target_position", "present", Data::Bool(true)),
                reading(
                    "target_1",
                    "target_position",
                    "x",
                    Data::Number(f64::from(i) / 10.0),
                ),
                reading("target_1", "target_position", "y", Data::Number(2.0)),
            ],
        );
    }
    assert_eq!(xs_sent(&mut rx), vec![vec![0.0]]);
    tokio::time::sleep(Duration::from_millis(LIVE_EVERY_MS + 100)).await;
    assert_eq!(xs_sent(&mut rx), vec![vec![0.9]]);
    // Nothing more came: the device's turn ends, and the next goes at once.
    tokio::time::sleep(Duration::from_millis(LIVE_EVERY_MS + 100)).await;
    assert!(lock(&c.live).held.is_empty());
    c.module_readings(
        MODULE,
        vec![reading("target_1", "target_position", "x", Data::Number(1.5))],
    );
    assert_eq!(xs_sent(&mut rx), vec![vec![1.5]]);

    // The model has the position, for a page that opens now.
    let key = |part: &str, cap: &str, v: &str| (did.clone(), part.to_owned(), cap.to_owned(), v.to_owned());
    assert_eq!(
        lock(&c.model).values[&key("target_1", "target_position", "x")].data,
        Data::Number(1.5)
    );

    // Written: the field, the range and the occupancy; never the position.
    c.flush(true).await;
    let ids = |k: (String, String, String, String)| lock(&c.model).value_ids.get(&k).copied();
    let x = ids(key("target_1", "target_position", "x")).unwrap();
    let present = ids(key("target_1", "target_position", "present")).unwrap();
    let field = ids(key("target_1", "target_position", "field")).unwrap();
    let occupied = ids(key("main", "occupancy", "occupied")).unwrap();
    let (last, samples, changes): (Vec<i64>, Vec<i64>, Vec<i64>) =
        c.db.call(|dbs| {
            let read = |conn: &rusqlite::Connection, sql: &str| -> Vec<i64> {
                let Ok(mut st) = conn.prepare(sql) else {
                    return Vec::new();
                };
                st.query_map([], |r| r.get(0))
                    .map(|rows| rows.filter_map(Result::ok).collect())
                    .unwrap_or_default()
            };
            let last = read(&dbs.state, "SELECT value_id FROM last");
            let week = dbs.history(now_ms())?;
            let samples = read(week, "SELECT value_id FROM sample");
            let changes = read(week, "SELECT value_id FROM state_change");
            Ok::<_, String>((last, samples, changes))
        })
        .await
        .unwrap();
    assert!(last.contains(&field) && last.contains(&occupied), "{last:?}");
    assert!(!last.contains(&x) && !last.contains(&present), "{last:?}");
    assert!(samples.contains(&field), "{samples:?}");
    assert!(!samples.contains(&x), "{samples:?}");
    assert!(changes.contains(&occupied), "{changes:?}");
    assert!(!changes.contains(&present), "{changes:?}");
    // The activity log has the occupancy, never someone's presence in a target.
    let activity: Vec<Json> = lock(&c.history).recent_activity().map(|a| a.json()).collect();
    assert!(
        activity.iter().any(|a| a["capability"] == "occupancy"),
        "{activity:?}"
    );
    assert!(
        !activity.iter().any(|a| a["capability"] == "target_position"),
        "{activity:?}"
    );

    // A position that cannot be had is none, not the last one.
    c.module_readings(
        MODULE,
        vec![
            Reading::new("radar", "target_1", "target_position", "x", Data::Null)
                .at(now_ms())
                .quality(Quality::Unavailable),
        ],
    );
    let v = lock(&c.model).values[&key("target_1", "target_position", "x")].clone();
    assert_eq!((v.data, v.quality), (Data::Null, Quality::Unavailable));
}
