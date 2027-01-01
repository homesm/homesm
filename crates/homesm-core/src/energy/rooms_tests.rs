//! Energy per room: rooms add up to their parts' figures, at the same hourly
//! prices, through the places around them; the parts in no room have a row
//! of their own; a part the person may not see is in no room; a child's own
//! room is one total to a sibling and part by part to the child and an
//! administrator, in the floor above it and in the answer's own parts too,
//! visitors given it aside, and a helper counting a device in it with it; a
//! room given to two who live here, or in a building through the home's
//! memberships; a guest sees only the rooms given; `include` names what to
//! add and refuses what it does not know or is too long; the grid meter is
//! in no room; rooms without a price, their limits and their order; rooms
//! over closed days from the day rollup's documents.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::{MAX_ROOMS, Snapshot, group, own_rooms};
use crate::api::Principal;
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::energy::tariffs::{self, Pricing};
use crate::energy::tests::fits_the_contract;
use crate::energy::{Counted, Hourly, Hours, How, MAX_PARTS, Work, answer, days_of};
use crate::model::{Place, Right, Rights};

const MODULE: &str = "zigbee";
/// The day the plugs count in, and an instant in it.
const DAY: &str = "period=day&at=2026-10-13T12:00:00Z";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn num(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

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

/// Plugs that measure energy, added to the home, by their ids in the core.
fn plugs(c: &Arc<Core>, names: &[&str]) -> Vec<String> {
    c.module_devices(
        MODULE,
        names
            .iter()
            .map(|n| device(n, "plug", &["onoff", "power_measurement", "energy_meter"]))
            .collect(),
        true,
    );
    names.iter().map(|n| id_of(c, n)).collect()
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// A place of the test home, in `parent`.
fn place(c: &Core, id: &str, kind: &str, parent: &str) {
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

/// Puts a device in a place.
fn put(c: &Core, device: &str, place: &str) {
    lock(&c.model).devices.get_mut(device).unwrap().place = Some(place.into());
}

/// Each plug (by its module's id) counts its watt-hours from 09:30 to
/// 11:30 on the day asked.
async fn count(c: &Arc<Core>, plugs: &[(&str, f64)]) {
    let r = |id: &str, v: f64, t: &str| {
        Reading::new(id, "main", "energy_meter", "imported", Data::Number(v))
            .at(at(t))
            .quality(Quality::Fresh)
    };
    c.module_readings(
        MODULE,
        plugs
            .iter()
            .flat_map(|(id, wh)| {
                [
                    r(id, 1000.0, "2026-10-13T09:30:00Z"),
                    r(id, 1000.0 + wh, "2026-10-13T11:30:00Z"),
                ]
            })
            .collect(),
    );
    c.flush(true).await;
}

/// `GET /energy` of the day with `include=rooms`, as the answer fits the
/// contract.
async fn rooms_of(c: &Arc<Core>, session: &str) -> Json {
    let r = call(
        c,
        As::Cookie(session),
        None,
        "GET",
        &format!("/energy?{DAY}&include=rooms"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits_the_contract(&r.json);
    r.json
}

/// The row of a place (null for no room).
fn row<'a>(v: &'a Json, place: Option<&str>) -> Option<&'a Json> {
    v["rooms"]
        .as_array()?
        .iter()
        .find(|r| r["place"].as_str() == place)
}

/// The places listed, in their order.
fn listed(v: &Json) -> Vec<Option<String>> {
    v["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["place"].as_str().map(str::to_owned))
        .collect()
}

/// The devices a row names, in its order.
fn named(r: &Json) -> Vec<String> {
    r["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["device"].as_str().unwrap().to_owned())
        .collect()
}

fn counted(device: &str, how: How, counts: Option<(&str, &str)>) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(1),
        how,
        counts: counts.map(|(d, p)| (d.into(), p.into())),
        since: 0,
        until_meter: None,
        ..crate::energy::tests::plain()
    }
}

fn hours(list: &[(i64, f64)]) -> Hours {
    list.iter().map(|(h, x)| (*h, (*x, None))).collect()
}

/// Two rooms on one floor and a lamp on the floor itself; a router with no
/// place and a television in the whole home; a heater counted by an
/// energy-from-power helper that has no room of its own. Priced hour by
/// hour: each room's cost is its parts' at the same hours' prices, the
/// floor's is its rooms' and its own lamp's, measured and estimated apart,
/// and the parts in no room have a row of their own.
#[tokio::test]
async fn rooms_add_up_through_the_floor_at_the_parts_prices() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_a", "room", "p_up");
    place(c, "p_b", "room", "p_up");
    let ids = plugs(c, &["a", "b", "router", "tv", "heater"]);
    c.module_devices(MODULE, vec![device("lamp", "light", &["onoff"])], false);
    let lamp = id_of(c, "lamp");
    let [a, b, router, tv, heater] = [0, 1, 2, 3, 4].map(|i| ids[i].clone());
    put(c, &a, "p_a");
    put(c, &b, "p_b");
    put(c, &heater, "p_b");
    put(c, &lamp, "p_up");
    put(c, &tv, "p_home");
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-05-10T00:00:00Z"), at("2026-05-11T00:00:00Z"));
    let h0 = at("2026-05-10T11:00:00Z");
    let lamp_how = How::Estimate {
        watts: 10.0,
        by_level: false,
        off_watts: 0.0,
    };
    let parts = vec![
        (counted(&a, How::Meter, None), hours(&[(h0, 1000.0)])),
        (counted(&b, How::Meter, None), hours(&[(h0 + HOUR, 1000.0)])),
        (counted(&router, How::Meter, None), hours(&[(h0, 200.0)])),
        (counted(&tv, How::Meter, None), hours(&[(h0 + HOUR, 100.0)])),
        (
            counted("d_heater_energy", How::Meter, Some((&heater, "main"))),
            hours(&[(h0, 300.0)]),
        ),
        // On for both hours: 10 Wh in each.
        (
            counted(&lamp, lamp_how, None),
            hours(&[(h0, 1.0), (h0 + HOUR, 1.0)]),
        ),
    ];
    let p = Principal {
        person: "u_amy".into(),
        rights: Rights::administrator(),
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".into(),
        home: "p_home".into(),
        installation: Right::None,
        building: false,
    };
    let only: Vec<Counted> = parts.iter().map(|x| x.0.clone()).collect();
    let snapshot = Snapshot::of(&lock(&c.model), &p, &only, true);
    let prices: BTreeMap<i64, f64> = [(h0, 0.1), (h0 + HOUR, 0.5)].into();
    // The device's price per hour, 0.3 for an hour it gives none.
    let mut pricing = Pricing::new(&tariffs::device("d_price", 0.3, "EUR", None), tz.clone());
    if let Some(pr) = pricing.as_mut() {
        pr.set_device(
            "d_price".into(),
            Some(Hourly {
                by: prices,
                carried: None,
            }),
        );
    }
    let a_ = answer(&Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing,
        parts,
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: Some(snapshot),
        now: to,
        quarters: Default::default(),
        ..Default::default()
    });
    fits_the_contract(&a_);
    let v = &a_;
    assert_eq!(
        listed(v),
        vec![Some("p_up".into()), Some("p_b".into()), Some("p_a".into()), None],
        "the most costly first: {v}"
    );
    let part_cost = |d: &str| {
        v["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["device"] == d)
            .map_or(f64::NAN, |x| num(x, "cost"))
    };
    let up = row(v, Some("p_up")).unwrap();
    assert!(
        close(num(up, "measured_wh"), 2300.0) && close(num(up, "estimated_wh"), 20.0),
        "the rooms' and the floor's own lamp, estimated apart: {up}"
    );
    assert!(close(num(up, "cost"), 0.1 + 0.5 + 0.03 + 0.006), "{up}");
    assert_eq!(
        named(up),
        vec![b.clone(), a.clone(), "d_heater_energy".into(), lamp.clone()],
        "the most costly first: {up}"
    );
    assert_eq!(up["parent"], Json::Null, "a floor right in the home: {up}");
    assert_eq!(up["hidden_parts"], 0, "{up}");
    let rb = row(v, Some("p_b")).unwrap();
    assert!(
        close(num(rb, "measured_wh"), 1300.0) && close(num(rb, "cost"), 0.53),
        "the heater's helper is in the heater's room: {rb}"
    );
    assert_eq!(rb["parent"], "p_up", "{rb}");
    let ra = row(v, Some("p_a")).unwrap();
    assert!(
        close(num(ra, "cost"), part_cost(&a)) && close(num(ra, "cost"), 0.1),
        "at the hour's price, not the home's: {ra}"
    );
    let none = row(v, None).unwrap();
    assert!(
        close(num(none, "measured_wh"), 300.0) && close(num(none, "cost"), 0.07),
        "no place, and the whole home: {none}"
    );
    assert_eq!(named(none), vec![tv.clone(), router.clone()], "{none}");
    // Every row's cost is its named parts' costs as the answer gives them,
    // and the rows right in the home add up to the home's.
    for r in v["rooms"].as_array().unwrap() {
        let sum: f64 = named(r).iter().map(|d| part_cost(d)).sum();
        assert!(close(num(r, "cost"), sum), "{r}");
    }
    let top: f64 = v["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["parent"].is_null())
        .map(|r| num(r, "cost"))
        .sum();
    assert!(close(top, num(v, "energy_cost")), "{v}");
}

/// A floor with two rooms, one plug each; Bo may see one of the plugs
/// alone. The other is in no room of his: not in the floor's figures, not
/// named, and its room is not listed.
#[tokio::test]
async fn a_part_the_person_may_not_see_is_in_no_room() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_a", "room", "p_up");
    place(c, "p_b", "room", "p_up");
    let ids = plugs(c, &["a", "b"]);
    put(c, &ids[0], "p_a");
    put(c, &ids[1], "p_b");
    let amy = person(c, "amy", Rights::administrator()).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(ids[0].clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    count(c, &[("a", 100.0), ("b", 400.0)]).await;
    let v = rooms_of(c, &session(c, &amy)).await;
    assert!(
        close(num(row(&v, Some("p_up")).unwrap(), "measured_wh"), 500.0),
        "{v}"
    );
    let v = rooms_of(c, &session(c, &bo)).await;
    assert_eq!(listed(&v), vec![Some("p_up".into()), Some("p_a".into())], "{v}");
    let up = row(&v, Some("p_up")).unwrap();
    assert!(close(num(up, "measured_wh"), 100.0), "{up}");
    assert_eq!(named(up), vec![ids[0].clone()], "{up}");
    assert_eq!(up["hidden_parts"], 0, "not counted at all: {up}");
    assert!(!v.to_string().contains(ids[1].as_str()), "{v}");
}

/// Mia's own room (given on her page) holds two plugs, one of them on her
/// desk, a zone inside it; the bathroom beside it on the same floor holds a
/// third. Cleo, who visits, is given both Mia's room (a sleepover) and the
/// bathroom: Mia's room stays Mia's, and the bathroom, given to a visitor
/// alone, is no one's own. Her brother Leo and Cleo see her room and her desk
/// as totals, the floor naming only the bathroom's plug, and the answer's own
/// `parts` leave Mia's plugs out, counted in `hidden_parts`; Mia and Amy,
/// who administers the home, see every part.
#[tokio::test]
async fn a_childs_own_room_is_one_total_to_a_sibling() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_mia", "room", "p_up");
    place(c, "p_desk", "zone", "p_mia");
    place(c, "p_bath", "room", "p_up");
    let ids = plugs(c, &["lamp", "console", "towels"]);
    let [lamp, console, towels] = [0, 1, 2].map(|i| ids[i].clone());
    put(c, &lamp, "p_mia");
    put(c, &console, "p_desk");
    put(c, &towels, "p_bath");
    let amy = person(c, "amy", Rights::administrator()).await;
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    let cleo = person(
        c,
        "cleo",
        Rights {
            places: [
                ("p_bath".to_owned(), Right::Control),
                ("p_mia".to_owned(), Right::Control),
            ]
            .into(),
            ..Rights::default()
        },
    )
    .await;
    crate::groups::settle(c).await.unwrap();
    {
        let mut m = lock(&c.model);
        let scope = crate::groups::scope(&m, "p_home");
        let inner = m
            .groups
            .in_scope(&scope)
            .into_iter()
            .find(|g| g.preset == Some(crate::groups::Preset::InnerCircle))
            .map(|g| g.id.clone())
            .unwrap();
        m.groups.set(&scope, &cleo, &[inner]);
        crate::groups::apply(&mut m);
        assert!(!crate::presence::lives_here(&m, "p_home", &cleo));
    }
    count(c, &[("lamp", 100.0), ("console", 300.0), ("towels", 50.0)]).await;

    let all = rooms_of(c, &session(c, &amy)).await;
    for (who, sees) in [(&leo, "Leo"), (&cleo, "Cleo")] {
        let v = rooms_of(c, &session(c, who)).await;
        let room = row(&v, Some("p_mia")).unwrap();
        assert!(close(num(room, "measured_wh"), 400.0), "{sees}: {room}");
        assert_eq!(named(room), Vec::<String>::new(), "{room}");
        assert_eq!(room["hidden_parts"], 2, "{room}");
        let desk = row(&v, Some("p_desk")).unwrap();
        assert_eq!(
            (named(desk).len(), &desk["hidden_parts"]),
            (0, &json!(1)),
            "{desk}"
        );
        assert_eq!(desk["parent"], "p_mia", "{desk}");
        let up = row(&v, Some("p_up")).unwrap();
        assert!(close(num(up, "measured_wh"), 450.0), "{up}");
        assert_eq!(
            named(up),
            vec![towels.clone()],
            "the floor names none of Mia's parts, and Cleo's bathroom is no one's own: {up}"
        );
        assert_eq!(up["hidden_parts"], 2, "{up}");
        let bath = row(&v, Some("p_bath")).unwrap();
        assert_eq!(named(bath), vec![towels.clone()], "{bath}");
        assert_eq!(named(&v), vec![towels.clone()], "{sees}: {v}");
        assert_eq!(v["hidden_parts"], 2, "{sees}: {v}");
        for k in ["measured_wh", "estimated_wh"] {
            assert_eq!(v[k], all[k], "{sees}: in the totals: {v}");
        }
        assert_eq!(v["days"], all["days"], "{sees}: {v}");
    }

    for who in [&mia, &amy] {
        let v = rooms_of(c, &session(c, who)).await;
        let room = row(&v, Some("p_mia")).unwrap();
        assert_eq!(named(room), vec![console.clone(), lamp.clone()], "{who}: {room}");
        assert_eq!(room["hidden_parts"], 0, "{who}: {room}");
        let up = row(&v, Some("p_up")).unwrap();
        assert_eq!(
            named(up),
            vec![console.clone(), lamp.clone(), towels.clone()],
            "{who}: {up}"
        );
        assert_eq!(named(&v), named(up), "{who}: {v}");
        assert_eq!(v["hidden_parts"], 0, "{who}: {v}");
    }
}

/// Gus, a guest, is given the kitchen: he sees the kitchen, and the floor
/// above it with the kitchen's plug alone; never the study beside it or
/// its plug.
#[tokio::test]
async fn a_guest_sees_only_the_rooms_given() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_kitchen", "room", "p_up");
    place(c, "p_study", "room", "p_up");
    let ids = plugs(c, &["kettle", "computer"]);
    put(c, &ids[0], "p_kitchen");
    put(c, &ids[1], "p_study");
    let gus = person(
        c,
        "gus",
        Rights {
            home: Right::None,
            places: [("p_kitchen".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    count(c, &[("kettle", 200.0), ("computer", 900.0)]).await;
    let v = rooms_of(c, &session(c, &gus)).await;
    assert_eq!(
        listed(&v),
        vec![Some("p_up".into()), Some("p_kitchen".into())],
        "{v}"
    );
    for place in ["p_kitchen", "p_up"] {
        let r = row(&v, Some(place)).unwrap();
        assert!(close(num(r, "measured_wh"), 200.0), "{r}");
        assert_eq!(named(r), vec![ids[0].clone()], "{r}");
    }
    assert!(!v.to_string().contains(ids[1].as_str()), "{v}");
}

/// `include` names what the answer adds, separated by commas: without
/// `rooms` there are none; a name it does not know is refused with 400,
/// naming it.
#[tokio::test]
async fn include_adds_rooms_and_refuses_what_it_does_not_know() {
    let h = home().await;
    let c = &h.core;
    let ids = plugs(c, &["a"]);
    put(c, &ids[0], "p_hall");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    count(c, &[("a", 100.0)]).await;
    let get = |q: String| {
        let (c, sa) = (c.clone(), sa.clone());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "GET",
                &format!("/energy?{DAY}{q}"),
                None,
                &[],
            )
            .await
        }
    };
    for q in ["", "&include="] {
        let r = get(q.into()).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert!(r.json.get("rooms").is_none(), "{q}: {}", r.json);
    }
    let r = get("&include=rooms,%20rooms".into()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(listed(&r.json), vec![Some("p_hall".into())], "{}", r.json);
    // At most 200 characters: 33 names are 197, 34 are 203.
    let r = get(format!("&include={}", vec!["rooms"; 33].join(","))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = get(format!("&include={}", vec!["rooms"; 34].join(","))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/include", "{}", r.json);
    for bad in ["compare", "rooms,flows"] {
        let r = get(format!("&include={bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.json);
        assert_eq!(r.json["error"]["field"], "/include", "{}", r.json);
        let word = bad.rsplit(',').next().unwrap();
        assert!(
            r.json["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains(&format!("\"{word}\""))),
            "{}",
            r.json
        );
    }
}

/// A meter on the mains in the hall, with a plug beside it: the hall holds
/// the plug alone, and asked for the meter by itself, no room holds it.
#[tokio::test]
async fn the_grid_meter_is_in_no_room() {
    let h = home().await;
    let c = &h.core;
    let ids = plugs(c, &["mains", "plug"]);
    let (mains, plug) = (ids[0].clone(), ids[1].clone());
    put(c, &mains, "p_hall");
    put(c, &plug, "p_hall");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{mains}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    count(c, &[("mains", 1000.0), ("plug", 300.0)]).await;
    let v = rooms_of(c, &sa).await;
    assert_eq!(v["grid"]["parts"][0]["device"], mains.as_str(), "{v}");
    assert_eq!(listed(&v), vec![Some("p_hall".into())], "{v}");
    let hall = row(&v, Some("p_hall")).unwrap();
    assert!(close(num(hall, "measured_wh"), 300.0), "{hall}");
    assert_eq!(named(hall), vec![plug.clone()], "{hall}");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/energy?{DAY}&include=rooms&device={mains}"),
        None,
        &[],
    )
    .await;
    assert!(close(num(&r.json, "measured_wh"), 1000.0), "{}", r.json);
    assert_eq!(r.json["rooms"], json!([]), "{}", r.json);
}

/// Who asks, in the test home.
fn asker(person: &str, rights: Rights) -> Principal {
    Principal {
        person: person.into(),
        rights,
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".into(),
        home: "p_home".into(),
        installation: Right::None,
        building: false,
    }
}

/// The answer of a day in May with these parts, for `p`, with the rooms.
fn answer_as(c: &Core, p: &Principal, parts: Vec<(Counted, Hours)>, price: Option<(f64, String)>) -> Json {
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-05-10T00:00:00Z"), at("2026-05-11T00:00:00Z"));
    let only: Vec<Counted> = parts.iter().map(|x| x.0.clone()).collect();
    let rooms = Snapshot::of(&lock(&c.model), p, &only, true);
    let v = answer(&Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing: price
            .and_then(|(x, currency)| Pricing::new(&tariffs::fixed(x, &currency, None), tz.clone())),
        parts,
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: Some(rooms),
        now: to,
        quarters: Default::default(),
        ..Default::default()
    });
    fits_the_contract(&v);
    v
}

/// A child's own room.
fn own_room(place: &str) -> Rights {
    Rights {
        home: Right::Control,
        places: [(place.to_owned(), Right::Control)].into(),
        ..Rights::default()
    }
}

/// A heater in Mia's room, counted by an energy-from-power helper with no
/// room of its own, and a kettle in the hall: the helper is in Mia's room,
/// so her brother Leo gets it in the room's totals and the answer's, never
/// named; Mia gets it named in both, with the part whose power it counts.
#[tokio::test]
async fn a_helper_counting_a_device_in_a_childs_room_is_named_to_her_alone() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia", "room", "p_home");
    let ids = plugs(c, &["heater", "kettle"]);
    let (heater, kettle) = (ids[0].clone(), ids[1].clone());
    put(c, &heater, "p_mia");
    put(c, &kettle, "p_hall");
    let mia = person(c, "mia", own_room("p_mia")).await;
    let h0 = at("2026-05-10T11:00:00Z");
    let parts = || {
        vec![
            (
                counted("d_heater_energy", How::Meter, Some((&heater, "main"))),
                hours(&[(h0, 500.0)]),
            ),
            (counted(&kettle, How::Meter, None), hours(&[(h0, 100.0)])),
        ]
    };
    let price = || Some((0.3, "EUR".to_owned()));
    let leo = answer_as(
        c,
        &asker(
            "u_leo",
            Rights {
                home: Right::Control,
                ..Rights::default()
            },
        ),
        parts(),
        price(),
    );
    let room = row(&leo, Some("p_mia")).unwrap();
    assert!(close(num(room, "measured_wh"), 500.0), "{room}");
    assert_eq!(
        (named(room).len(), &room["hidden_parts"]),
        (0, &json!(1)),
        "{room}"
    );
    assert_eq!(named(&leo), vec![kettle.clone()], "{leo}");
    assert_eq!(leo["hidden_parts"], 1, "{leo}");
    assert!(close(num(&leo, "measured_wh"), 600.0), "{leo}");
    let v = answer_as(c, &asker(&mia, own_room("p_mia")), parts(), price());
    let room = row(&v, Some("p_mia")).unwrap();
    assert_eq!(
        room["parts"],
        json!([{ "device": "d_heater_energy", "part": "main", "wh": 500.0, "cost": 0.15, "estimated": false, "counts": { "device": heater, "part": "main" } }]),
        "{room}"
    );
    assert_eq!(
        named(&v),
        vec!["d_heater_energy".to_owned(), kettle.clone()],
        "{v}"
    );
    assert_eq!(v["hidden_parts"], 0, "{v}");
}

/// A room given to two children who live here is no one's own; Mia's own
/// room beside it stays hers.
#[tokio::test]
async fn a_room_given_to_two_who_live_here_is_no_ones_own() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_kids", "room", "p_home");
    place(c, "p_mia", "room", "p_home");
    let mut mia = own_room("p_mia");
    mia.places.insert("p_kids".into(), Right::Control);
    person(c, "mia", mia).await;
    person(c, "lea", own_room("p_kids")).await;
    let m = lock(&c.model);
    assert_eq!(
        own_rooms(&m, "p_home"),
        [("p_mia".to_owned(), "u_mia".to_owned())].into()
    );
}

/// In a building, a flat's own rooms are given in its memberships' own
/// rights, never in a person's rights of the household or another flat's.
#[tokio::test]
async fn in_a_building_own_rooms_are_given_by_the_flats_memberships() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia", "room", "p_home");
    place(c, "p_bath", "room", "p_home");
    person(c, "amy", own_room("p_bath")).await;
    let mut m = lock(&c.model);
    assert_eq!(
        own_rooms(&m, "p_home"),
        [("p_bath".to_owned(), "u_amy".to_owned())].into(),
        "a household's own rights"
    );
    m.building.on = true;
    let given = |p: &str| crate::building::Membership::new(own_room(p), 0);
    m.building
        .members
        .insert(("p_home".into(), "u_mia".into()), given("p_mia"));
    m.building
        .members
        .insert(("p_flat2".into(), "u_lea".into()), given("p_bath"));
    assert_eq!(
        own_rooms(&m, "p_home"),
        [("p_mia".to_owned(), "u_mia".to_owned())].into()
    );
}

/// Without a price the rooms come the most energy first, and no room or
/// part of one has a cost.
#[tokio::test]
async fn without_a_price_rooms_come_by_energy_with_no_cost() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_a", "room", "p_home");
    let ids = plugs(c, &["a", "b"]);
    put(c, &ids[0], "p_a");
    put(c, &ids[1], "p_hall");
    let h0 = at("2026-05-10T11:00:00Z");
    let v = answer_as(
        c,
        &asker("u_amy", Rights::administrator()),
        vec![
            (counted(&ids[0], How::Meter, None), hours(&[(h0, 100.0)])),
            (counted(&ids[1], How::Meter, None), hours(&[(h0, 400.0)])),
        ],
        None,
    );
    assert_eq!(listed(&v), vec![Some("p_hall".into()), Some("p_a".into())], "{v}");
    for r in v["rooms"].as_array().unwrap() {
        assert!(r.get("cost").is_none(), "{r}");
        assert!(
            r["parts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("cost").is_none()),
            "{r}"
        );
    }
}

/// A floor that holds one room with one part has the room's figures: the
/// floor comes first, whatever their ids.
#[test]
fn on_a_tie_a_place_comes_before_the_places_inside_it() {
    let one = counted("d_one", How::Meter, None);
    let s = Snapshot {
        chains: [("d_one".to_owned(), vec!["p_a".to_owned(), "p_z".to_owned()])].into(),
        unnamed: Default::default(),
        rooms: true,
    };
    let v = json!({ "rooms": group(&s, [(&one, 10.0, 0.0)], false) });
    assert_eq!(listed(&v), vec![Some("p_z".into()), Some("p_a".into())], "{v}");
}

/// 501 rooms on a floor, a part each: 500 rows, the floor first, and the
/// floor names 500 parts and counts the one past them in `hidden_parts`.
#[test]
fn rooms_and_their_parts_stop_at_500() {
    let list: Vec<Counted> = (0..501)
        .map(|i| counted(&format!("d_{i:03}"), How::Meter, None))
        .collect();
    let s = Snapshot {
        chains: list
            .iter()
            .enumerate()
            .map(|(i, c)| (c.device.clone(), vec![format!("p_r{i:03}"), "p_floor".to_owned()]))
            .collect(),
        unnamed: Default::default(),
        rooms: true,
    };
    let v = group(&s, list.iter().map(|c| (c, 10.0, 0.0)), false);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), MAX_ROOMS);
    assert_eq!(rows[0]["place"], "p_floor");
    assert_eq!(rows[0]["parts"].as_array().unwrap().len(), MAX_PARTS);
    assert_eq!(rows[0]["hidden_parts"], 1);
    assert!(close(num(&rows[0], "measured_wh"), 5010.0));
    assert!(
        rows[1..]
            .iter()
            .all(|r| r["parent"] == "p_floor" && r["hidden_parts"] == 0)
    );
}

