//! The power hunt (energy/hunt.rs), through the API as the program serves
//! it, with the always-on figure worked out from the home's own rows and
//! estimates (energy/always_on.rs): who starts it, one at a time; the cards, without what a home needs on and the keep-on list, at
//! most 12 and the largest first, as each reader may see them; the number
//! now as plugs go off and on; who takes part and who reads their names; its
//! end at the end of its 7th local day; the result and the kind words for
//! no saving; Show a grown-up once an hour; and the stars, once. Never a
//! meter, a source or a charger as a card; never led from a wall panel;
//! nothing written back after a move-out; a write that fails rolls memory
//! back, and a star gift that fails takes its gifts off.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const MODULE: &str = "zigbee";

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
    .model("Test")
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await
}

/// A plug's switch, as its module reports it.
fn switch(c: &Arc<Core>, mdev: &str, on: bool) {
    c.module_readings(
        MODULE,
        vec![
            Reading::new(mdev, "main", "onoff", "on", Data::Bool(on))
                .at(now_ms())
                .quality(Quality::Fresh),
        ],
    );
}

/// A part of the stand-in figure: `how` power for a part that measures.
fn part(device: &str, watts: f64, estimated: bool) -> AlwaysOnPart {
    AlwaysOnPart {
        device: device.to_owned(),
        part: "main".to_owned(),
        watts,
        estimated,
        how: if estimated { "off_watts" } else { "power" }.to_owned(),
    }
}

/// A home for the hunt: Amy (an administrator), Pat (a parent who may
/// configure the home), Ben (a parent who may control it), Mia and Leo
/// (children), Sam (an adult who sees two plugs only), Gina (a guest) and
/// Kitchen (a wall panel's own person), each with a session; Mia's own room
/// with a night light in it; plugs that measure, a television with an
/// estimate, a fridge, a NAS and an aquarium; a Family calendar, which
/// makes Pat and Ben parents; and with [`hunt_home`] the always-on figure
/// of the 7 days before today ([`figure`]): 84 W from the mains meter at
/// EUR 0.25 a kWh.
struct Hunt {
    h: crate::api::tests::Home,
    amy: String,
    pat: String,
    ben: String,
    mia: String,
    leo: String,
    sam: String,
    gina: String,
    kitchen: String,
    /// Device ids by their module's id.
    d: std::collections::BTreeMap<&'static str, String>,
}

const DEVICES: [(&str, &str, &[&str]); 11] = [
    ("tv_plug", "plug", &["onoff", "power_measurement"]),
    ("desk", "plug", &["onoff", "power_measurement"]),
    ("lamp_plug", "plug", &["onoff", "power_measurement"]),
    ("aquarium", "plug", &["onoff", "power_measurement"]),
    ("fridge", "fridge", &["onoff", "power_measurement"]),
    ("nas", "plug", &["power_measurement"]),
    ("tv", "tv", &["onoff"]),
    ("night", "plug", &["onoff", "power_measurement"]),
    ("router", "router", &["onoff"]),
    ("radio", "plug", &["onoff", "power_measurement"]),
    ("mains", "energy_meter", &["power_measurement", "energy_meter"]),
];

