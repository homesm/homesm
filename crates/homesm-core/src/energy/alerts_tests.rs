//! The ready-made energy alerts (alerts.rs) on a household of two Hosts, a
//! Young one and a guest: each alert fires once when its condition has held
//! for its time, and again only after it cleared and held again; a
//! protective alert reaches both Hosts and neither the Young one nor the
//! guest, a nudge only those who turned it on, an administrator's list in
//! place of either; the first "I'll look" clears it for both, "That's
//! normal now" keeps it quiet for 7 days or to the next day, "Make it a
//! rule" closes one copy; and who may see and set what.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_base::time::{DAY, HOUR, MINUTE, now_ms};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use serde_json::{Value as Json, json};

use super::alerts::{self, CAUSE_ID};
use super::device::{self, CapacityNow, Figures};
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Estimate, Rights};

const ZIGBEE: &str = "zigbee";

struct Household {
    _h: crate::api::tests::Home,
    c: Arc<Core>,
    amy: String,
    bea: String,
    mia: String,
    gus: String,
    plug: String,
    lamp: String,
}

fn dev(id: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .model("Test")
}

/// Amy and Bea in Hosts, Mia in Young ones, Gus in Guests; an iron on a
/// plug that measures power, a lamp that only switches.
async fn household() -> Household {
    let h = home().await;
    let c = h.core.clone();
    crate::groups::settle(&c).await.unwrap();
    let a = person(&c, "amy", Rights::administrator()).await;
    let amy = session(&c, &a);
    for (who, group) in [
        ("bea", "g_hosts"),
        ("mia", "g_young_ones"),
        ("gus", "g_guests"),
        ("amy", "g_hosts"),
    ] {
        let id = if who == "amy" {
            a.clone()
        } else {
            person(&c, who, Rights::default()).await
        };
        let r = call(
            &c,
            As::Cookie(&amy),
            None,
            "PATCH",
            &format!("/people/{id}"),
            Some(json!({ "groups": [group] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    device::ensure(&c);
    c.module_devices(
        ZIGBEE,
        vec![
            dev("iron", &["onoff", "power_measurement"]),
            dev("lamp", &["onoff"]),
        ],
        true,
    );
    let id = |m: &str| lock(&c.model).device_id_for(ZIGBEE, m).cloned().unwrap();
    let (plug, lamp) = (id("iron"), id("lamp"));
    {
        let mut m = lock(&c.model);
        let d = m.devices.get_mut(&plug).unwrap();
        d.name = "Iron".into();
        let d = m.devices.get_mut(&lamp).unwrap();
        d.name = "Lamp".into();
    }
    Household {
        bea: session(&c, "u_bea"),
        mia: session(&c, "u_mia"),
        gus: session(&c, "u_gus"),
        _h: h,
        c,
        amy,
        plug,
        lamp,
    }
}

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn fits(schema: &str, v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::tests::conforms(
        &root["components"]["schemas"][schema],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// Sets an alert as `s`, checked against the contract.
async fn set(c: &Arc<Core>, s: &str, id: &str, body: Json) -> Answer {
    let r = req(c, s, "PUT", &format!("/energy/alerts/{id}"), Some(body)).await;
    if r.status == StatusCode::OK {
        fits("EnergyAlerts", &r.json);
    }
    r
}

fn power(c: &Arc<Core>, w: f64) {
    c.module_readings(
        ZIGBEE,
        vec![proto::Reading::new("iron", "main", "power_measurement", "power", Data::Number(w)).at(now_ms())],
    );
}

/// The alerts' notifications so far: (person, id, answered, message).
fn notes(c: &Core) -> Vec<(String, String, Option<String>, String)> {
    lock(&c.notifications)
        .iter()
        .filter(|n| n.body["cause"]["id"] == json!(CAUSE_ID))
        .map(|n| {
            (
                n.person.clone(),
                n.id.clone(),
                n.answered.clone(),
                n.body["message"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

fn to(c: &Core) -> Vec<String> {
    let mut v: Vec<String> = notes(c).into_iter().map(|n| n.0).collect();
    v.sort();
    v
}

fn figures() -> Figures {
    Figures {
        energy_today: Some(4200.0),
        cost_today: Some(1.26),
        currency: Some("EUR".into()),
        price_now: Some(0.3),
        ..Figures::default()
    }
}

async fn answer(c: &Arc<Core>, s: &str, note: &str, action: &str) {
    let r = req(
        c,
        s,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": action })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
}

async fn active(c: &Arc<Core>, s: &str) -> Vec<Json> {
    let r = req(c, s, "GET", "/energy/alerts", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyAlerts", &r.json);
    r.json["active"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_part_left_on_reaches_both_hosts_not_a_young_one_nor_a_guest_and_the_first_look_clears_it_for_both()
{
    let x = household().await;
    let c = &x.c;
    let id = format!("left_on:{}:main", x.plug);
    let r = set(c, &x.amy, &id, json!({ "on": true, "limits": { "minutes": 30 } })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = now_ms();
    power(c, 120.0);
    let f = figures();
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0);
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t + 29 * MINUTE).await,
        0,
        "not yet held 30 min"
    );
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 30 * MINUTE).await, 1);
    assert_eq!(to(c), ["u_amy", "u_bea"], "the two Hosts, not Mia nor Gus");
    assert!(
        notes(c)[0].3.contains("Iron has drawn more than 50 W for 30 min"),
        "{:?}",
        notes(c)
    );
    // Once: it holds on and is not sent again.
    alerts::evaluate(c, "p_home", &f, t + 31 * MINUTE).await;
    assert_eq!(notes(c).len(), 2);
    let a = active(c, &x.amy).await;
    assert_eq!(a.len(), 1);
    assert_eq!(
        a[0]["cause"],
        json!({ "device": x.plug, "part": "main", "value": 120.0 })
    );
    // Bea's "I'll look" closes Amy's copy too.
    let bea = notes(c).into_iter().find(|n| n.0 == "u_bea").unwrap();
    answer(c, &x.bea, &bea.1, "look").await;
    let amy = notes(c).into_iter().find(|n| n.0 == "u_amy").unwrap();
    assert_eq!(amy.2.as_deref(), Some("look"));
    assert!(active(c, &x.amy).await.is_empty());
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 40 * MINUTE).await, 0);
    assert_eq!(notes(c).len(), 2, "silent while it still holds");
    // Cleared, then held again for its time: sent again.
    power(c, 10.0);
    alerts::evaluate(c, "p_home", &f, t + 41 * MINUTE).await;
    power(c, 120.0);
    alerts::evaluate(c, "p_home", &f, t + 42 * MINUTE).await;
    assert_eq!(notes(c).len(), 2);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 72 * MINUTE).await, 1);
    assert_eq!(notes(c).len(), 4);
    // Make it a rule closes only that person's copy.
    let n = notes(c);
    let bea = n.iter().rfind(|n| n.0 == "u_bea").unwrap();
    answer(c, &x.bea, &bea.1, "rule").await;
    let n = notes(c);
    assert_eq!(n.iter().rfind(|n| n.0 == "u_amy").unwrap().2, None);
    assert_eq!(active(c, &x.amy).await.len(), 1);
    // Its condition clears: the copy nobody answered is closed.
    power(c, 0.0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 73 * MINUTE).await, 0);
    let n = notes(c);
    assert_eq!(
        n.iter().rfind(|n| n.0 == "u_amy").unwrap().2.as_deref(),
        Some("cleared")
    );
}

#[tokio::test]
async fn a_part_with_an_estimate_counts_as_left_on_while_it_is_on() {
    let x = household().await;
    let c = &x.c;
    let id = format!("left_on:{}:main", x.lamp);
    // Without an estimate it draws nothing HomeSM knows of.
    let r = set(c, &x.amy, &id, json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    lock(&c.model)
        .devices
        .get_mut(&x.lamp)
        .unwrap()
        .parts
        .entry("main".into())
        .or_default()
        .estimate = Some(Estimate {
        watts: 60.0,
        off_watts: None,
        constant: false,
    });
    let r = set(c, &x.amy, &id, json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = now_ms();
    c.module_readings(
        ZIGBEE,
        vec![proto::Reading::new("lamp", "main", "onoff", "on", Data::Bool(true)).at(t - 4 * 60 * MINUTE)],
    );
    // On for 4 h, by its switch: past the 3 h at once.
    assert_eq!(alerts::evaluate(c, "p_home", &figures(), t).await, 1);
    let n = notes(c);
    assert_eq!(n.len(), 2);
    assert!(
        n[0].3
            .contains("Lamp has been on for 4 h 0 min: about 0.24 kWh, EUR 0.07 so far."),
        "{n:?}"
    );
}

#[tokio::test]
async fn a_silent_meter_fires_after_its_minutes_once_and_closes_when_it_is_heard_again() {
    let x = household().await;
    let c = &x.c;
    let r = set(c, &x.amy, "meter_silent", json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = now_ms();
    let mut f = figures();
    f.silent = vec![((x.plug.clone(), "main".into()), Some(t))];
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 59 * MINUTE).await, 0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 60 * MINUTE).await, 1);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 61 * MINUTE).await, 1);
    assert_eq!(to(c), ["u_amy", "u_bea"]);
    assert!(
        notes(c)[0]
            .3
            .contains("Iron has not been heard from for 2 h 0 min"),
        "{:?}",
        notes(c)
    );
    f.silent.clear();
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 62 * MINUTE).await, 0);
    assert!(notes(c).iter().all(|n| n.2.as_deref() == Some("cleared")));
}

/// Water running: off until turned on; then the home's water running for
/// its minutes (30 at first) from the run's start fires once to the
/// household, and closes when the water stops.
#[tokio::test]
async fn water_running_fires_after_its_minutes_from_the_run_s_start_and_closes_when_it_stops() {
    let x = household().await;
    let c = &x.c;
    let t = now_ms();
    let mut f = figures();
    f.water = Some((45, Some(t - 45 * MINUTE)));
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0, "off at first");
    let r = set(c, &x.amy, "water_running", json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    f.water = Some((29, Some(t - 29 * MINUTE)));
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0);
    f.water = Some((30, Some(t - 29 * MINUTE)));
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + MINUTE).await, 1);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 2 * MINUTE).await, 1);
    assert_eq!(to(c), ["u_amy", "u_bea"]);
    assert!(
        notes(c)[0].3.contains("Water has been running for 30 min"),
        "{:?}",
        notes(c)
    );
    let listed = active(c, &x.amy).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    f.water = Some((0, None));
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 3 * MINUTE).await, 0);
    assert!(notes(c).iter().all(|n| n.2.as_deref() == Some("cleared")));
}