/// `GET /energy` with a meter of the whole home: a plug in Mia's own room
/// is in Leo's totals and rest as in Amy's, and not in his `parts`, which
/// count it in `hidden_parts`; asked for that plug alone, he sees it named.
#[tokio::test]
async fn a_part_in_someone_elses_room_is_in_the_totals_and_not_named() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia", "room", "p_home");
    let ids = plugs(c, &["mains", "game", "kettle"]);
    let [mains, game, kettle] = [0, 1, 2].map(|i| ids[i].clone());
    put(c, &game, "p_mia");
    put(c, &kettle, "p_hall");
    let amy = person(c, "amy", Rights::administrator()).await;
    person(c, "mia", own_room("p_mia")).await;
    let leo = person(
        c,
        "leo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (sa, sl) = (session(c, &amy), session(c, &leo));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{mains}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    count(c, &[("mains", 1000.0), ("game", 300.0), ("kettle", 200.0)]).await;
    let get = |s: String, q: String| {
        let c = c.clone();
        async move {
            let r = call(
                &c,
                As::Cookie(&s),
                None,
                "GET",
                &format!("/energy?{DAY}{q}"),
                None,
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            fits_the_contract(&r.json);
            r.json
        }
    };
    let a = get(sa.clone(), String::new()).await;
    let l = get(sl.clone(), String::new()).await;
    assert_eq!(named(&a), vec![game.clone(), kettle.clone()], "{a}");
    assert_eq!(a["hidden_parts"], 0, "{a}");
    assert_eq!(named(&l), vec![kettle.clone()], "{l}");
    assert_eq!(l["hidden_parts"], 1, "{l}");
    for k in [
        "measured_wh",
        "estimated_wh",
        "rest",
        "days",
        "hours",
        "grid",
        "home",
    ] {
        assert_eq!(l[k], a[k], "{k}: {l}");
    }
    assert!(close(num(&l["rest"], "wh"), 500.0), "{l}");
    let one = get(sl, format!("&device={game}")).await;
    assert_eq!(named(&one), vec![game.clone()], "{one}");
    assert_eq!(one["hidden_parts"], 0, "{one}");
}

/// Rooms over closed days that come from the day rollup's documents
/// (energy/days.rs): three closed days of a fridge in the kitchen (100 Wh an
/// hour) and a router in the hall drawing 10 W all the time (a constant
/// estimate, from 3 days ago): each room equals its parts, the router
/// estimated in the documents as in the hourly rows, and the answer from
/// the documents is the one from the hourly rows, even once an hour's row is
/// gone.
#[tokio::test]
async fn rooms_agree_with_their_parts_when_closed_days_come_from_documents() {
    let h = home().await;
    let c = &h.core;
    let amy = session(c, &person(c, "amy", Rights::administrator()).await);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(tariffs::fixed(0.25, "EUR", None)));
    place(c, "p_kitchen", "room", "p_home");
    place(c, "p_hall", "room", "p_home");
    let fridge = plugs(c, &["fridge"]).remove(0);
    c.module_devices(MODULE, vec![device("router", "router", &["onoff"])], false);
    let router = id_of(c, "router");
    put(c, &fridge, "p_kitchen");
    put(c, &router, "p_hall");
    let r = call(
        c,
        As::Cookie(&amy),
        None,
        "PATCH",
        &format!("/devices/{router}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 10, "constant": true } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let now = homesm_base::time::now_ms();
    let (tz, value) = {
        let mut m = lock(&c.model);
        let tz = m.tz_of("p_home").clone();
        m.devices.get_mut(&router).unwrap().added = now - 3 * homesm_base::time::DAY;
        let v = m
            .value_id(&(
                fridge.clone(),
                "main".into(),
                "energy_meter".into(),
                "imported".into(),
            ))
            .0;
        (tz, v)
    };
    let today = tz.local_day(now);
    let (from, to) = (tz.at_day_time(today - 3, 0), tz.at_day_time(today, 0));
    let rows: Vec<i64> = (0..).map(|k| from + k * HOUR).take_while(|t| *t < to).collect();
    let first = rows[5];
    c.db.call(move |dbs| {
        for start in rows {
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, sum, last, n, flags) VALUES (?2 / 86400000, ?1, ?2, 100.0, 100.0, 1, 0)",
                    rusqlite::params![value, start],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let q = format!(
        "/energy?from={}&to={}&include=rooms",
        homesm_base::time::format_rfc3339(from),
        homesm_base::time::format_rfc3339(to)
    );
    let read = async || {
        let r = call(c, As::Cookie(&amy), None, "GET", &q, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        fits_the_contract(&r.json);
        r.json
    };
    let by_rows = read().await;
    let documents = |c: &Arc<Core>| {
        let c = c.clone();
        async move {
            c.db.call(|dbs| {
                dbs.stats
                    .query_row("SELECT count(*) FROM energy_day WHERE home = 'p_home'", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(documents(c).await, 0);
    crate::energy::days::roll_at(c, now).await;
    assert_eq!(documents(c).await, 3, "the three closed days");
    let by_docs = read().await;
    // A closed day's hour gone from the hourly rows: the documents still count it.
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "DELETE FROM stat_hour WHERE value_id = ?1 AND start = ?2",
                rusqlite::params![value, first],
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let gone = read().await;
    let hours = ((to - from) / HOUR) as f64;
    // The router: 10 W since it was added, 3 days ago, within the period.
    let router_wh = 10.0 * ((to - (now - 3 * homesm_base::time::DAY)) as f64 / HOUR as f64);
    for v in [&by_rows, &by_docs, &gone] {
        assert!(close(num(v, "measured_wh"), 100.0 * hours), "{v}");
        assert!(
            (num(v, "estimated_wh") - router_wh).abs() < 0.1,
            "the router estimated: {v}"
        );
        let kitchen = row(v, Some("p_kitchen")).expect("the kitchen");
        let hall = row(v, Some("p_hall")).expect("the hall");
        assert!(close(num(kitchen, "measured_wh"), 100.0 * hours), "{kitchen}");
        assert!(close(num(kitchen, "estimated_wh"), 0.0), "{kitchen}");
        assert!((num(hall, "estimated_wh") - router_wh).abs() < 0.1, "{hall}");
        assert!(close(num(hall, "measured_wh"), 0.0), "{hall}");
        // Each room's figures are its parts', and the parts' the answer's.
        for (room, device) in [(kitchen, &fridge), (hall, &router)] {
            let part = v["parts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["device"] == device.as_str())
                .unwrap();
            assert!(
                close(
                    num(room, "measured_wh") + num(room, "estimated_wh"),
                    num(part, "wh")
                ),
                "{v}"
            );
            assert!(close(num(room, "cost"), num(part, "cost")), "{v}");
            assert_eq!(part["estimated"], json!(device == &router), "{part}");
        }
        assert!(close(num(v, "energy_cost"), num(&by_rows, "energy_cost")), "{v}");
        // Day by day too: the router estimated in each closed day's document.
        let (measured, estimated) = v["days"]
            .as_array()
            .unwrap()
            .iter()
            .fold((0.0, 0.0), |(a, b), d| {
                (a + num(d, "measured_wh"), b + num(d, "estimated_wh"))
            });
        assert!((measured - 100.0 * hours).abs() < 0.5, "the days' measured: {v}");
        assert!((estimated - router_wh).abs() < 0.5, "the days' estimated: {v}");
    }
}

/// (Review B.7) The CSV has rows only for the parts named to the person: a
/// part in a child's own room is in no row of a sibling's file.
#[tokio::test]
async fn the_csv_names_only_the_parts_named_to_the_person() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia", "room", "p_home");
    let ids = plugs(c, &["lamp", "towels"]);
    put(c, &ids[0], "p_mia");
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let _mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    crate::groups::settle(c).await.unwrap();
    count(c, &[("lamp", 100.0), ("towels", 50.0)]).await;
    let r = call(
        c,
        As::Cookie(&session(c, &leo)),
        None,
        "GET",
        "/energy/export?from=2026-10-13T00:00:00Z&to=2026-10-14T00:00:00Z",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let text = r.text.clone();
    assert!(text.contains(&ids[1]), "{text}");
    assert!(!text.contains(&ids[0]), "the lamp in Mia's room: {text}");
}

/// (Review nit 8) A room takes a part in the hours it counts at the top: a
/// plug replaced mid-morning was inside its circuit for all its hours, so
/// the room holds the circuit's energy once, never the old plug's beside it.
#[tokio::test]
async fn a_room_takes_a_part_in_the_hours_it_counts_at_the_top() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_kitchen", "room", "p_home");
    let ids = plugs(c, &["circ", "old", "new"]);
    let [circ, old, new] = [0, 1, 2].map(|i| ids[i].clone());
    for d in &ids {
        put(c, d, "p_kitchen");
    }
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    if let Some(d) = lock(&c.model).devices.get_mut(&old) {
        d.parts.entry("main".into()).or_default().energy = Some(crate::energy::roles::PartEnergy {
            parent: Some(crate::energy::roles::PartRef::new(&circ, "main")),
            ..Default::default()
        });
    }
    let reading = |id: &str, v: f64, t: &str| {
        Reading::new(id, "main", "energy_meter", "imported", Data::Number(v))
            .at(at(t))
            .quality(Quality::Fresh)
    };
    c.module_readings(
        MODULE,
        vec![
            reading("circ", 1000.0, "2026-10-13T08:30:00Z"),
            reading("circ", 1600.0, "2026-10-13T11:30:00Z"),
            reading("old", 1000.0, "2026-10-13T08:30:00Z"),
            reading("old", 1100.0, "2026-10-13T09:30:00Z"),
            reading("new", 1000.0, "2026-10-13T09:30:00Z"),
            reading("new", 1100.0, "2026-10-13T11:30:00Z"),
        ],
    );
    c.flush(true).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/energy/roles/replace",
        Some(json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": "2026-10-13T09:30:00Z" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let v = rooms_of(c, &sa).await;
    let room = row(&v, Some("p_kitchen")).unwrap();
    assert!(close(num(room, "measured_wh"), num(&v, "measured_wh")), "{v}");
}

/// A helper with a room of its own (the hall) counting a heater in Mia's
/// room: its parts are the hall's, but since it names the heater it counts,
/// her brother Leo gets it unnamed; Mia gets it named.
#[tokio::test]
async fn a_helper_in_a_room_of_its_own_counting_a_device_in_a_childs_room_is_named_to_her_alone() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia", "room", "p_home");
    let ids = plugs(c, &["heater", "helper"]);
    let (heater, helper) = (ids[0].clone(), ids[1].clone());
    put(c, &heater, "p_mia");
    put(c, &helper, "p_hall");
    let mia = person(c, "mia", own_room("p_mia")).await;
    let h0 = at("2026-05-10T11:00:00Z");
    let parts = || {
        vec![(
            counted(&helper, How::Meter, Some((&heater, "main"))),
            hours(&[(h0, 500.0)]),
        )]
    };
    let price = || Some((0.3, "EUR".to_owned()));
    let leo = answer_as(
        c,
        &asker(
            "u_leo",
            Rights {
                home: Right::Control,
                ..Rights::default()
            },
        ),
        parts(),
        price(),
    );
    let hall = row(&leo, Some("p_hall")).unwrap();
    assert!(close(num(hall, "measured_wh"), 500.0), "its own room's: {hall}");
    assert_eq!(
        (named(hall).len(), &hall["hidden_parts"]),
        (0, &json!(1)),
        "{hall}"
    );
    assert!(named(&leo).is_empty(), "{leo}");
    assert_eq!(leo["hidden_parts"], 1, "{leo}");
    let v = answer_as(c, &asker(&mia, own_room("p_mia")), parts(), price());
    assert_eq!(named(&v), vec![helper.clone()], "{v}");
    assert_eq!(v["hidden_parts"], 0, "{v}");
}