/// A device's power rows on each of the 7 days before today: its low,
/// `low`, at `hour` o'clock, more at 01:00 and 13:00 (a row there before is
/// replaced).
async fn lows(c: &Arc<Core>, device: &str, low: f64, hour: i64) {
    let (value, tz) = {
        let mut m = lock(&c.model);
        let v = m
            .value_id(&(
                device.into(),
                "main".into(),
                "power_measurement".into(),
                "power".into(),
            ))
            .0;
        (v, m.tz_of("p_home").clone())
    };
    let today = tz.local_day(now_ms());
    let mut rows = Vec::new();
    for d in today - 7..today {
        let midnight = tz.at_day_time(d, 0);
        rows.push((midnight + HOUR, low + 400.0));
        rows.push((midnight + hour * HOUR, low));
        rows.push((midnight + 13 * HOUR, low + 1000.0));
    }
    c.db.call(move |dbs| {
        for (start, mean) in rows {
            dbs.stats
                .execute(
                    "INSERT OR REPLACE INTO stat_5min (q, value_id, start, mean, min, max, last, n, flags) VALUES (?2 / 900000, ?1, ?2, ?3, ?3, ?3, ?3, 1, 0)",
                    rusqlite::params![value, start, mean],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// The always-on figure of the 7 days before today, as `GET
/// /energy/always-on` works it out: the mains meter, the home's grid part,
/// at 84 W, the home's price EUR 0.25 a kWh; its parts the fridge 30 W, the
/// television's plug 14 W, the router 12 W (a constant estimate), the
/// television 10 W (its power when off), the aquarium 9 W, the NAS 8 W, the
/// desk 5 W, Mia's night light 3 W and the lamp's plug 1.5 W.
async fn figure(x: &Hunt) {
    let c = x.c();
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::super::tariffs::fixed(0.25, "EUR", None)));
    for (device, body) in [
        (
            "mains",
            json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
        ),
        (
            "router",
            json!({ "parts": { "main": { "estimate": { "watts": 12, "constant": true } } } }),
        ),
        (
            "tv",
            json!({ "parts": { "main": { "estimate": { "watts": 100, "off_watts": 10 } } } }),
        ),
    ] {
        let r = req(
            c,
            &x.amy,
            "PATCH",
            &format!("/devices/{}", x.d[device]),
            Some(body),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    for (device, low) in [
        ("mains", 84.0),
        ("fridge", 30.0),
        ("tv_plug", 14.0),
        ("aquarium", 9.0),
        ("nas", 8.0),
        ("desk", 5.0),
        ("night", 3.0),
        ("lamp_plug", 1.5),
    ] {
        lows(c, &x.d[device], low, 3).await;
    }
}

/// The home with the always-on figure ([`figure`]).
async fn hunt_home() -> Hunt {
    let x = hunt_home_bare().await;
    figure(&x).await;
    x
}

/// The home with nothing known of what it draws all the time.
async fn hunt_home_bare() -> Hunt {
    let h = home().await;
    let c = h.core.clone();
    crate::groups::settle(&c).await.unwrap();
    c.module_devices(
        MODULE,
        DEVICES
            .iter()
            .map(|(id, kind, caps)| device(id, kind, caps))
            .collect(),
        true,
    );
    let d: std::collections::BTreeMap<&'static str, String> =
        DEVICES.iter().map(|(id, _, _)| (*id, id_of(&c, id))).collect();
    let a = person(&c, "amy", Rights::administrator()).await;
    let amy = session(&c, &a);
    let r = req(
        &c,
        &amy,
        "POST",
        "/places",
        Some(json!({ "name": "Mia's room", "type": "room", "parent": "p_home" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let room = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        &c,
        &amy,
        "PATCH",
        &format!("/devices/{}", d["night"]),
        Some(json!({ "place": room })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(&c, &amy, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // Grandpa lives here with a room of his own and his radio in it.
    let r = req(
        &c,
        &amy,
        "POST",
        "/places",
        Some(json!({ "name": "Grandpa's room", "type": "room", "parent": "p_home" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let grandpas = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        &c,
        &amy,
        "PATCH",
        &format!("/devices/{}", d["radio"]),
        Some(json!({ "place": grandpas })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    person(
        &c,
        "gramps",
        Rights {
            places: [(grandpas, Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let at = |home: Right| Rights {
        home,
        ..Rights::default()
    };
    person(&c, "pat", at(Right::Configure)).await;
    person(&c, "ben", at(Right::Control)).await;
    person(
        &c,
        "mia",
        Rights {
            places: [(room.clone(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    person(&c, "leo", Rights::default()).await;
    person(
        &c,
        "sam",
        Rights {
            devices: [
                (d["tv_plug"].clone(), Right::See),
                (d["desk"].clone(), Right::See),
            ]
            .into(),
            ..Rights::default()
        },
    )
    .await;
    person(&c, "gina", at(Right::Control)).await;
    person(&c, "kitchen", at(Right::See)).await;
    // The parents in a group of residents of their own, as a household that
    // keeps its administrators apart has them; the children in Young ones.
    let r = req(
        &c,
        &amy,
        "POST",
        "/people/groups",
        Some(json!({ "name": "Parents", "rights": { "home": "none" }, "role": "resident" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let parents = r.json["id"].as_str().unwrap().to_owned();
    for (who, groups) in [
        ("amy", json!(["g_hosts"])),
        ("pat", json!([parents])),
        ("ben", json!([parents])),
        ("mia", json!(["g_young_ones"])),
        ("leo", json!(["g_young_ones"])),
        ("gina", json!(["g_guests"])),
    ] {
        let r = req(
            &c,
            &amy,
            "PATCH",
            &format!("/people/u_{who}"),
            Some(json!({ "groups": groups })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = req(
        &c,
        &amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Kitchen", "person": "u_kitchen" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // The children's calendar, which names them to the kitchen's panel.
    let r = req(
        &c,
        &amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Kids", "owner": "u_amy", "people": ["u_mia", "u_leo"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let [pat, ben, mia, leo, sam, gina, kitchen] =
        ["u_pat", "u_ben", "u_mia", "u_leo", "u_sam", "u_gina", "u_kitchen"].map(|p| session(&c, p));
    Hunt {
        h,
        amy,
        pat,
        ben,
        mia,
        leo,
        sam,
        gina,
        kitchen,
        d,
    }
}

impl Hunt {
    fn c(&self) -> &Arc<Core> {
        &self.h.core
    }
    /// Who asked for the always-on figure, and for which instant.
    fn asked(&self) -> Vec<(String, i64)> {
        lock(&self.c().model).hunt.asked.clone()
    }
    async fn get(&self, s: &str) -> Json {
        let r = req(self.c(), s, "GET", "/energy/hunt", None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json
    }
    async fn start(&self, s: &str, keep_on: Json) -> Answer {
        req(
            self.c(),
            s,
            "POST",
            "/energy/hunt",
            Some(json!({ "keep_on": keep_on })),
        )
        .await
    }
    /// The devices of a reader's cards, in their order, by module id.
    async fn cards(&self, s: &str) -> Vec<&'static str> {
        let v = self.get(s).await;
        self.named(&v["cards"])
    }
    fn named(&self, cards: &Json) -> Vec<&'static str> {
        cards
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let id = x["device"].as_str()?;
                        self.d.iter().find(|(_, v)| v.as_str() == id).map(|(k, _)| *k)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn an_administrator_or_a_parent_starts_one_mission_at_a_time() {
    let x = hunt_home_bare().await;
    // Nothing is known of what is always on: nothing starts.
    let r = x.start(&x.pat, json!([])).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    figure(&x).await;
    // Neither a child nor an adult who is no parent.
    for s in [&x.mia, &x.sam, &x.gina, &x.kitchen] {
        let r = x.start(s, json!([])).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        assert_eq!(x.get(s).await["may_lead"], json!(false));
    }
    assert_eq!(x.get(&x.pat).await, json!({ "state": "none", "may_lead": true }));
    let r = x.start(&x.pat, json!([])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["state"], "running");
    assert_eq!(r.json["by"], "u_pat");
    assert_eq!(r.json["baseline"]["watts"], json!(84.0));
    assert_eq!(r.json["baseline"]["phones"], json!(9), "84 W is like 9 phones");
    assert_eq!(r.json["baseline"]["year_wh"], json!(735840.0));
    assert_eq!(r.json["baseline"]["currency"], "EUR");
    // The figure as the starter got it, now: always on's own answer.
    let asked = x.asked();
    assert_eq!(asked.last().map(|a| a.0.as_str()), Some("u_pat"));
    let a = req(x.c(), &x.pat, "GET", "/energy/always-on", None).await.json;
    assert_eq!(
        (
            r.json["baseline"]["source"].clone(),
            r.json["baseline"]["year_cost"].clone()
        ),
        (a["source"].clone(), a["year_cost"].clone()),
        "{a}"
    );
    assert_eq!(r.json["baseline"]["year_cost"], json!(183.96));
    // One at a time, whoever asks.
    for s in [&x.amy, &x.ben] {
        let r = x.start(s, json!([])).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::CONFLICT, "conflict"),
            "{}",
            r.json
        );
    }
    // A guest takes no part: nothing of it.
    assert_eq!(
        x.get(&x.gina).await,
        json!({ "state": "none", "may_lead": false })
    );
    // It is kept: a core started again holds it.
    let doc: String = x
        .c()
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT doc FROM energy_hunt", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let kept: Json = serde_json::from_str(&doc).unwrap();
    assert_eq!(kept["format"], json!(FORMAT));
    let read = x.c().db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.homes.get("p_home").map(|m| m.by.as_str()), Some("u_pat"));
}

#[tokio::test]
async fn the_cards_leave_out_what_a_home_needs_on_and_the_keep_on_list_at_most_12_the_largest_first() {
    let x = hunt_home().await;
    let r = req(x.c(), &x.pat, "GET", "/energy/hunt/offer", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // No fridge, no router, no NAS (it has no switch); the largest first.
    // Pat is no administrator: Mia's night light is not offered to him.
    assert_eq!(
        x.named(&r.json["cards"]),
        ["tv_plug", "tv", "aquarium", "desk", "lamp_plug"]
    );
    assert_eq!(r.json["cards"][1]["measured"], json!(false), "an estimate");
    assert_eq!(r.json["cards"][0]["measured"], json!(true));
    assert_eq!(
        req(x.c(), &x.mia, "GET", "/energy/hunt/offer", None).await.status,
        StatusCode::FORBIDDEN
    );
    // The aquarium stays on.
    let r = x.start(&x.amy, json!([x.d["aquarium"]])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        x.named(&r.json["cards"]),
        ["tv_plug", "tv", "desk", "night", "lamp_plug"]
    );
    assert_eq!(x.named(&r.json["kept"]), ["aquarium"]);
    assert_eq!(r.json["keep_on"], json!([x.d["aquarium"]]));
    assert_eq!(r.json["cards"][0]["standby_watts"], json!(14.0));
    // Taken off the list while it runs: a card again; another device kept on.
    let r = req(
        x.c(),
        &x.ben,
        "PUT",
        "/energy/hunt/keep-on",
        Some(json!({ "keep_on": [x.d["desk"]] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Ben is no administrator: no card of Mia's room for him.
    assert_eq!(
        x.named(&r.json["cards"]),
        ["tv_plug", "tv", "aquarium", "lamp_plug"]
    );
    assert_eq!(
        x.cards(&x.amy).await,
        ["tv_plug", "tv", "aquarium", "night", "lamp_plug"]
    );
    assert!(
        x.get(&x.mia).await.get("keep_on").is_none(),
        "only to who may lead"
    );
    for (s, want) in [(&x.mia, StatusCode::FORBIDDEN), (&x.sam, StatusCode::FORBIDDEN)] {
        let r = req(
            x.c(),
            s,
            "PUT",
            "/energy/hunt/keep-on",
            Some(json!({ "keep_on": [] })),
        )
        .await;
        assert_eq!(r.status, want, "{}", r.json);
    }
    let r = req(
        x.c(),
        &x.pat,
        "PUT",
        "/energy/hunt/keep-on",
        Some(json!({ "keep_on": ["d_nothing"] })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/keep_on/0", "{}", r.json);

    // At most 12, the largest first.
    let many: Vec<String> = (0..16)
        .map(|i| {
            x.c().module_devices(
                MODULE,
                vec![device(&format!("p{i}"), "plug", &["onoff", "power_measurement"])],
                false,
            );
            id_of(x.c(), &format!("p{i}"))
        })
        .collect();
    let offered: Vec<AlwaysOnPart> = many
        .iter()
        .enumerate()
        .map(|(i, d)| part(d, 1.0 + i as f64, false))
        .collect();
    let m = lock(&x.c().model);
    let list = super::offered(
        &m,
        "p_home",
        &AlwaysOn {
            watts: Some(200.0),
            parts: offered,
            ..AlwaysOn::default()
        },
    );
    assert_eq!(list.len(), MAX_OFFERED.min(16));
    let mission = Mission {
        id: "hn_t".into(),
        by: "u_amy".into(),
        started: 0,
        ends: 1,
        ended: None,
        early: false,
        baseline: Figure::of(&AlwaysOn {
            watts: Some(200.0),
            ..AlwaysOn::default()
        })
        .unwrap(),
        offered: list,
        keep_on: vec![many[15].clone()],
        joined: Vec::new(),
        shown: None,
        result: None,
        stars: None,
    };
    let cards: Vec<f64> = mission.cards().map(|c| c.watts).collect();
    assert_eq!(
        cards,
        (4..=15).rev().map(f64::from).collect::<Vec<_>>(),
        "12, the largest first, the kept one left out"
    );
}

#[tokio::test]
async fn a_reader_gets_the_cards_of_devices_they_may_see_and_none_in_another_persons_room() {
    let x = hunt_home().await;
    let r = x.start(&x.amy, json!([])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let all = ["tv_plug", "tv", "aquarium", "desk", "night", "lamp_plug"];
    // An administrator, and Mia, whose room it is, see the night light.
    assert_eq!(x.cards(&x.amy).await, all);
    assert_eq!(x.cards(&x.mia).await, all);
    // Her brother and a parent do not; Sam sees his two plugs only.
    let others = ["tv_plug", "tv", "aquarium", "desk", "lamp_plug"];
    assert_eq!(x.cards(&x.leo).await, others);
    assert_eq!(x.cards(&x.pat).await, others);
    assert_eq!(x.cards(&x.sam).await, ["tv_plug", "desk"]);
    // The team's numbers are everyone's, whatever they see.
    for s in [&x.amy, &x.mia, &x.sam, &x.kitchen] {
        let v = x.get(s).await;
        assert_eq!(
            (v["baseline"]["watts"].clone(), v["now_watts"].clone()),
            (json!(84.0), json!(84.0)),
            "{v}"
        );
    }
    // Who may control a device switches it here; Sam only at the plug.
    let v = x.get(&x.sam).await;
    assert_eq!(v["cards"][0]["control"], json!(false));
    let v = x.get(&x.leo).await;
    assert_eq!(v["cards"][0]["control"], json!(true));
}

#[tokio::test]
async fn the_number_drops_by_a_measured_cards_standby_while_its_plug_is_off() {
    let x = hunt_home().await;
    let c = x.c();
    for d in ["tv_plug", "tv", "aquarium", "desk"] {
        switch(c, d, true);
    }
    let r = x.start(&x.pat, json!([x.d["aquarium"]])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        (r.json["now_watts"].clone(), r.json["found"].clone()),
        (json!(84.0), json!(0))
    );
    switch(c, "tv_plug", false);
    let v = x.get(&x.mia).await;
    assert_eq!(
        (v["now_watts"].clone(), v["found"].clone(), v["phones"].clone()),
        (json!(70.0), json!(1), json!(8)),
        "{v}"
    );
    assert_eq!(v["cards"][0]["off"], json!(true));
    // A kept-on device never counts; nor does an estimate, which its
    // switch does not take away.
    switch(c, "aquarium", false);
    switch(c, "tv", false);
    assert_eq!(x.get(&x.mia).await["now_watts"], json!(70.0));
    switch(c, "desk", false);
    assert_eq!(x.get(&x.mia).await["now_watts"], json!(65.0));
    // Back on: back up.
    switch(c, "tv_plug", true);
    switch(c, "desk", true);
    let v = x.get(&x.mia).await;
    assert_eq!(
        (v["now_watts"].clone(), v["found"].clone()),
        (json!(84.0), json!(0))
    );
}

#[tokio::test]
async fn a_child_joins_a_panel_names_a_child_and_only_who_may_lead_reads_the_names() {
    let x = hunt_home().await;
    let join = async |s: &str, who: Option<&str>| {
        let body = who.map_or(json!({}), |w| json!({ "who": w }));
        req(x.c(), s, "POST", "/energy/hunt/join", Some(body)).await
    };
    assert_eq!(join(&x.mia, None).await.status, StatusCode::CONFLICT, "none runs");
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    let r = join(&x.mia, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["team"].clone(), r.json["hunting"].clone()),
        (json!(1), json!(true))
    );
    assert!(r.json.get("joined").is_none(), "{}", r.json);
    // Again: nothing changes.
    assert_eq!(join(&x.mia, None).await.json["team"], json!(1));
    // An adult is refused; and a who from anyone but a panel's own person.
    for s in [&x.sam, &x.pat] {
        assert_eq!(join(s, None).await.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(join(&x.mia, Some("u_leo")).await.status, StatusCode::FORBIDDEN);
    // The kitchen's panel names Leo; not Sam, who is no child.
    let r = join(&x.kitchen, Some("u_sam")).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/who")),
        "{}",
        r.json
    );
    let r = join(&x.kitchen, Some("u_leo")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["team"].clone(), r.json["hunting"].clone()),
        (json!(2), json!(false))
    );
    // The children read the team's count; who may lead the names.
    for s in [&x.mia, &x.leo, &x.kitchen, &x.sam] {
        let v = x.get(s).await;
        assert_eq!(v["team"], json!(2));
        assert!(v.get("joined").is_none(), "{v}");
    }
    for s in [&x.pat, &x.amy] {
        assert_eq!(x.get(s).await["joined"], json!(["u_mia", "u_leo"]));
    }
}

#[test]
fn a_mission_ends_at_the_end_of_its_7th_local_day_a_clock_change_inside_it() {
    let tz = TimeZone::named("Europe/London").unwrap();
    // Started on Thursday 22 October 2026 at 10:00 summer time; the clocks
    // go back on Sunday the 25th: the 7th day ends at midnight of Thursday
    // the 29th, winter time, 7 days and an hour after its first midnight.
    let started = parse_rfc3339("2026-10-22T09:00:00Z").unwrap();
    let ends = ends_of(&tz, started);
    assert_eq!(ends, parse_rfc3339("2026-10-29T00:00:00Z").unwrap());
    assert_eq!(
        ends - parse_rfc3339("2026-10-21T23:00:00Z").unwrap(),
        7 * DAY + HOUR
    );
    // Started a minute before midnight: that day is its first.
    let late = parse_rfc3339("2026-11-28T23:59:00Z").unwrap();
    assert_eq!(ends_of(&tz, late), parse_rfc3339("2026-12-05T00:00:00Z").unwrap());
}

#[tokio::test]
async fn the_timer_ends_it_with_the_result_of_its_own_days_as_its_starter_gets_it() {
    let x = hunt_home().await;
    let c = x.c();
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    let started = lock(&c.model).hunt.homes["p_home"].started;
    // Its end is a week away: the timer waits for it.
    let due = next_due(c).unwrap();
    assert!(due > started + 6 * DAY, "{due}");
    // The end has come (the clock moved on): the timer ends it.
    let ends = now_ms() - 1_000;
    lock(&c.model).hunt.homes.get_mut("p_home").unwrap().ends = ends;
    // Its own 7 days: the mains meter at 61 W.
    lows(c, &x.d["mains"], 61.0, 4).await;
    super::due(c);
    for _ in 0..50 {
        if !lock(&c.model).hunt.homes["p_home"].running() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let v = x.get(&x.mia).await;
    assert_eq!(v["state"], "ended", "{v}");
    assert_eq!(v["ended"].as_str().and_then(parse_rfc3339), Some(ends));
    assert!(v.get("early").is_none() && v.get("now_watts").is_none(), "{v}");
    assert_eq!(v["result"]["saved_watts"], json!(23.0), "{v}");
    let asked = x.asked();
    assert_eq!(
        asked.last(),
        Some(&("u_pat".to_owned(), ends)),
        "as the starter, at its end"
    );
    let a = req(
        c,
        &x.pat,
        "GET",
        &format!("/energy/always-on?at={}", format_rfc3339(ends)),
        None,
    )
    .await
    .json;
    assert_eq!(v["result"]["watts"], a["watts"], "{a}");
    assert_eq!(next_due(c), None);
    // Kept as it ended.
    let read = c.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.homes["p_home"].ended, Some(ends));
}

#[tokio::test]
async fn the_result_says_what_the_team_saved_and_no_saving_kindly() {
    let x = hunt_home().await;
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    // Its week is over: always on, its own 7 days, 61 W.
    lows(x.c(), &x.d["mains"], 61.0, 4).await;
    end_now(&x).await;
    let r = req(x.c(), &x.ben, "GET", "/energy/hunt", None).await;
    assert_eq!(r.json["state"], "ended", "{}", r.json);
    assert!(r.json.get("ended_early").is_none(), "{}", r.json);
    let res = &r.json["result"];
    assert_eq!(res["watts"], json!(61.0));
    assert_eq!(res["saved_watts"], json!(23.0));
    assert_eq!(res["saved_year_wh"], json!(201480.0));
    assert_eq!(res["saved_year_cost"], json!(50.37));
    assert_eq!(res["currency"], "EUR");
    assert_eq!(r.json["suggested_stars"], json!(5), "a star for every 5 W");
    assert_eq!(
        req(x.c(), &x.pat, "POST", "/energy/hunt/end", None).await.status,
        StatusCode::CONFLICT,
        "ended already"
    );
    let m = lock(&x.c().model);
    let mission = m.hunt.homes["p_home"].clone();
    assert_eq!(
        message(&mission, &m, "en"),
        "Power hunt: the team brought always-on from 84 W to 61 W, 23 W less, about EUR 50 a year."
    );
    assert!(message(&mission, &m, "de").contains("etwa 50 EUR im Jahr"));
    // More than before, or the same: about the same, never blame; one star
    // for taking part.
    let mut worse = mission.clone();
    worse.result.as_mut().unwrap().watts = 90.0;
    let said = message(&worse, &m, "en");
    assert_eq!(
        said,
        "Power hunt: always-on is about the same as last week, 90 W. Thank you for hunting!"
    );
    assert!(!said.contains("less") && !said.contains("-6"), "{said}");
    assert_eq!(worse.suggested(), 1);
    let mut same = mission.clone();
    same.result.as_mut().unwrap().watts = 83.6;
    assert!(message(&same, &m, "en").contains("about the same"));
}

#[tokio::test]
async fn show_a_grown_up_posts_once_and_is_refused_within_the_hour() {
    let x = hunt_home().await;
    let c = x.c();
    let show = async |s: &str| req(c, s, "POST", "/energy/hunt/show", None).await;
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    // Chat off: nothing posted, and the hour is not taken.
    let r = show(&x.mia).await;
    assert_eq!(r.code(), "chat_off", "{}", r.json);
    assert!(x.get(&x.mia).await.get("shown").is_none());
    let r = req(c, &x.amy, "PUT", "/chat", Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    switch(c, "tv_plug", false);
    // A guest takes no part.
    assert_eq!(show(&x.gina).await.status, StatusCode::FORBIDDEN);
    let r = show(&x.mia).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["shown"].is_string(), "{}", r.json);
    // Within the hour: refused, with when it may again.
    let r = show(&x.kitchen).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    assert_eq!(r.json["error"]["limit"], "hunt_show");
    let wait = r.json["error"]["retry_after_s"].as_i64().unwrap();
    assert!(wait > 3_500 && wait <= 3_600, "{wait}");
    // What the Home chat holds: the team's progress, no child named.
    let here = Some("127.0.0.1");
    let said = async || {
        let r = call(
            c,
            As::Cookie(&x.mia),
            here,
            "GET",
            "/chat/conversations",
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let fam = r.json[0]["id"].as_str().unwrap().to_owned();
        let path = format!("/chat/conversations/{fam}/messages");
        let r = call(c, As::Cookie(&x.mia), here, "GET", &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|m| m["parts"].as_array().cloned().unwrap_or_default())
            .filter_map(|p| p["text"].as_str().map(str::to_owned))
            .filter(|t| t.starts_with("Power hunt"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        said().await,
        ["Power hunt: always-on is down from 84 W to 70 W so far."]
    );
    // An hour on, again: from the wall panel, as the home's administrator
    // writes it, its own person being in no conversation.
    lock(&c.model).hunt.homes.get_mut("p_home").unwrap().shown = Some(now_ms() - HOUR - 1);
    let r = show(&x.kitchen).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(said().await.len(), 2);
    for t in said().await {
        for name in ["Mia", "Leo"] {
            assert!(!t.contains(name), "{name} in {t}");
        }
    }
}

#[tokio::test]
async fn stars_go_once_to_each_child_who_joined_by_one_who_may_configure_the_list() {
    let x = hunt_home().await;
    let c = x.c();
    let r = req(
        c,
        &x.amy,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &x.pat,
        "PUT",
        &format!("/lists/{list}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 5 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let give = async |s: &str, n: u8| {
        req(
            c,
            s,
            "POST",
            "/energy/hunt/stars",
            Some(json!({ "list": list, "stars": n })),
        )
        .await
    };
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    for s in [&x.mia, &x.kitchen] {
        let body = if *s == x.kitchen {
            json!({ "who": "u_leo" })
        } else {
            json!({})
        };
        assert_eq!(
            req(c, s, "POST", "/energy/hunt/join", Some(body)).await.status,
            StatusCode::OK
        );
    }
    assert_eq!(
        give(&x.pat, 3).await.status,
        StatusCode::CONFLICT,
        "it still runs"
    );
    assert_eq!(
        req(c, &x.pat, "POST", "/energy/hunt/end", None).await.status,
        StatusCode::OK
    );
    // The lists it offers: those with rewards the reader may configure.
    let v = x.get(&x.pat).await;
    assert_eq!(
        v["star_lists"],
        json!([{ "list": list, "name": "Chores" }]),
        "{v}"
    );
    assert!(
        x.get(&x.ben).await.get("star_lists").is_none(),
        "Ben may only control it"
    );
    // Not by one who may only control the list; not 0 or 11 stars.
    let r = give(&x.ben, 3).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    for n in [0, 11] {
        assert_eq!(give(&x.pat, n).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let r = give(&x.pat, 3).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["stars"]["stars"], json!(3));
    assert_eq!(r.json["stars"]["list"], json!(list));
    assert!(r.json.get("star_lists").is_none());
    // Each child their own count; a parent each one's; a child no list id.
    let stars_of = async |s: &str| {
        let r = req(c, s, "GET", &format!("/lists/{list}"), None).await;
        r.json.get("stars").cloned().unwrap_or(Json::Null)
    };
    assert_eq!(stars_of(&x.mia).await, json!({ "u_mia": 3 }));
    assert_eq!(stars_of(&x.leo).await, json!({ "u_leo": 3 }));
    assert_eq!(stars_of(&x.pat).await, json!({ "u_mia": 3, "u_leo": 3 }));
    let v = x.get(&x.mia).await;
    assert_eq!(v["stars"], json!({ "stars": 3, "at": v["stars"]["at"] }), "{v}");
    // Once a mission.
    let r = give(&x.amy, 3).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    assert_eq!(stars_of(&x.pat).await, json!({ "u_mia": 3, "u_leo": 3 }));
}

/// Waits until something holds, however long a busy machine takes for it.
async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// The mission's week is over: the timer ends it, with its result.
async fn end_now(x: &Hunt) {
    let c = x.c();
    lock(&c.model).hunt.homes.get_mut("p_home").unwrap().ends = now_ms() - 1_000;
    super::due(c);
    for _ in 0..100 {
        if !lock(&c.model).hunt.homes["p_home"].running() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the timer did not end it");
}

#[tokio::test]
async fn a_mission_ended_early_has_no_result_and_may_still_give_its_stars() {
    let x = hunt_home().await;
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    assert_eq!(
        req(x.c(), &x.mia, "POST", "/energy/hunt/join", Some(json!({})))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        req(x.c(), &x.mia, "POST", "/energy/hunt/end", None).await.status,
        StatusCode::FORBIDDEN
    );
    lows(x.c(), &x.d["mains"], 61.0, 4).await;
    let asked = x.asked().len();
    let r = req(x.c(), &x.ben, "POST", "/energy/hunt/end", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["state"], "ended");
    assert_eq!(r.json["ended_early"], json!(true), "{}", r.json);
    assert!(r.json.get("result").is_none(), "no week to compare: {}", r.json);
    assert_eq!(x.asked().len(), asked, "always on is not asked");
    assert_eq!(r.json["suggested_stars"], json!(1), "taking part counts");
    let m = lock(&x.c().model);
    let said = message(&m.hunt.homes["p_home"], &m, "en");
    assert!(!said.contains("less"), "{said}");
}

#[tokio::test]
async fn an_end_whose_request_goes_away_still_ends_the_mission() {
    let x = hunt_home().await;
    let c = x.c().clone();
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    // What the end waits for is held; its client goes away meanwhile.
    let gate = Arc::new(tokio::sync::Notify::new());
    lock(&c.model).hunt.gate = Some(gate.clone());
    let ben = x.ben.clone();
    let c2 = c.clone();
    let asked = tokio::spawn(async move { req(&c2, &ben, "POST", "/energy/hunt/end", None).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    asked.abort();
    let _ = asked.await;
    lock(&c.model).hunt.gate = None;
    gate.notify_waiters();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let v = x.get(&x.pat).await;
    assert_eq!(v["state"], "ended", "{v}");
    assert_eq!(next_due(&c), None, "nothing left marked as ending");
    assert_eq!(
        x.start(&x.pat, json!([])).await.status,
        StatusCode::CREATED,
        "a new one starts"
    );
}

/// Ends the mission and lets the children of `who` join first.
async fn ended_with(x: &Hunt, who: &[&str]) -> String {
    let c = x.c();
    let r = req(
        c,
        &x.amy,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &x.pat,
        "PUT",
        &format!("/lists/{list}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 5 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    for w in who {
        let r = req(
            c,
            &x.kitchen,
            "POST",
            "/energy/hunt/join",
            Some(json!({ "who": w })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    end_now(x).await;
    list
}

async fn stars_on(x: &Hunt, s: &str, list: &str) -> Json {
    let r = req(x.c(), s, "GET", &format!("/lists/{list}"), None).await;
    r.json.get("stars").cloned().unwrap_or(Json::Null)
}

#[tokio::test]
async fn stars_whose_request_goes_away_are_still_given_whole_once() {
    let x = hunt_home().await;
    let c = x.c().clone();
    let list = ended_with(&x, &["u_mia", "u_leo"]).await;
    // The database is held as the stars are given; the client goes away.
    let (pat, l2, c2) = (x.pat.clone(), list.clone(), c.clone());
    let (asked, release, held) = gift_waiting(&c, &list, async move {
        req(
            &c2,
            &pat,
            "POST",
            "/energy/hunt/stars",
            Some(json!({ "list": l2, "stars": 3 })),
        )
        .await
    })
    .await;
    asked.abort();
    let _ = asked.await;
    drop(release);
    held.await.unwrap();
    // The stars are given on, with nobody waiting for the answer.
    for _ in 0..200 {
        if x.get(&x.pat).await["stars"]["stars"] == json!(3) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        stars_on(&x, &x.pat, &list).await,
        json!({ "u_mia": 3, "u_leo": 3 })
    );
    assert_eq!(x.get(&x.pat).await["stars"]["stars"], json!(3));
    let r = req(
        &c,
        &x.pat,
        "POST",
        "/energy/hunt/stars",
        Some(json!({ "list": list, "stars": 3 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(
        stars_on(&x, &x.pat, &list).await,
        json!({ "u_mia": 3, "u_leo": 3 })
    );
}

#[tokio::test]
async fn stars_that_could_not_be_kept_give_no_one_any_and_may_be_given_again() {
    let x = hunt_home().await;
    let c = x.c();
    let list = ended_with(&x, &["u_mia", "u_leo"]).await;
    // The mission cannot be written: nothing is given.
    sql(c, NO_WRITE).await;
    let give = || {
        req(
            c,
            &x.pat,
            "POST",
            "/energy/hunt/stars",
            Some(json!({ "list": list, "stars": 3 })),
        )
    };
    let r = give().await;
    assert!(r.status.is_server_error(), "{}", r.json);
    assert_eq!(stars_on(&x, &x.pat, &list).await, Json::Null, "no child got any");
    assert!(x.get(&x.pat).await.get("stars").is_none());
    sql(c, WRITES_AGAIN).await;
    let r = give().await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        stars_on(&x, &x.pat, &list).await,
        json!({ "u_mia": 3, "u_leo": 3 })
    );
    // Once, also after a restart.
    let read = c.db.call(|dbs| load(&dbs.home)).await.unwrap();
    lock(&c.model).hunt.homes = read.homes;
    assert_eq!(give().await.status, StatusCode::CONFLICT);
    assert_eq!(
        stars_on(&x, &x.pat, &list).await,
        json!({ "u_mia": 3, "u_leo": 3 })
    );
}

#[tokio::test]
async fn a_child_who_is_no_child_of_the_home_any_more_gets_no_stars() {
    let x = hunt_home().await;
    let c = x.c();
    let list = ended_with(&x, &["u_mia", "u_leo"]).await;
    // Leo left Young ones since he took part.
    let r = req(c, &x.amy, "PATCH", "/people/u_leo", Some(json!({ "groups": [] }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &x.pat,
        "POST",
        "/energy/hunt/stars",
        Some(json!({ "list": list, "stars": 2 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(stars_on(&x, &x.pat, &list).await, json!({ "u_mia": 2 }));
}

/// Grandpa's radio among the figure's parts, 6 W: named only to him and an
/// administrator, as his room is given to him.
async fn with_radio(x: &Hunt) {
    lows(x.c(), &x.d["radio"], 6.0, 3).await;
}

#[tokio::test]
async fn a_parent_starts_with_what_they_see_and_keeps_what_they_may_not_see_on_the_list() {
    let x = hunt_home().await;
    with_radio(&x).await;
    // Pat, a parent and no administrator: Grandpa's radio is offered to no one by him.
    let mine = ["tv_plug", "tv", "aquarium", "desk", "lamp_plug"];
    let r = req(x.c(), &x.pat, "GET", "/energy/hunt/offer", None).await;
    assert_eq!(x.named(&r.json["cards"]), mine, "{}", r.json);
    let r = req(x.c(), &x.amy, "GET", "/energy/hunt/offer", None).await;
    assert_eq!(
        x.named(&r.json["cards"]),
        ["tv_plug", "tv", "aquarium", "radio", "desk", "night", "lamp_plug"],
        "an administrator's: {}",
        r.json
    );
    let r = x.start(&x.pat, json!([x.d["radio"]])).await;
    assert_eq!(
        r.json["error"]["field"], "/keep_on/0",
        "not a device Pat sees: {}",
        r.json
    );
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    assert_eq!(x.cards(&x.amy).await, mine, "not even for an administrator");
    let r = req(x.c(), &x.pat, "POST", "/energy/hunt/end", None).await;
    assert_eq!(r.status, StatusCode::OK);
    // Amy starts, keeping the radio on; Pat reads and changes the list without it.
    let r = x.start(&x.amy, json!([x.d["radio"]])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(x.get(&x.pat).await["keep_on"], json!([]));
    let r = req(
        x.c(),
        &x.pat,
        "PUT",
        "/energy/hunt/keep-on",
        Some(json!({ "keep_on": [x.d["aquarium"]] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["keep_on"], json!([x.d["aquarium"]]));
    let v = x.get(&x.amy).await;
    assert_eq!(v["keep_on"], json!([x.d["radio"], x.d["aquarium"]]), "{v}");
    assert_eq!(
        x.named(&v["cards"]),
        ["tv_plug", "tv", "desk", "night", "lamp_plug"]
    );
    // Nor may he name it.
    let r = req(
        x.c(),
        &x.pat,
        "PUT",
        "/energy/hunt/keep-on",
        Some(json!({ "keep_on": [x.d["radio"]] })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/keep_on/0", "{}", r.json);
}

#[tokio::test]
async fn an_unavailable_plug_is_not_found_a_tiny_standby_is_not_offered_and_a_panel_names_a_child_it_sees() {
    let x = hunt_home().await;
    let c = x.c();
    switch(c, "tv_plug", true);
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    switch(c, "tv_plug", false);
    assert_eq!(x.get(&x.mia).await["found"], json!(1));
    // Its plug drops off the network: no longer off as far as anyone knows.
    let mut gone = device("tv_plug", "plug", &["onoff", "power_measurement"]);
    gone.availability = Availability::Offline;
    c.module_devices(MODULE, vec![gone], false);
    let v = x.get(&x.mia).await;
    assert_eq!(
        (v["found"].clone(), v["now_watts"].clone()),
        (json!(0), json!(84.0)),
        "{v}"
    );
    // A standby that rounds to 0.0 W is no card.
    let tiny = AlwaysOn {
        watts: Some(10.0),
        parts: vec![
            part(&x.d["desk"], 0.04, false),
            part(&x.d["lamp_plug"], 0.06, false),
        ],
        ..AlwaysOn::default()
    };
    let list = super::offered(&lock(&c.model), "p_home", &tiny);
    assert_eq!(list.iter().map(|c| c.watts).collect::<Vec<_>>(), [0.06]);
    // A child whom the kitchen's panel does not see (no calendar it sees
    // names her) is not named by it.
    person(c, "zoe", Rights::default()).await;
    let r = req(
        c,
        &x.amy,
        "PATCH",
        "/people/u_zoe",
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &x.kitchen,
        "POST",
        "/energy/hunt/join",
        Some(json!({ "who": "u_zoe" })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("/who")),
        "{}",
        r.json
    );
    let r = req(
        c,
        &x.kitchen,
        "POST",
        "/energy/hunt/join",
        Some(json!({ "who": "u_mia" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// Writes of `energy_hunt` fail from here on, as on a full disk: an update
/// of a row and a new one.
const NO_WRITE: &str =
    "CREATE TEMP TRIGGER no_hunt_update BEFORE UPDATE ON energy_hunt BEGIN SELECT RAISE(ABORT, 'full'); END;
     CREATE TEMP TRIGGER no_hunt_insert BEFORE INSERT ON energy_hunt BEGIN SELECT RAISE(ABORT, 'full'); END;";
/// And are kept again.
const WRITES_AGAIN: &str = "DROP TRIGGER no_hunt_update; DROP TRIGGER no_hunt_insert;";

async fn sql(c: &Arc<Core>, text: &'static str) {
    c.db.call(move |dbs| dbs.home.execute_batch(text).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

/// Runs a request that gives a mission's stars on `list` with the database
/// held, letting it on one database call at a time (the next hold queued
/// before the last is let go) until Mia's gift is in memory and its write
/// waits behind the hold: the request, and the hold to let go.
async fn gift_waiting(
    c: &Arc<Core>,
    list: &str,
    asked: impl std::future::Future<Output = Answer> + Send + 'static,
) -> (
    tokio::task::JoinHandle<Answer>,
    std::sync::mpsc::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let wait = || tokio::time::sleep(std::time::Duration::from_millis(20));
    let (mut release, mut held) = crate::api::tests::hold_db(c).await;
    let asked = tokio::spawn(asked);
    wait().await;
    for _ in 0..50 {
        if crate::lists::more::held_stars(c, list, "u_mia") > 0 {
            return (asked, release, held);
        }
        let c2 = c.clone();
        let next = tokio::spawn(async move { crate::api::tests::hold_db(&c2).await });
        wait().await;
        drop(release);
        held.await.unwrap();
        (release, held) = next.await.unwrap();
        wait().await;
    }
    panic!("the gift did not reach memory");
}

async fn hunt_rows(c: &Arc<Core>) -> i64 {
    c.db.call(|dbs| {
        dbs.home
            .query_row("SELECT count(*) FROM energy_hunt", [], |r| r.get(0))
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// A move-out between a mission's end falling due and its being kept: the
/// residents' mission leaves the database first, as a move-out takes it
/// (building/moves.rs), and memory after; the end, kept as an update of its
/// row, brings no row back, and the mission goes from memory too.
#[tokio::test]
async fn a_move_out_between_an_end_due_and_its_store_leaves_no_row() {
    let x = hunt_home().await;
    let c = x.c().clone();
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    // Its end has come; the result it waits for is held.
    let gate = Arc::new(tokio::sync::Notify::new());
    lock(&c.model).hunt.gate = Some(gate.clone());
    lock(&c.model).hunt.homes.get_mut("p_home").unwrap().ends = now_ms() - 1_000;
    super::due(&c);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    c.db.call(|dbs| forget(&dbs.home, "p_home")).await.unwrap();
    assert_eq!(hunt_rows(&c).await, 0);
    lock(&c.model).hunt.gate = None;
    gate.notify_waiters();
    // Memory lets go of it once the database has answered the store.
    until("the mission goes from memory", || {
        !lock(&c.model).hunt.homes.contains_key("p_home")
    })
    .await;
    assert_eq!(
        hunt_rows(&c).await,
        0,
        "the old household's mission is not brought back"
    );
    assert_eq!(next_due(&c), None);
}

/// An end that cannot be kept leaves the mission running, in memory as on
/// disk: a parent's is refused, and the timer's is tried again a minute on,
/// never at once.
#[tokio::test]
async fn an_end_that_cannot_be_kept_leaves_it_running_and_the_timer_tries_again() {
    let x = hunt_home().await;
    let c = x.c();
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    sql(c, NO_WRITE).await;
    let r = req(c, &x.ben, "POST", "/energy/hunt/end", None).await;
    assert!(r.status.is_server_error(), "{}", r.json);
    let v = x.get(&x.pat).await;
    assert_eq!(v["state"], "running", "{v}");
    assert!(v.get("ended_early").is_none() && v.get("ended").is_none(), "{v}");
    // Its week is over: the timer's end is not kept either.
    lock(&c.model).hunt.homes.get_mut("p_home").unwrap().ends = now_ms() - 1_000;
    let before = now_ms();
    super::due(c);
    until("the timer's end is not kept", || {
        lock(&c.model).hunt.retry.contains_key("p_home")
    })
    .await;
    assert_eq!(x.get(&x.mia).await["state"], "running");
    let due = next_due(c).unwrap();
    assert!(
        due >= before + RETRY_END,
        "a minute on, not at once: {due} {before}"
    );
    // Before then the timer leaves it alone.
    super::due(c);
    assert!(!lock(&c.model).hunt.ending.contains("p_home"));
    // The disk is back and the minute over: it ends, with its result.
    sql(c, WRITES_AGAIN).await;
    lock(&c.model).hunt.retry.insert("p_home".into(), now_ms() - 1);
    lows(c, &x.d["mains"], 61.0, 4).await;
    super::due(c);
    // Memory calls it ended before the disk has it; the try is over once it is kept.
    until("the end is kept", || lock(&c.model).hunt.retry.is_empty()).await;
    let v = x.get(&x.pat).await;
    assert_eq!(v["state"], "ended", "{v}");
    assert_eq!(v["result"]["saved_watts"], json!(23.0), "{v}");
    let read = c.db.call(|dbs| load(&dbs.home)).await.unwrap();
    let kept = &read.homes["p_home"];
    assert!(kept.ended.is_some() && !kept.early, "{kept:?}");
    assert_eq!(kept.result.as_ref().map(|r| r.watts), Some(61.0));
}

/// A join that cannot be kept did not happen, in memory as on disk.
#[tokio::test]
async fn a_join_that_cannot_be_kept_is_not_a_join() {
    let x = hunt_home().await;
    let c = x.c();
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    let join = || req(c, &x.mia, "POST", "/energy/hunt/join", Some(json!({})));
    sql(c, NO_WRITE).await;
    let r = join().await;
    assert!(r.status.is_server_error(), "{}", r.json);
    let v = x.get(&x.mia).await;
    assert_eq!((&v["team"], &v["hunting"]), (&json!(0), &json!(false)), "{v}");
    sql(c, WRITES_AGAIN).await;
    let r = join().await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!((&r.json["team"], &r.json["hunting"]), (&json!(1), &json!(true)));
}

/// A star gift that cannot be kept is undone by taking the gifts off, so
/// that stars earned meanwhile (a chore Mia ticked off as the gift waited
/// for the disk) stay.
#[tokio::test]
async fn a_failed_star_gift_takes_the_gifts_off_and_keeps_a_chore_ticked_meanwhile() {
    let x = hunt_home().await;
    let c = x.c().clone();
    let list = ended_with(&x, &["u_mia", "u_leo"]).await;
    sql(&c, NO_WRITE).await;
    let (pat, l2, c2) = (x.pat.clone(), list.clone(), c.clone());
    let (asked, release, held) = gift_waiting(&c, &list, async move {
        req(
            &c2,
            &pat,
            "POST",
            "/energy/hunt/stars",
            Some(json!({ "list": l2, "stars": 3 })),
        )
        .await
    })
    .await;
    crate::lists::more::earned(&c, &list, "u_mia", 2);
    drop(release);
    held.await.unwrap();
    let r = asked.await.unwrap();
    assert!(r.status.is_server_error(), "{}", r.json);
    assert_eq!(
        stars_on(&x, &x.pat, &list).await,
        json!({ "u_mia": 2 }),
        "the gifts off, Mia's chore kept"
    );
    assert!(x.get(&x.pat).await.get("stars").is_none());
}

/// A hunt's card is never a meter, a source or a charger: not the
/// home's grid part, a part with an EV charger or a store of energy, nor a
/// grid or home meter, whatever switches they have.
#[tokio::test]
async fn a_hunt_s_card_is_never_a_meter_a_source_or_a_charger() {
    let x = hunt_home().await;
    let c = x.c();
    c.module_devices(
        MODULE,
        vec![
            device("mains", "plug", &["onoff", "energy_meter", "power_measurement"]),
            device("wallbox", "plug", &["onoff", "ev_charger", "power_measurement"]),
            device("store", "plug", &["onoff", "energy_storage", "power_measurement"]),
            device("meter_a", "grid_meter", &["onoff", "power_measurement"]),
            device("meter_b", "home_meter", &["onoff", "power_measurement"]),
            device("kettle", "plug", &["onoff", "power_measurement"]),
        ],
        false,
    );
    let id = |m: &str| id_of(c, m);
    let r = req(
        c,
        &x.amy,
        "PATCH",
        &format!("/devices/{}", id("mains")),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = AlwaysOn {
        watts: Some(100.0),
        parts: ["mains", "wallbox", "store", "meter_a", "meter_b", "kettle"]
            .iter()
            .enumerate()
            .map(|(i, m)| part(&id(m), 20.0 - i as f64, false))
            .collect(),
        ..AlwaysOn::default()
    };
    let list = super::offered(&lock(&c.model), "p_home", &a);
    assert_eq!(
        list.iter().map(|x| x.device.clone()).collect::<Vec<_>>(),
        [id("kettle")]
    );
}

/// A wall panel never leads a hunt, whoever it is signed in as: the hall's
/// panel signed in as Amy, the administrator, neither offers nor starts,
/// keeps on, ends or gives stars, and reads `may_lead` false.
#[tokio::test]
async fn a_wall_panel_never_leads_a_hunt_whoever_it_is_signed_in_as() {
    let x = hunt_home().await;
    let c = x.c();
    let r = req(
        c,
        &x.amy,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &x.pat,
        "PUT",
        &format!("/lists/{list}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 5 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &x.amy,
        "POST",
        "/panels",
        Some(json!({ "name": "Hall", "person": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(x.get(&x.amy).await, json!({ "state": "none", "may_lead": false }));
    let r = req(c, &x.amy, "GET", "/energy/hunt/offer", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert_eq!(x.start(&x.amy, json!([])).await.status, StatusCode::FORBIDDEN);
    // Pat starts it from his phone; on the panel it is not led.
    assert_eq!(x.start(&x.pat, json!([])).await.status, StatusCode::CREATED);
    let r = req(
        c,
        &x.amy,
        "PUT",
        "/energy/hunt/keep-on",
        Some(json!({ "keep_on": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = req(c, &x.amy, "POST", "/energy/hunt/end", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let v = x.get(&x.amy).await;
    assert_eq!(
        (&v["state"], &v["may_lead"]),
        (&json!("running"), &json!(false)),
        "{v}"
    );
    assert!(v.get("joined").is_none() && v.get("keep_on").is_none(), "{v}");
    let r = req(c, &x.mia, "POST", "/energy/hunt/join", Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &x.pat, "POST", "/energy/hunt/end", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Ended: no stars from the panel, and none offered there.
    assert!(x.get(&x.amy).await.get("star_lists").is_none());
    let r = req(
        c,
        &x.amy,
        "POST",
        "/energy/hunt/stars",
        Some(json!({ "list": list, "stars": 3 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert_eq!(stars_on(&x, &x.pat, &list).await, Json::Null);
    // From Pat's phone, as before.
    let r = req(
        c,
        &x.pat,
        "POST",
        "/energy/hunt/stars",
        Some(json!({ "list": list, "stars": 3 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// Decision 27 is one rule across the energy views (rooms.rs, `named_to`):
/// a child's room given also to the cleaner, a visitor, is still the child's,
/// so her brother gets no card of its night light, as always on and the
/// rooms leave it unnamed to him.
#[tokio::test]
async fn a_childs_room_also_given_to_the_cleaner_hides_its_plug_from_her_brother() {
    let x = hunt_home().await;
    let room = lock(&x.c().model).devices[&x.d["night"]].place.clone().unwrap();
    person(
        x.c(),
        "cleaner",
        Rights {
            places: [(room, Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let r = req(
        x.c(),
        &x.amy,
        "PATCH",
        "/people/u_cleaner",
        Some(json!({ "groups": ["g_guests"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = x.start(&x.amy, json!([])).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert!(x.cards(&x.mia).await.contains(&"night"), "Mia, whose room it is");
    assert!(!x.cards(&x.leo).await.contains(&"night"), "not her brother");
    let named_to_leo = {
        let m = lock(&x.c().model);
        let leo = crate::energy::device::as_person(&m, "p_home", "u_leo").unwrap();
        crate::energy::rooms::named_to(&m, &leo)(&m.devices[&x.d["night"]])
    };
    assert!(!named_to_leo, "the rooms' rule agrees");
}
