//! The morning's solar forecast: read at 06:00 from the `hour_N` parts and
//! `today`'s energy, the hour then running kept, two devices added up and
//! read at different moments, a core that starts at 07:30 reading it then
//! and one that starts at 13:00 not at all, today before 06:00 and a day to
//! come not yet, a home with no device, the days of 23 and 25 hours, who
//! may see it by the sun's rule, a device removed since, `include=forecast`
//! on a week refused and beside `rooms`, a home removed taking its days with
//! it and never written again, and one home's failure not stopping the
//! others.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::live::Counting;
use crate::model::{Place, Rights};

const MODULE: &str = "zigbee";
const HOME: &str = "p_home";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn caps(list: &[&str]) -> Vec<PartCapability> {
    list.iter().map(|c| PartCapability::new(c)).collect()
}

/// A solar forecast as the online module gives it: `now`, `today`,
/// `tomorrow` and `hour_1` … `hour_48`.
fn forecaster(id: &str) -> proto::Device {
    let mut parts = vec![
        Part::new("now", caps(&[CAPABILITY])),
        Part::new("today", caps(&[CAPABILITY])),
        Part::new("tomorrow", caps(&[CAPABILITY])),
    ];
    for k in 1..=48 {
        parts.push(Part::new(format!("hour_{k}"), caps(&[CAPABILITY])));
    }
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts,
    )
    .kind("solar_forecast")
    .model("Test")
}

/// A smart meter's grid part.
fn meter(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("grid", caps(&["power_measurement", "energy_meter"]))],
    )
    .kind("power_meter")
    .model("Test")
}

/// A test's role for a device's part, before the live topic first builds
/// the home.
fn role(c: &Core, mdev: &str, part: &str, role: Role) {
    c.energy_live.test_role(
        &id_of(c, mdev),
        part,
        Counting {
            role: Some(role),
            asked: None,
            invert: false,
            top: true,
        },
    );
}

fn inverter(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("main", caps(&["power_measurement", "energy_meter"]))],
    )
    .kind("solar_inverter")
    .model("Test")
}