#[tokio::test]
async fn a_nudge_reaches_only_those_who_turned_it_on_and_an_administrators_list_in_their_place() {
    let x = household().await;
    let c = &x.c;
    // Anyone who may see the Energy device turns a nudge on for themselves,
    // a Young one too; the price is asked.
    let mine = |s: String, body: Json| {
        let c = c.clone();
        async move { req(&c, &s, "PUT", "/energy/alerts/price_above/mine", Some(body)).await }
    };
    let r = mine(x.mia.clone(), json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = mine(x.mia.clone(), json!({ "on": true, "limits": { "price": 0.25 } })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyAlerts", &r.json);
    let p = r.json["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "price_above")
        .unwrap()
        .clone();
    assert_eq!((p["on"].clone(), p["mine"].clone()), (json!(true), json!(true)));
    assert_eq!(p["my_limits"], json!({ "price": 0.25 }));
    let t = now_ms();
    let mut f = figures();
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 1);
    assert_eq!(to(c), ["u_mia"], "only who turned it on");
    assert!(
        notes(c)[0].3.contains(
            "Electricity costs EUR 0.30/kWh now, above your EUR 0.25/kWh. Today so far: 4.2 kWh, EUR 1.26."
        ),
        "{:?}",
        notes(c)
    );
    alerts::evaluate(c, "p_home", &f, t + MINUTE).await;
    assert_eq!(notes(c).len(), 1, "once");
    f.price_now = Some(0.2);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 2 * MINUTE).await, 0);
    f.price_now = Some(0.3);
    alerts::evaluate(c, "p_home", &f, t + 3 * MINUTE).await;
    assert_eq!(notes(c).len(), 2, "again after it cleared");
    // An administrator's list of people replaces the default.
    let r = set(
        c,
        &x.amy,
        "price_above",
        json!({ "on": true, "limits": { "price": 0.28 }, "people": ["u_bea"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    f.price_now = Some(0.2);
    alerts::evaluate(c, "p_home", &f, t + 4 * MINUTE).await;
    f.price_now = Some(0.3);
    alerts::evaluate(c, "p_home", &f, t + 5 * MINUTE).await;
    let n = notes(c);
    assert_eq!(n.len(), 3);
    assert_eq!(n.iter().filter(|n| n.0 == "u_bea").count(), 1);
    // A guest has no Energy device and no alerts.
    let r = mine(x.gus.clone(), json!({ "on": true, "limits": { "price": 0.1 } })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
}

#[tokio::test]
async fn that_s_normal_now_keeps_it_quiet_for_7_days_or_to_the_next_local_midnight() {
    let x = household().await;
    let c = &x.c;
    let id = format!("left_on:{}:main", x.plug);
    assert_eq!(
        set(c, &x.amy, &id, json!({ "on": true, "limits": { "minutes": 1 } }))
            .await
            .status,
        StatusCode::OK
    );
    let t = now_ms();
    power(c, 200.0);
    let f = figures();
    alerts::evaluate(c, "p_home", &f, t).await;
    alerts::evaluate(c, "p_home", &f, t + MINUTE).await;
    let amy = notes(c).into_iter().find(|n| n.0 == "u_amy").unwrap();
    answer(c, &x.amy, &amy.1, "normal").await;
    assert!(
        notes(c).iter().all(|n| n.2.as_deref() == Some("normal")),
        "every copy"
    );
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    let a = r.json["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!(id))
        .unwrap()
        .clone();
    assert!(a["quiet_until"].is_string(), "{a}");
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 6 * DAY).await, 0);
    assert_eq!(notes(c).len(), 2, "quiet for 7 days");
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t + 7 * DAY + 2 * MINUTE).await,
        1
    );
    assert_eq!(notes(c).len(), 4);
    // A nudge: to the next local midnight, for that person.
    let r = req(
        c,
        &x.mia,
        "PUT",
        "/energy/alerts/price_above/mine",
        Some(json!({ "on": true, "limits": { "price": 0.25 } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    alerts::evaluate(c, "p_home", &f, t).await;
    let mia = notes(c).into_iter().find(|n| n.0 == "u_mia").unwrap();
    answer(c, &x.mia, &mia.1, "normal").await;
    let midnight = {
        let m = lock(&c.model);
        let tz = m.tz_of("p_home");
        tz.at_day_time(tz.local_day(now_ms()) + 1, 0)
    };
    alerts::evaluate(c, "p_home", &f, midnight - MINUTE).await;
    assert_eq!(notes(c).iter().filter(|n| n.0 == "u_mia").count(), 1);
    alerts::evaluate(c, "p_home", &f, midnight + MINUTE).await;
    assert_eq!(notes(c).iter().filter(|n| n.0 == "u_mia").count(), 2);
}

#[tokio::test]
async fn a_guest_has_no_alerts_and_a_protective_alert_needs_configure() {
    let x = household().await;
    let c = &x.c;
    let r = req(c, &x.gus, "GET", "/energy/alerts", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    // Mia sees them, may not set a protective one, nor turn one on for herself.
    assert_eq!(
        req(c, &x.mia, "GET", "/energy/alerts", None).await.status,
        StatusCode::OK
    );
    let r = set(c, &x.mia, "meter_silent", json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = req(
        c,
        &x.mia,
        "PUT",
        "/energy/alerts/meter_silent/mine",
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let id = format!("left_on:{}:main", x.plug);
    assert_eq!(
        set(c, &x.amy, &id, json!({ "on": true })).await.status,
        StatusCode::OK
    );
    let r = req(c, &x.mia, "DELETE", &format!("/energy/alerts/{id}"), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    // A limit the alert does not have is refused; only a part left on is
    // removed.
    let r = set(
        c,
        &x.amy,
        "meter_silent",
        json!({ "on": true, "limits": { "watts": 5 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = req(c, &x.amy, "DELETE", "/energy/alerts/meter_silent", None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = req(c, &x.amy, "DELETE", &format!("/energy/alerts/{id}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    let ids: Vec<&str> = r.json["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["meter_silent", "far_above_usual", "price_above", "water_running"]
    );
}

#[tokio::test]
async fn far_above_usual_reaches_who_turned_it_on_from_10_while_the_usual_is_a_kilowatt_hour() {
    let x = household().await;
    let c = &x.c;
    let r = req(
        c,
        &x.mia,
        "PUT",
        "/energy/alerts/far_above_usual/mine",
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = now_ms();
    let mut f = figures();
    f.above_usual = Some(60.0);
    f.usual_wh = Some(900.0);
    f.from_ten = true;
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t).await,
        0,
        "a usual below 1 kWh"
    );
    f.usual_wh = Some(2000.0);
    f.from_ten = false;
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0, "before 10:00");
    f.from_ten = true;
    f.above_usual = Some(49.0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0, "below its 50 %");
    f.above_usual = Some(60.0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + MINUTE).await, 1);
    assert_eq!(to(c), ["u_mia"]);
    assert!(
        notes(c)[0]
            .3
            .contains("Today so far: 4.2 kWh, EUR 1.26, 60 % above a usual day by this time."),
        "{:?}",
        notes(c)
    );
    // The headline takes it in place of its sentence, for Mia alone.
    let r = req(c, &x.mia, "GET", "/energy/headline", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyHeadline", &r.json);
    assert_eq!(r.json["alert"]["kind"], "far_above_usual", "{}", r.json);
    let r = req(c, &x.amy, "GET", "/energy/headline", None).await;
    assert!(r.json.get("alert").is_none(), "{}", r.json);
    // An active nudge is listed to the person it reached alone, not to an administrator.
    assert_eq!(active(c, &x.mia).await.len(), 1);
    assert!(active(c, &x.amy).await.is_empty());
}

#[tokio::test]
async fn a_part_left_on_in_a_room_given_to_one_child_is_not_listed_to_her_brother() {
    let x = household().await;
    let c = &x.c;
    let ben = person(c, "ben", Rights::default()).await;
    let r = req(
        c,
        &x.amy,
        "PATCH",
        &format!("/people/{ben}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    {
        let mut m = lock(&c.model);
        m.places.insert(
            "p_mia".into(),
            crate::model::Place {
                id: "p_mia".into(),
                name: "Mia's room".into(),
                kind: "room".into(),
                parent: Some("p_home".into()),
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
        m.people
            .get_mut("u_mia")
            .unwrap()
            .own
            .places
            .insert("p_mia".into(), crate::model::Right::Control);
        m.devices.get_mut(&x.plug).unwrap().place = Some("p_mia".into());
    }
    let id = format!("left_on:{}:main", x.plug);
    assert_eq!(
        set(c, &x.amy, &id, json!({ "on": true })).await.status,
        StatusCode::OK
    );
    let listed = |s: String| {
        let c = c.clone();
        async move {
            let r = req(&c, &s, "GET", "/energy/alerts", None).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json["alerts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["kind"] == "left_on")
        }
    };
    assert!(listed(x.amy.clone()).await, "an administrator");
    assert!(listed(x.mia.clone()).await, "Mia, whose room it is");
    assert!(!listed(session(c, &ben)).await, "not her brother (Decision 27)");
    // Make it a rule: the people it reaches now, for one who may configure.
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    let a = r.json["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!(id))
        .unwrap()
        .clone();
    assert_eq!(a["reaches"], json!(["u_amy", "u_bea"]), "{a}");
    let r = req(c, &x.mia, "GET", "/energy/alerts", None).await;
    assert!(
        r.json["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.get("reaches").is_none())
    );
}

#[tokio::test]
async fn what_fired_outlasts_a_restart_its_group_its_look_and_its_quiet() {
    let x = household().await;
    let c = &x.c;
    let id = format!("left_on:{}:main", x.plug);
    assert_eq!(
        set(c, &x.amy, &id, json!({ "on": true, "limits": { "minutes": 1 } }))
            .await
            .status,
        StatusCode::OK
    );
    let t = now_ms();
    power(c, 200.0);
    let f = figures();
    alerts::evaluate(c, "p_home", &f, t).await;
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + MINUTE).await, 1);
    // A restart: what is in memory goes; the open group is read again at start.
    alerts::forget(c);
    alerts::load(c).await.unwrap();
    let bea = notes(c).into_iter().find(|n| n.0 == "u_bea").unwrap();
    answer(c, &x.bea, &bea.1, "look").await;
    let amy = notes(c).into_iter().find(|n| n.0 == "u_amy").unwrap();
    assert_eq!(
        amy.2.as_deref(),
        Some("look"),
        "the first look closes every copy after the restart too"
    );
    // Looked at, it stays silent across another restart while it holds.
    crate::api::tests::settle().await;
    alerts::forget(c);
    alerts::load(c).await.unwrap();
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 10 * MINUTE).await, 0);
    assert_eq!(notes(c).len(), 2);
    // Cleared and held again; That's normal now outlasts a restart.
    power(c, 0.0);
    alerts::evaluate(c, "p_home", &f, t + 11 * MINUTE).await;
    power(c, 200.0);
    alerts::evaluate(c, "p_home", &f, t + 12 * MINUTE).await;
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 13 * MINUTE).await, 1);
    let amy = notes(c).into_iter().rfind(|n| n.0 == "u_amy").unwrap();
    answer(c, &x.amy, &amy.1, "normal").await;
    crate::api::tests::settle().await;
    alerts::forget(c);
    alerts::load(c).await.unwrap();
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t + DAY).await,
        0,
        "quiet for 7 days after the restart too"
    );
    assert_eq!(notes(c).len(), 4);
}

#[tokio::test]
async fn two_people_turning_their_nudges_on_at_once_both_keep_them() {
    let x = household().await;
    let c = &x.c;
    let body = json!({ "on": true, "limits": { "price": 0.3 } });
    let (a, b) = tokio::join!(
        req(
            c,
            &x.mia,
            "PUT",
            "/energy/alerts/price_above/mine",
            Some(body.clone())
        ),
        req(
            c,
            &x.bea,
            "PUT",
            "/energy/alerts/price_above/mine",
            Some(body.clone())
        ),
    );
    assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
    alerts::forget(c);
    let mine = |s: String| {
        let c = c.clone();
        async move {
            let r = req(&c, &s, "GET", "/energy/alerts", None).await;
            r.json["alerts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == "price_above")
                .unwrap()["mine"]
                .clone()
        }
    };
    assert_eq!(
        (mine(x.mia.clone()).await, mine(x.bea.clone()).await),
        (json!(true), json!(true))
    );
}

#[tokio::test]
async fn a_failed_first_read_of_the_settings_is_read_again() {
    let x = household().await;
    let c = &x.c;
    assert_eq!(
        set(c, &x.amy, "meter_silent", json!({ "on": true })).await.status,
        StatusCode::OK
    );
    alerts::forget(c);
    let sql = |q: &'static str| {
        let c = c.clone();
        async move {
            c.db.call(move |dbs| dbs.home.execute_batch(q).map_err(|e| e.to_string()))
                .await
                .unwrap()
        }
    };
    sql("ALTER TABLE energy_alert RENAME TO energy_alert_away").await;
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    assert!(r.status.is_server_error(), "{} {}", r.status, r.json);
    sql("ALTER TABLE energy_alert_away RENAME TO energy_alert").await;
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let m = r.json["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "meter_silent")
        .unwrap()
        .clone();
    assert_eq!(m["on"], true, "the settings, not empty documents: {m}");
}

/// A part left on is protective: `PUT /energy/alerts/{id}/mine` makes none,
/// for a device of the home, an unknown one or another home's, so the
/// checks of `PUT /energy/alerts/{id}` (a part that draws power, named to
/// the person, at most 200 a home) are the only way in.
#[tokio::test]
async fn a_part_left_on_is_never_made_through_mine() {
    let x = household().await;
    let c = &x.c;
    for id in [
        format!("left_on:{}:main", x.plug),
        format!("left_on:{}:main", x.lamp),
        "left_on:d_nowhere:main".to_owned(),
    ] {
        for s in [&x.bea, &x.mia] {
            let r = req(
                c,
                s,
                "PUT",
                &format!("/energy/alerts/{id}/mine"),
                Some(json!({ "on": true })),
            )
            .await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{id}: {}", r.json);
        }
    }
    let r = req(c, &x.amy, "GET", "/energy/alerts", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        r.json["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["kind"] != "left_on"),
        "{}",
        r.json
    );
}

/// Turns a nudge on for `s`, with their own limits if given.
async fn mine(c: &Arc<Core>, s: &str, id: &str, limits: Option<Json>) {
    let mut body = json!({ "on": true });
    if let Some(l) = limits {
        body["limits"] = l;
    }
    let r = req(c, s, "PUT", &format!("/energy/alerts/{id}/mine"), Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyAlerts", &r.json);
}

/// The hour (or quarter hour) from `start` of `len`, projected at `kw`
/// against `threshold`, with 6.9 kW billed.
fn capacity(start: i64, len: i64, kw: f64, threshold: f64) -> Option<CapacityNow> {
    Some(CapacityNow {
        peak_kw: 6.9,
        running: Some((start, start + len, kw, threshold)),
    })
}

/// Before a new peak, a nudge: the running hour projected above
/// its threshold (never the kW billed) tells who turned it on, once for that
/// hour even when it falls under and rises again; the next hour again; never
/// while the threshold is 0.
#[tokio::test]
async fn before_a_new_peak_once_an_hour_that_passes_its_threshold() {
    let x = household().await;
    let c = &x.c;
    mine(c, &x.mia, "capacity_peak", None).await;
    let t = now_ms();
    let hour = t - t.rem_euclid(HOUR);
    let mut f = figures();
    f.capacity = capacity(hour, HOUR, 6.8, 6.6);
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t).await,
        1,
        "6.8 above 6.6, under the 6.9 billed"
    );
    assert_eq!(to(c), ["u_mia"]);
    assert!(
        notes(c)[0].3.contains(
            "This hour is heading for 6.80 kW, above the 6.60 kW it must stay under not to raise the capacity fee."
        ),
        "{:?}",
        notes(c)
    );
    f.capacity = capacity(hour, HOUR, 6.5, 6.6);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 1).await, 0, "under again");
    assert_eq!(notes(c)[0].2.as_deref(), Some("cleared"));
    f.capacity = capacity(hour, HOUR, 6.9, 6.6);
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t + 2).await,
        0,
        "once in the hour"
    );
    assert_eq!(notes(c).len(), 1);
    // The next hour, again.
    f.capacity = capacity(hour + HOUR, HOUR, 7.0, 6.6);
    assert_eq!(alerts::evaluate(c, "p_home", &f, hour + HOUR + MINUTE).await, 1);
    assert_eq!(notes(c).len(), 2);
    // With no threshold yet (the month's first days), nothing.
    f.capacity = capacity(hour + 2 * HOUR, HOUR, 3.0, 0.0);
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, hour + 2 * HOUR + MINUTE).await,
        0
    );
    // A quarter hour says so; Bea, who did not turn it on, gets nothing.
    f.capacity = capacity(hour + 3 * HOUR, HOUR / 4, 7.0, 6.6);
    alerts::evaluate(c, "p_home", &f, hour + 3 * HOUR + MINUTE).await;
    let n = notes(c);
    assert_eq!(n.len(), 3);
    assert!(
        n[2].3.starts_with("This quarter hour is heading for 7.00 kW"),
        "{n:?}"
    );
    assert!(n.iter().all(|n| n.0 == "u_mia"));
    // It has no limits.
    let r = req(
        c,
        &x.mia,
        "PUT",
        "/energy/alerts/capacity_peak/mine",
        Some(json!({ "on": true, "limits": { "percent": 5 } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}

/// A phase overloaded, protective: off until turned on; a phase
/// at least `percent` (100) of the main fuse for `minutes` (2) tells the
/// household, naming the phase; each phase on its own; it closes when the
/// load falls.
#[tokio::test]
async fn a_phase_overloaded_for_two_minutes_tells_the_household_naming_the_phase() {
    let x = household().await;
    let c = &x.c;
    let t = now_ms();
    let mut f = figures();
    f.phases = vec![(1, 62.0), (2, 104.0)];
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0, "off at first");
    let r = set(c, &x.amy, "phase_overload", json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + MINUTE).await, 0);
    assert_eq!(
        alerts::evaluate(c, "p_home", &f, t + 2 * MINUTE).await,
        0,
        "1 min of 2"
    );
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 3 * MINUTE).await, 1);
    assert_eq!(to(c), ["u_amy", "u_bea"]);
    assert!(
        notes(c)[0]
            .3
            .contains("Phase L2 has carried 104 % of the main fuse's current for 2 min."),
        "{:?}",
        notes(c)
    );
    let n = lock(&c.notifications)[0].body["title"].clone();
    assert_eq!(n, "Phase L2 overloaded");
    assert_eq!(active(c, &x.amy).await[0]["cause"]["value"], 104.0);
    // 99 % is under the 100 %; a limit of 90 % counts it.
    f.phases = vec![(1, 62.0), (2, 99.0)];
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 4 * MINUTE).await, 0);
    assert!(notes(c).iter().all(|n| n.2.as_deref() == Some("cleared")));
    let r = set(
        c,
        &x.amy,
        "phase_overload",
        json!({ "on": true, "limits": { "percent": 90, "minutes": 1 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    alerts::evaluate(c, "p_home", &f, t + 5 * MINUTE).await;
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 6 * MINUTE).await, 1);
    assert_eq!(notes(c).len(), 4);
}

/// Solar below its forecast, a nudge: below `share` (0.5) for
/// `minutes` (60) tells who turned it on, each with their own share; it
/// clears when solar comes back or the forecast says nothing.
#[tokio::test]
async fn solar_below_its_forecast_for_an_hour_tells_who_turned_it_on() {
    let x = household().await;
    let c = &x.c;
    mine(c, &x.mia, "solar_below_forecast", None).await;
    mine(c, &x.bea, "solar_below_forecast", Some(json!({ "share": 0.3 }))).await;
    let t = now_ms();
    let mut f = figures();
    f.solar_vs_forecast = Some(0.4);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t).await, 0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 59 * MINUTE).await, 0);
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 60 * MINUTE).await, 1);
    assert_eq!(to(c), ["u_mia"], "0.4 is not below Bea's 0.3");
    assert!(
        notes(c)[0]
            .3
            .contains("Solar has produced 40 % of its forecast over the last 2 hours."),
        "{:?}",
        notes(c)
    );
    f.solar_vs_forecast = None;
    assert_eq!(alerts::evaluate(c, "p_home", &f, t + 61 * MINUTE).await, 0);
    assert_eq!(notes(c)[0].2.as_deref(), Some("cleared"));
    // A share is more than 0 and at most 1, and only this alert has one.
    for (id, limits) in [
        ("solar_below_forecast", json!({ "share": 1.5 })),
        ("solar_below_forecast", json!({ "share": 0 })),
        ("far_above_usual", json!({ "share": 0.5 })),
    ] {
        let r = req(
            c,
            &x.mia,
            "PUT",
            &format!("/energy/alerts/{id}/mine"),
            Some(json!({ "on": true, "limits": limits })),
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{id} {limits} {}",
            r.json
        );
    }
}
