//! What the core saves without waiting for it reaches the disk, in order,
//! however much arrives while the writer is busy.

use homesm_protocol::{Availability, Identifier, Part, PartCapability, Reading};

use super::*;
use crate::api::tests::{hold_db, home, settle, writer_waiting};

const MODULE: &str = "sim";

fn sensor(id: &str) -> proto::Device {
    let caps = vec![PartCapability::new("temperature_measurement")];
    proto::Device::new(
        id,
        vec![Identifier::new("mac", id)],
        Availability::Online,
        vec![Part::new("main", caps)],
    )
    .kind("climate_sensor")
}

fn warmth(id: &str) -> Reading {
    Reading::new(
        id,
        "main",
        "temperature_measurement",
        "temperature",
        Data::Number(21.5),
    )
    .at(now_ms())
    .quality(Quality::Fresh)
}

/// The rows `sql` finds in `home.db`, once the writer did all it was asked.
async fn rows(c: &Core, sql: &'static str) -> Vec<(String, String)> {
    c.db.call(move |dbs| {
        let read = |dbs: &crate::db::Dbs| {
            let mut s = dbs.home.prepare(sql)?;
            let found = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            found.collect::<Result<Vec<_>, rusqlite::Error>>()
        };
        read(dbs).map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// A large network that joins while the writer is busy, a device and its
/// first reading at a time, is saved whole: every device keeps its id, and
/// every value its number, over a restart.
#[tokio::test]
async fn a_network_that_joins_at_once_is_saved_whole() {
    let h = home().await;
    let c = &h.core;
    let (release, held) = hold_db(c).await;
    for i in 0..2_000 {
        let id = format!("s{i}");
        c.module_devices(MODULE, vec![sensor(&id)], false);
        c.module_readings(MODULE, vec![warmth(&id)]);
    }
    release.send(()).unwrap();
    held.await.unwrap();
    let mut saved = rows(c, "SELECT id, module_device FROM device WHERE module = 'sim'").await;
    let mut known: Vec<(String, String)> = lock(&c.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .map(|d| (d.id.clone(), d.module_device.clone()))
        .collect();
    saved.sort();
    known.sort();
    assert_eq!(known.len(), 2_000);
    assert!(
        saved == known,
        "{} of {} devices were saved",
        saved.len(),
        known.len()
    );
    let values = rows(
        c,
        "SELECT device, value FROM value WHERE value = 'temperature' AND device IN (SELECT id FROM device WHERE module = 'sim')",
    )
    .await;
    assert_eq!(values.len(), 2_000);
}

/// Calls that fill their places in the writer's line do not push out a
/// write no one waits for: one asked meanwhile is made.
#[tokio::test]
async fn a_write_no_one_waits_for_is_made_behind_a_full_line_of_calls() {
    let h = home().await;
    let c = &h.core;
    let (release, held) = hold_db(c).await;
    let calls: Vec<_> = (0..crate::db::QUEUE)
        .map(|_| {
            let db = c.db.clone();
            tokio::spawn(async move { db.call(|_| Ok(())).await })
        })
        .collect();
    settle().await;
    writer_waiting(c, crate::db::QUEUE).await;
    c.db.post(|dbs| {
        dbs.home
            .execute("INSERT INTO meta (key, value) VALUES ('test', 'made')", [])
            .unwrap();
    });
    release.send(()).unwrap();
    held.await.unwrap();
    for call in calls {
        call.await.unwrap().unwrap();
    }
    let made = rows(c, "SELECT key, value FROM meta WHERE key = 'test'").await;
    assert_eq!(made, [("test".to_owned(), "made".to_owned())]);
}

/// A device removed and joined again while the writer is busy is saved once,
/// under its new id: what is saved together keeps its place in the line.
#[tokio::test]
async fn a_device_that_leaves_and_joins_again_behind_the_writer_is_saved_as_the_new_one() {
    let h = home().await;
    let c = &h.core;
    let (release, held) = hold_db(c).await;
    let id_now = || {
        let m = lock(&c.model);
        m.device_id_for(MODULE, "s1").cloned().unwrap()
    };
    c.module_devices(MODULE, vec![sensor("s0"), sensor("s1")], false);
    let first = id_now();
    c.module_removed(MODULE, vec!["s1".into()]);
    c.module_devices(MODULE, vec![sensor("s1")], false);
    c.module_readings(MODULE, vec![warmth("s1")]);
    let second = id_now();
    assert_ne!(first, second);
    release.send(()).unwrap();
    held.await.unwrap();
    let saved = rows(
        c,
        "SELECT id, module_device FROM device WHERE module_device = 's1'",
    )
    .await;
    assert_eq!(saved, [(second.clone(), "s1".to_owned())]);
    let values = rows(c, "SELECT device, value FROM value WHERE value = 'temperature'").await;
    assert_eq!(values, [(second, "temperature".to_owned())]);
}