/// A forecast of `mdev` sent at `t` as its module moves its hours on:
/// `hour_k` starts `k` whole hours after `t`'s, expecting `power(k)` W;
/// `today`'s energy `today` Wh.
fn forecast(c: &Arc<Core>, mdev: &str, t: i64, today: f64, quality: Quality, power: impl Fn(i64) -> f64) {
    let first = t.div_euclid(HOUR) * HOUR;
    let mut list = vec![
        Reading::new(mdev, "today", CAPABILITY, "energy", Data::Number(today))
            .at(t)
            .quality(quality),
    ];
    for k in 1..=48i64 {
        let part = format!("hour_{k}");
        list.push(
            Reading::new(
                mdev,
                &part,
                CAPABILITY,
                "starts",
                Data::Text(format_rfc3339(first + k * HOUR)),
            )
            .at(t)
            .quality(quality),
        );
        list.push(
            Reading::new(mdev, &part, CAPABILITY, "power", Data::Number(power(k)))
                .at(t)
                .quality(quality),
        );
    }
    c.module_readings(MODULE, list);
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn london(c: &Core) -> TimeZone {
    let tz = TimeZone::named("Europe/London").unwrap();
    lock(&c.model).meta.tz = tz.clone();
    tz
}

async fn place(c: &Arc<Core>, id: &str) {
    let room = id.to_owned();
    c.db.call(move |dbs| {
        dbs.home
            .execute(
                "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?1, 'room', ?2, 0)",
                rusqlite::params![room, HOME],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: "room".into(),
            parent: Some(HOME.into()),
            order: 0,
            icon: None,
            home: HOME.into(),
        },
    );
}

fn put(c: &Core, mdev: &str, place: &str) {
    let id = id_of(c, mdev);
    lock(&c.model).devices.get_mut(&id).unwrap().place = Some(place.into());
}

/// `forecast` of `GET /energy` for the day that holds `day`, as `who` gets
/// it; it fits the contract.
async fn asked(c: &Arc<Core>, who: &str, day: &str) -> Json {
    let r = call(
        c,
        As::Cookie(who),
        None,
        "GET",
        &format!("/energy?period=day&at={day}&include=forecast"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let f = r.json["forecast"].clone();
    if !f.is_null() {
        fits(&f);
    }
    f
}

fn fits(v: &Json) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    crate::energy::tests::conforms(
        &root["components"]["schemas"]["EnergyForecast"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

fn hours(f: &Json) -> Vec<(String, f64)> {
    f["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| (h["start"].as_str().unwrap().to_owned(), h["wh"].as_f64().unwrap()))
        .collect()
}

/// The days `home.db` keeps of a home.
async fn stored(c: &Arc<Core>, home: &str) -> i64 {
    let home = home.to_owned();
    c.db.call(move |dbs| {
        dbs.home
            .query_row(
                "SELECT count(*) FROM energy_forecast WHERE home = ?1",
                rusqlite::params![home],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// Read at 06:00 of 15 June (UTC+2): the hours of the `hour_N` parts that
/// start that day, 07:00 to 23:00, each its power times the hour, and the
/// day's total from `today`; the hours of the 16th and a part not fresh are
/// left out, and so are the hours gone by before it was read.
#[tokio::test]
async fn read_at_six_from_the_hour_parts_and_todays_energy() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "roof", six, 22500.0, Quality::Fresh, |k| 100.0 * k as f64);
    // One hour's power stale: left out.
    c.module_readings(
        MODULE,
        vec![
            Reading::new("roof", "hour_3", CAPABILITY, "power", Data::Number(300.0))
                .at(six + 1)
                .quality(Quality::Stale),
        ],
    );
    // Before 06:00 nothing is read.
    take(c, six - 1).await;
    assert_eq!(stored(c, HOME).await, 0);
    take(c, six).await;
    let f = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    assert_eq!(f["taken"], "2026-06-15T05:00:00.000Z", "{f}");
    assert_eq!(f["devices"], json!([id_of(c, "roof")]), "{f}");
    assert_eq!(f["wh"], 22500.0, "{f}");
    let hs = hours(&f);
    // 07:00 (05:00 UTC) to 23:00 (21:00 UTC), but 09:00.
    assert_eq!(hs.len(), 16, "{f}");
    assert_eq!(hs[0], ("2026-06-15T06:00:00.000Z".to_owned(), 100.0), "{f}");
    assert_eq!(hs[1], ("2026-06-15T07:00:00.000Z".to_owned(), 200.0), "{f}");
    assert_eq!(hs[2], ("2026-06-15T09:00:00.000Z".to_owned(), 400.0), "{f}");
    assert_eq!(hs[15], ("2026-06-15T22:00:00.000Z".to_owned(), 1700.0), "{f}");
    // The core reads what a device forecasts once: a later forecast that
    // morning changes nothing.
    forecast(c, "roof", six + HOUR, 99999.0, Quality::Fresh, |_| 5.0);
    take(c, six + HOUR).await;
    let again = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    assert_eq!(again, f);
    // Another day of the home's has none: the 14th was not read.
    assert_eq!(
        asked(c, &sa, "2026-06-14T11:00:00Z").await,
        json!({ "missing": "not_taken" })
    );
}

/// Two forecast devices (east and west panels) add up, hour by hour and in
/// the day's total; a device without `today`'s energy adds its hours.
#[tokio::test]
async fn two_forecast_devices_add_up() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("east"), forecaster("west")], true);
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "east", six, 12000.0, Quality::Fresh, |k| {
        if k <= 6 { 800.0 } else { 100.0 }
    });
    forecast(c, "west", six, 0.0, Quality::Fresh, |k| {
        if k <= 6 { 50.0 } else { 600.0 }
    });
    // West's energy of today never came: its hours stand for it.
    let west = id_of(c, "west");
    lock(&c.model).values.remove(&(
        west,
        "today".to_owned(),
        CAPABILITY.to_owned(),
        "energy".to_owned(),
    ));
    take(c, six).await;
    let f = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    let mut both = vec![id_of(c, "east"), id_of(c, "west")];
    both.sort();
    assert_eq!(f["devices"], json!(both), "{f}");
    let hs = hours(&f);
    assert_eq!(hs.len(), 17, "{f}");
    assert_eq!(hs[0].1, 850.0, "{f}");
    assert_eq!(hs[16].1, 700.0, "{f}");
    // West's hours: 6 × 50 + 11 × 600.
    assert_eq!(f["wh"], 12000.0 + 300.0 + 6600.0, "{f}");
}

/// A core that starts at 07:30 reads the forecast then, once its device's
/// values are fresh (they are stale from the start until the module sends
/// them), the hours from 08:00 on; after a restart the morning's reading
/// stands. One that starts at 13:00 reads nothing: the day is `not_taken`.
#[tokio::test]
async fn a_core_started_at_half_past_seven_reads_it_then_and_one_at_one_never() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    let half_past_seven = at("2026-06-15T06:30:00Z");
    // What the core kept from before it started: stale.
    forecast(
        c,
        "roof",
        half_past_seven - DAY_MS,
        21000.0,
        Quality::Stale,
        |_| 400.0,
    );
    take(c, half_past_seven - 60_000).await;
    assert_eq!(stored(c, HOME).await, 0, "nothing fresh, nothing read");
    forecast(c, "roof", half_past_seven, 23000.0, Quality::Fresh, |_| 500.0);
    take(c, half_past_seven).await;
    let f = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    assert_eq!(f["taken"], "2026-06-15T06:30:00.000Z", "{f}");
    let hs = hours(&f);
    assert_eq!(hs[0].0, "2026-06-15T07:00:00.000Z", "08:00 first: {f}");
    assert_eq!(hs.len(), 16, "08:00 to 23:00: {f}");
    assert_eq!(f["wh"], 23000.0, "{f}");
    // A restart: what was read that morning is read from home.db, not again.
    lock(&c.energy_forecast.homes).clear();
    forecast(c, "roof", half_past_seven + HOUR, 1.0, Quality::Fresh, |_| 1.0);
    take(c, half_past_seven + HOUR).await;
    assert_eq!(asked(c, &sa, "2026-06-15T11:00:00Z").await, f);

    // The next day the core starts at 13:00.
    let one = at("2026-06-16T12:00:00Z");
    forecast(c, "roof", one, 20000.0, Quality::Fresh, |_| 300.0);
    take(c, one).await;
    assert_eq!(
        asked(c, &sa, "2026-06-16T11:00:00Z").await,
        json!({ "missing": "not_taken" })
    );
    assert_eq!(stored(c, HOME).await, 1);
}

const DAY_MS: i64 = 24 * HOUR;

fn asker(person: &str, rights: Rights) -> Principal {
    Principal {
        person: person.into(),
        read_all: rights.is_admin(),
        rights,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: HOME.into(),
        installation: Right::None,
        building: false,
    }
}

/// With nothing read, why: today before 06:00 and until 12:00 `not_yet`,
/// from 12:00 `not_taken`, a day to come `not_yet`; a home with no
/// forecast device `no_device`.
#[tokio::test]
async fn not_yet_before_it_is_read_and_no_device_without_one() {
    let h = home().await;
    let c = &h.core;
    let tz = london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let admin = asker(&amy, Rights::administrator());
    // No device: `no_device`, today and any day.
    assert_eq!(
        asked(c, &sa, &format_rfc3339(now_ms())).await,
        json!({ "missing": "no_device" })
    );
    assert_eq!(
        asked(c, &sa, "2026-06-15T11:00:00Z").await,
        json!({ "missing": "no_device" })
    );
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    let day = Local::at(&tz, at("2026-06-15T11:00:00Z"));
    let why = |t: &str| {
        let m = lock(&c.model);
        let sun = Sun {
            grid: Vec::new(),
            solar: Vec::new(),
        };
        answer(&m, &admin, &sun, None, &day, at(t)).unwrap()["missing"].clone()
    };
    assert_eq!(why("2026-06-15T04:59:00Z"), "not_yet", "before 06:00");
    assert_eq!(why("2026-06-15T10:59:00Z"), "not_yet", "before 12:00");
    assert_eq!(why("2026-06-15T11:00:00Z"), "not_taken", "from 12:00");
    assert_eq!(why("2026-06-14T13:00:00Z"), "not_yet", "a day to come");
    // Through the API: tomorrow is a day to come.
    let tomorrow = format_rfc3339(now_ms() + DAY_MS);
    assert_eq!(asked(c, &sa, &tomorrow).await, json!({ "missing": "not_yet" }));
}

/// The days the clocks change: 29 March 2026 has 23 hours, 25 October 25.
/// Each takes the hours that start in it, by its own midnights, and its
/// 06:00 is read by the day's own offset.
#[tokio::test]
async fn a_day_of_23_hours_and_one_of_25() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    // 29 March: 06:00 is 04:00 UTC (summer time since 02:00); the 30th
    // begins at 22:00 UTC.
    let six = at("2026-03-29T05:00:00Z");
    forecast(c, "roof", six - HOUR, 9000.0, Quality::Fresh, |_| 200.0);
    take(c, six - 60_000).await;
    assert_eq!(stored(c, HOME).await, 0, "05:59 is before the morning");
    forecast(c, "roof", six, 9000.0, Quality::Fresh, |_| 200.0);
    take(c, six).await;
    let f = asked(c, &sa, "2026-03-29T11:00:00Z").await;
    let hs = hours(&f);
    assert_eq!(hs.first().unwrap().0, "2026-03-29T06:00:00.000Z", "{f}");
    assert_eq!(
        hs.last().unwrap().0,
        "2026-03-29T22:00:00.000Z",
        "23:00 the last: {f}"
    );
    assert_eq!(hs.len(), 17, "{f}");
    // 25 October: 06:00 is 05:00 UTC (winter time since 03:00); the 26th
    // begins at 23:00 UTC.
    let six = at("2026-10-25T06:00:00Z");
    forecast(c, "roof", six, 4000.0, Quality::Fresh, |_| 100.0);
    take(c, six).await;
    let f = asked(c, &sa, "2026-10-25T11:00:00Z").await;
    let hs = hours(&f);
    assert_eq!(hs.first().unwrap().0, "2026-10-25T07:00:00.000Z", "{f}");
    assert_eq!(
        hs.last().unwrap().0,
        "2026-10-25T23:00:00.000Z",
        "23:00 the last: {f}"
    );
    assert_eq!(hs.len(), 17, "{f}");
    assert_eq!(f["taken"], "2026-10-25T06:00:00.000Z", "{f}");
}

/// Who may see it, by the sun's rule. With no solar part: each person the
/// forecast devices they may see, `no_device` with none. With a solar part
/// and no grid part: whoever may see the solar part gets the whole
/// forecast, `devices` naming those they may see, and someone who may see
/// only a forecast device gets none. With a grid part too: whoever may see
/// the grid part gets it, and someone who may see the inverter alone none.
#[tokio::test]
async fn who_may_see_it() {
    let six = at("2026-06-15T05:00:00Z");
    let rooms = |list: &[&str]| Rights {
        places: list.iter().map(|p| ((*p).to_owned(), Right::See)).collect(),
        ..Rights::default()
    };
    {
        let h = home().await;
        let c = &h.core;
        london(c);
        for p in ["p_attic", "p_shed"] {
            place(c, p).await;
        }
        c.module_devices(MODULE, vec![forecaster("roof"), forecaster("shed")], true);
        put(c, "roof", "p_attic");
        put(c, "shed", "p_shed");
        forecast(c, "roof", six, 10000.0, Quality::Fresh, |_| 300.0);
        forecast(c, "shed", six, 2000.0, Quality::Fresh, |_| 50.0);
        take(c, six).await;
        let amy = person(c, "amy", Rights::administrator()).await;
        let fred = person(c, "fred", rooms(&["p_attic"])).await;
        let kim = person(c, "kim", rooms(&[])).await;
        let f = asked(c, &session(c, &amy), "2026-06-15T11:00:00Z").await;
        assert_eq!(f["wh"], 12000.0, "{f}");
        let f = asked(c, &session(c, &fred), "2026-06-15T11:00:00Z").await;
        assert_eq!(f["devices"], json!([id_of(c, "roof")]), "{f}");
        assert_eq!(f["wh"], 10000.0, "the roof's alone: {f}");
        assert_eq!(hours(&f)[0].1, 300.0, "{f}");
        let f = asked(c, &session(c, &kim), "2026-06-15T11:00:00Z").await;
        assert_eq!(f, json!({ "missing": "no_device" }));
    }
    {
        let h = home().await;
        let c = &h.core;
        london(c);
        for p in ["p_attic", "p_utility"] {
            place(c, p).await;
        }
        c.module_devices(MODULE, vec![forecaster("roof"), inverter("sun")], true);
        put(c, "roof", "p_attic");
        put(c, "sun", "p_utility");
        role(c, "sun", "main", Role::Solar);
        forecast(c, "roof", six, 10000.0, Quality::Fresh, |_| 300.0);
        take(c, six).await;
        let sol = person(c, "sol", rooms(&["p_utility"])).await;
        let fred = person(c, "fred", rooms(&["p_attic"])).await;
        let f = asked(c, &session(c, &sol), "2026-06-15T11:00:00Z").await;
        assert_eq!(f["wh"], 10000.0, "{f}");
        assert_eq!(f["devices"], json!([]), "the device counts, not named: {f}");
        let f = asked(c, &session(c, &fred), "2026-06-15T11:00:00Z").await;
        assert_eq!(f, Json::Null, "the sun's figures are the solar part's to give");
    }
    {
        let h = home().await;
        let c = &h.core;
        london(c);
        for p in ["p_utility", "p_roof"] {
            place(c, p).await;
        }
        c.module_devices(
            MODULE,
            vec![forecaster("roof"), inverter("sun"), meter("p1")],
            true,
        );
        put(c, "p1", "p_utility");
        put(c, "sun", "p_roof");
        put(c, "roof", "p_roof");
        role(c, "sun", "main", Role::Solar);
        role(c, "p1", "grid", Role::Grid);
        forecast(c, "roof", six, 10000.0, Quality::Fresh, |_| 300.0);
        take(c, six).await;
        // Gina may see the meter: the sun's figures are hers, and the
        // forecast with them.
        let gina = person(c, "gina", rooms(&["p_utility"])).await;
        let f = asked(c, &session(c, &gina), "2026-06-15T11:00:00Z").await;
        assert_eq!(f["wh"], 10000.0, "{f}");
        assert_eq!(f["devices"], json!([]), "{f}");
        // Rui may see the inverter and the forecast device on the roof, not
        // the meter: the sun is the grid's to give.
        let rui = person(c, "rui", rooms(&["p_roof"])).await;
        let f = asked(c, &session(c, &rui), "2026-06-15T11:00:00Z").await;
        assert_eq!(f, Json::Null, "with a grid part the sun is the grid's");
    }
}

/// A forecast device removed since: in a home with no solar part, its past
/// days stay readable for whoever may configure the home, and it is named
/// to them; for anyone else, as for one who saw it then, it counts no more.
#[tokio::test]
async fn a_device_removed_since_counts_for_whoever_may_configure_the_home() {
    let h = home().await;
    let c = &h.core;
    london(c);
    place(c, "p_attic").await;
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    put(c, "roof", "p_attic");
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "roof", six, 10000.0, Quality::Fresh, |_| 300.0);
    take(c, six).await;
    let roof = id_of(c, "roof");
    c.forget_device(&roof);
    let amy = person(c, "amy", Rights::administrator()).await;
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::Configure,
            ..Rights::default()
        },
    )
    .await;
    let fred = person(
        c,
        "fred",
        Rights {
            places: [("p_attic".to_owned(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    for who in [&amy, &cy] {
        let f = asked(c, &session(c, who), "2026-06-15T11:00:00Z").await;
        assert_eq!(f["wh"], 10000.0, "{who}: {f}");
        assert_eq!(f["devices"], json!([roof]), "{who}: {f}");
    }
    let f = asked(c, &session(c, &fred), "2026-06-15T11:00:00Z").await;
    assert_eq!(f, json!({ "missing": "no_device" }));
}

/// `include=forecast` is for one local day: a week is refused, naming it,
/// a span within one day is the day's, one across midnight is refused; a
/// value `include` does not know is refused, `rooms` is taken.
#[tokio::test]
async fn include_forecast_is_for_one_local_day() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "roof", six, 22500.0, Quality::Fresh, |_| 100.0);
    take(c, six).await;
    let get = |q: &str| {
        let path = format!("/energy?{q}");
        let sa = sa.clone();
        async move { call(c, As::Cookie(&sa), None, "GET", &path, None, &[]).await }
    };
    let r = get("period=week&at=2026-06-15T11:00:00Z&include=forecast").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    assert_eq!(r.json["error"]["code"], "bad_request", "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/include", "{}", r.json);
    assert!(
        r.json["error"]["message"].as_str().unwrap().contains("forecast"),
        "{}",
        r.json
    );
    // 09:00 to 15:00 local.
    let r = get("from=2026-06-15T08:00:00Z&to=2026-06-15T14:00:00Z&include=forecast").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["forecast"]["wh"], 22500.0, "{}", r.json);
    // 20:00 to 02:00 local.
    let r = get("from=2026-06-15T19:00:00Z&to=2026-06-16T01:00:00Z&include=forecast").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    let r = get("period=day&include=forecast,weather").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/include", "{}", r.json);
    let r = get("period=week&include=rooms").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = get("period=day&at=2026-06-15T11:00:00Z").await;
    assert_eq!(r.json["forecast"], Json::Null, "only when asked: {}", r.json);
    // Beside rooms, on a day.
    let r = get("period=day&at=2026-06-15T11:00:00Z&include=rooms,forecast").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["forecast"]["wh"], 22500.0, "{}", r.json);
}

/// A home removed takes its days with it.
#[tokio::test]
async fn a_removed_home_takes_its_days_with_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    let f2 = flat.clone();
    c.db.call(move |dbs| {
        write(&dbs.home, &f2, 20619, &Day::default())?;
        write(&dbs.home, HOME, 20619, &Day::default())
    })
    .await
    .unwrap();
    assert_eq!(stored(c, &flat).await, 1);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "DELETE",
        &format!("/installation/homes/{flat}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(stored(c, &flat).await, 0);
    assert_eq!(stored(c, HOME).await, 1, "another home's stays");
}

/// The task looks every minute while a home is in its morning, else at the
/// next 06:00, and at least once an hour.
#[tokio::test]
async fn the_task_looks_in_the_morning() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let t = at("2026-06-15T05:30:00Z");
    assert_eq!(next_look(&lock(&c.model), t), None, "no forecast device: never");
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    let m = lock(&c.model);
    assert_eq!(next_look(&m, t), Some(t + 60_000), "06:30: in a minute");
    let t = at("2026-06-15T02:30:00Z");
    assert_eq!(next_look(&m, t), Some(t + HOUR), "03:30: in an hour, at most");
    let t = at("2026-06-15T04:30:00Z");
    assert_eq!(
        next_look(&m, t),
        Some(at("2026-06-15T05:00:00Z")),
        "05:30: at 06:00"
    );
    let t = at("2026-06-15T11:00:00Z");
    assert_eq!(next_look(&m, t), Some(t + HOUR), "12:00: no more that day");
    drop(m);
    // Energy off in the home: never (energy/switch.rs).
    lock(&c.model).energy.set(HOME, false, 0);
    assert_eq!(next_look(&lock(&c.model), t), None, "energy off: never");
}

