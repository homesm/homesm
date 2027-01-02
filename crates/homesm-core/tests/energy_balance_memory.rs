//! What a year's energy balance holds (energy/balance.rs), measured through
//! its own structures: a test binary of its own, with this one test, whose
//! allocator counts what every thread holds while it is turned on (the
//! request's, the database's and the blocking task that works the answer
//! out), so it clashes with no other.
//!
//! A home with a grid, a solar, a battery and a charger part and a carbon
//! intensity, every hour of a year stored and ten days of 5-minute rows:
//! the most `GET /energy` holds at once for someone who may see the grid
//! part is at most a mebibyte above what the same answer holds for someone
//! who may see every part but the grid's, who gets no balance.

#![allow(unsafe_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_core::core::lock;
use homesm_core::{Config, Core};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

// ------------------------------------------------------------------ counting

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

/// The system's allocator, counting what the threads that turn it on hold,
/// and the most they held since it was reset.
struct Counting;

fn counting_here() -> bool {
    ON.load(Ordering::Relaxed)
}

fn size(l: Layout) -> isize {
    isize::try_from(l.size()).unwrap_or(isize::MAX)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: as `System`'s, with the same layout.
        let p = unsafe { System.alloc(l) };
        if !p.is_null() && counting_here() {
            let now = LIVE.fetch_add(size(l), Ordering::Relaxed) + size(l);
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p` came from `alloc` with this layout.
        unsafe { System.dealloc(p, l) };
        if counting_here() {
            LIVE.fetch_sub(size(l), Ordering::Relaxed);
        }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Allocations counted, or no longer.
fn count(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

// ------------------------------------------------------------------ the home

const MODULE: &str = "zigbee";
const PASSWORD: &str = "a long test password";

/// A request through the program's routes; its status, JSON and cookie.
async fn ask(
    core: &Arc<Core>,
    cookie: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> (StatusCode, Json, Option<String>) {
    let app = homesm_core::app(core.clone());
    let peer: SocketAddr = "192.168.1.20:50000".parse().unwrap();
    let mut b = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-requested-with", "homesm")
        .extension(ConnectInfo(peer));
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    let req = match body {
        Some(j) => b
            .header("content-type", "application/json")
            .body(Body::from(j.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let cookie = r
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Json::Null),
        cookie,
    )
}

fn device(id: &str, kind: &str, caps: Vec<PartCapability>) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("main", caps)],
    )
    .kind(kind)
    .model("Test")
}

fn meter() -> PartCapability {
    PartCapability::new("energy_meter").with_values(&["exported"])
}

fn reading(id: &str, cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, "main", cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model).device_id_for(MODULE, mdev).cloned().unwrap()
}

/// The most `path` holds at once, on every thread.
async fn peak_of(core: &Arc<Core>, cookie: &str, path: &str) -> isize {
    LIVE.store(0, Ordering::Relaxed);
    PEAK.store(0, Ordering::Relaxed);
    count(true);
    let (status, json, _) = ask(core, Some(cookie), "GET", path, None).await;
    drop(json);
    count(false);
    assert_eq!(status, StatusCode::OK);
    PEAK.load(Ordering::Relaxed)
}

#[tokio::test]
async fn a_years_balance_holds_at_most_a_mebibyte_more() {
    let dir = std::env::temp_dir().join(format!("homesm-balance-{}-{}", std::process::id(), now_ms()));
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    let (status, _, admin) = ask(
        &core,
        None,
        "POST",
        "/system/setup",
        Some(json!({
            "home_name": "Test home", "time_zone": "Europe/London",
            "person": { "name": "Amy", "user": "amy", "password": PASSWORD },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the first run");
    let admin = admin.unwrap();
    // Energy is off in a new home until an administrator turns it on.
    let (status, json, _) = ask(
        &core,
        Some(&admin),
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    core.module_devices(
        MODULE,
        vec![
            device("mains", "grid_meter", vec![meter()]),
            device("pv", "solar_inverter", vec![meter()]),
            device(
                "bat",
                "home_battery",
                vec![
                    PartCapability::new("energy_storage").with_values(&["capacity"]),
                    meter(),
                ],
            ),
            device("car", "ev_charger", vec![meter()]),
            device(
                "grid_co2",
                "sensor",
                vec![PartCapability::new("carbon_intensity")],
            ),
        ],
        true,
    );
    for (dev, role) in [
        ("mains", "grid"),
        ("pv", "solar"),
        ("bat", "battery"),
        ("car", "charger"),
    ] {
        let (status, json, _) = ask(
            &core,
            Some(&admin),
            "PATCH",
            &format!("/devices/{}", id_of(&core, dev)),
            Some(json!({ "parts": { "main": { "energy": { "role": role } } } })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dev}: {json}");
    }
    let to = homesm_core::energy::roles::hour_of(now_ms()) - HOUR;
    let from = to - 365 * DAY;
    // One reading of each value long before, for its value; the battery's
    // capacity as the device gives it.
    let long_ago = from - 30 * DAY;
    core.module_readings(
        MODULE,
        vec![
            reading("mains", "energy_meter", "imported", 0.0, long_ago),
            reading("mains", "energy_meter", "exported", 0.0, long_ago),
            reading("pv", "energy_meter", "exported", 0.0, long_ago),
            reading("bat", "energy_meter", "imported", 0.0, long_ago),
            reading("bat", "energy_meter", "exported", 0.0, long_ago),
            reading("bat", "energy_storage", "level", 50.0, long_ago),
            reading("bat", "energy_storage", "capacity", 10_000.0, long_ago),
            reading("car", "energy_meter", "imported", 0.0, long_ago),
            reading("grid_co2", "carbon_intensity", "intensity", 300.0, long_ago),
        ],
    );
    core.flush(true).await;
    let vid = |dev: &str, cap: &str, value: &str| -> i64 {
        let id = id_of(&core, dev);
        lock(&core.model)
            .value_ids
            .get(&(id, "main".to_owned(), cap.to_owned(), value.to_owned()))
            .copied()
            .unwrap()
    };
    let totals = vec![
        (vid("mains", "energy_meter", "imported"), 600.0),
        (vid("mains", "energy_meter", "exported"), 120.0),
        (vid("pv", "energy_meter", "exported"), 360.0),
        (vid("bat", "energy_meter", "imported"), 240.0),
        (vid("bat", "energy_meter", "exported"), 180.0),
        (vid("car", "energy_meter", "imported"), 120.0),
    ];
    let (level, co2) = (
        vid("bat", "energy_storage", "level"),
        vid("grid_co2", "carbon_intensity", "intensity"),
    );
    core.db
        .call(move |dbs| {
            let e = |x: rusqlite::Error| x.to_string();
            let tx = dbs.stats.unchecked_transaction().map_err(e)?;
            {
                let mut hour = tx
                    .prepare(&format!(
                        "INSERT OR REPLACE INTO stat_hour (d, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 12)",
                        homesm_core::db::HOUR_BUCKET
                    ))
                    .map_err(e)?;
                let mut five = tx
                    .prepare(&format!(
                        "INSERT OR REPLACE INTO stat_5min (q, value_id, start, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, 1)",
                        homesm_core::db::FIVE_BUCKET
                    ))
                    .map_err(e)?;
                for i in 0..365 * 24 {
                    let t = from + i * HOUR;
                    for (v, x) in &totals {
                        let last = x * (i + 1) as f64;
                        hour.execute(rusqlite::params![v, t, None::<f64>, x, last])
                            .map_err(e)?;
                    }
                    hour.execute(rusqlite::params![co2, t, 300.0, None::<f64>, 300.0])
                        .map_err(e)?;
                }
                // A cycle a day, from 20 % to 80 %, from the week before.
                for i in -7 * 24..365_i64 * 24 {
                    let l = 20.0 + 60.0 * (i.rem_euclid(24) as f64 / 23.0);
                    hour.execute(rusqlite::params![level, from + i * HOUR, l, None::<f64>, l])
                        .map_err(e)?;
                }
                for i in 0..10 * 24 * 12 {
                    let t = to - 10 * DAY + i * 5 * MINUTE;
                    for (v, x) in &totals {
                        five.execute(rusqlite::params![v, t, x / 12.0, 0.0]).map_err(e)?;
                    }
                }
            }
            tx.commit().map_err(e)
        })
        .await
        .unwrap();
    // Bo may see every part but the grid's: the same answer, without the
    // balance.
    let see: serde_json::Map<String, Json> = ["pv", "bat", "car", "grid_co2"]
        .iter()
        .map(|d| (id_of(&core, d), json!("see")))
        .collect();
    let (status, json, _) = ask(
        &core,
        Some(&admin),
        "POST",
        "/people",
        Some(json!({ "name": "Bo", "user": "bo", "password": PASSWORD, "rights": { "home": "none", "devices": see } })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{json}");
    let (status, json, bo) = ask(
        &core,
        None,
        "POST",
        "/session/sign-in",
        Some(json!({ "user": "bo", "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let bo = bo.unwrap();
    let path = format!("/energy?from={}&to={}", format_rfc3339(from), format_rfc3339(to));
    let (_, a, _) = ask(&core, Some(&admin), "GET", &path, None).await;
    assert!(a["battery"]["losses_wh"].is_number(), "{}", a["battery"]);
    assert!(a["flows"].as_array().is_some_and(|f| !f.is_empty()), "{a}");
    let (_, b, _) = ask(&core, Some(&bo), "GET", &path, None).await;
    assert!(b.get("battery").is_none() && b.get("flows").is_none(), "{b}");
    // Once each first, for what a first answer readies.
    peak_of(&core, &bo, &path).await;
    peak_of(&core, &admin, &path).await;
    let without = peak_of(&core, &bo, &path).await;
    let with = peak_of(&core, &admin, &path).await;
    let extra = with - without;
    eprintln!("a year's balance: {extra} bytes more at most ({with} with it, {without} without)");
    assert!(
        extra <= 1 << 20,
        "{extra} bytes more ({with} with the balance, {without} without)"
    );
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}