/// Read at 06:00 before the module moved its hours on: the hour that began
/// at 06:00, which a part still names, is kept with the hours ahead.
#[tokio::test]
async fn the_hour_then_running_is_kept_while_a_part_names_it() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("roof")], true);
    // Sent at 05:30: hour_1 is 06:00.
    forecast(
        c,
        "roof",
        at("2026-06-15T04:30:00Z"),
        20000.0,
        Quality::Fresh,
        |_| 50.0,
    );
    take(c, at("2026-06-15T05:00:00Z")).await;
    let f = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    let hs = hours(&f);
    assert_eq!(hs[0].0, "2026-06-15T05:00:00.000Z", "06:00 first: {f}");
    assert_eq!(hs.len(), 18, "06:00 to 23:00: {f}");
}

/// Devices read at different moments: east at 06:00, west not before
/// 09:00. An hour holds what the devices whose reading covered it said for
/// it (07:00 to 09:00 east's alone), `wh` each device's whole day, and
/// `taken` the first reading.
#[tokio::test]
async fn devices_read_at_different_moments() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![forecaster("east"), forecaster("west")], true);
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "east", six, 5000.0, Quality::Fresh, |_| 100.0);
    take(c, six).await;
    let nine = six + 3 * HOUR;
    forecast(c, "west", nine, 3000.0, Quality::Fresh, |_| 200.0);
    take(c, nine).await;
    let f = asked(c, &sa, "2026-06-15T11:00:00Z").await;
    assert_eq!(f["taken"], "2026-06-15T05:00:00.000Z", "{f}");
    assert_eq!(f["wh"], 8000.0, "{f}");
    let hs = hours(&f);
    assert_eq!(
        hs[0],
        ("2026-06-15T06:00:00.000Z".to_owned(), 100.0),
        "07:00: {f}"
    );
    assert_eq!(
        hs[2],
        ("2026-06-15T08:00:00.000Z".to_owned(), 100.0),
        "09:00: {f}"
    );
    assert_eq!(
        hs[3],
        ("2026-06-15T09:00:00.000Z".to_owned(), 300.0),
        "10:00: {f}"
    );
}

/// A home whose database call fails is said in the log; the homes after it
/// are still read, and it is at the next look.
#[tokio::test]
async fn one_homes_failure_does_not_stop_the_others() {
    let h = home().await;
    let c = &h.core;
    london(c);
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    crate::api::tests::energy_on(c, &flat).await;
    c.module_devices(MODULE, vec![forecaster("roof"), forecaster("barn")], true);
    let barn = id_of(c, "barn");
    lock(&c.model).devices.get_mut(&barn).unwrap().home = flat.clone();
    let six = at("2026-06-15T05:00:00Z");
    forecast(c, "roof", six, 10000.0, Quality::Fresh, |_| 300.0);
    forecast(c, "barn", six, 2000.0, Quality::Fresh, |_| 50.0);
    // The first home, looked at first, fails.
    *lock(&c.energy_forecast.fail) = Some(HOME.into());
    take(c, six).await;
    assert_eq!(stored(c, HOME).await, 0);
    assert_eq!(stored(c, &flat).await, 1, "the flat after it is read");
    *lock(&c.energy_forecast.fail) = None;
    take(c, six + 60_000).await;
    assert_eq!(stored(c, HOME).await, 1, "read at the next look");
}

/// A look that began before its home was removed writes nothing for it: the
/// write is kept only while the home is there, checked where it is written.
/// (A look and a removal cannot be made to meet on the database thread in
/// a set order here, so the write is tested as it runs there.)
#[tokio::test]
async fn a_removed_home_is_never_written_again() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
        &[],
    )
    .await;
    let flat = r.json["id"].as_str().unwrap().to_owned();
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "DELETE",
        &format!("/installation/homes/{flat}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let f2 = flat.clone();
    c.db.call(move |dbs| {
        write(&dbs.home, &f2, 20619, &Day::default())?;
        write(&dbs.home, HOME, 20619, &Day::default())
    })
    .await
    .unwrap();
    assert_eq!(stored(c, &flat).await, 0, "no row for a home removed");
    assert_eq!(stored(c, HOME).await, 1);
}
