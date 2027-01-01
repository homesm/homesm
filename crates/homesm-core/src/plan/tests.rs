//! A floor's plan: what is taken, who may read and change it, and that it
//! goes with its floor.

use axum::http::StatusCode;
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

fn a_plan() -> Json {
    json!({
        "v": 1,
        "rooms": [{ "place": "p_hall", "points": [[0, 0], [400, 0], [400, 300], [0, 300]] }],
        "walls": [{ "id": "w_1", "points": [[0, 0], [400, 0], [400, 300]], "thick": 25 }],
        "openings": [
            { "id": "o_1", "kind": "door", "wall": "w_1", "seg": 0, "at": 0.5, "width": 90, "flip": 1, "style": "sliding", "device": "d_door" },
            { "id": "o_2", "kind": "window", "wall": "w_1", "seg": 1, "at": 0.5, "width": 120, "cover": "shutter", "device": "d_blind", "part": "cover" }
        ],
        "items": [{ "device": "d_lamp", "x": 200, "y": 150, "glow": 300 }, { "device": "d_radar", "x": 200, "y": 290, "facing": 180 }],
        "furniture": [
            { "id": "f_1", "kind": "bed", "x": 200, "y": 150, "w": 160, "h": 200, "rot": 90 },
            { "id": "f_2", "kind": "skylight", "x": 100, "y": 100, "w": 80, "h": 100, "device": "d_sky" }
        ],
        "labels": [{ "id": "l_1", "text": "Stairs up", "x": 50, "y": 50, "size": 20 }],
        "voids": [{ "id": "v_1", "points": [[300, 200], [400, 200], [400, 300], [300, 300]] }],
        "north": 30
    })
}

fn plan_of(v: Json) -> Plan {
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_plan_within_its_limits() {
    assert_eq!(check(&plan_of(a_plan())), Ok(()));
    let mut p = plan_of(a_plan());
    p.v = 2;
    assert_eq!(check(&p).unwrap_err().0, "/v");
    let mut p = plan_of(a_plan());
    p.rooms[0].points.truncate(2);
    assert_eq!(check(&p).unwrap_err().0, "/rooms/0/points");
    let mut p = plan_of(a_plan());
    p.rooms.push(p.rooms[0].clone());
    assert_eq!(check(&p).unwrap_err().0, "/rooms/1/place");
    let mut p = plan_of(a_plan());
    p.walls[0].points[1] = [REACH * 2.0, 0.0];
    assert_eq!(check(&p).unwrap_err().0, "/walls/0/points/1");
    let mut p = plan_of(a_plan());
    p.walls[0].thick = 0.0;
    assert_eq!(check(&p).unwrap_err().0, "/walls/0/thick");
    // A door is in a wall of the plan, on one of its segments, within it.
    let mut p = plan_of(a_plan());
    p.openings[0].wall = "w_gone".into();
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/wall");
    let mut p = plan_of(a_plan());
    p.openings[0].seg = 2;
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/seg");
    let mut p = plan_of(a_plan());
    p.openings[0].at = 1.5;
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/at");
    let mut p = plan_of(a_plan());
    p.openings[0].flip = Some(4);
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/flip");
    let mut p = plan_of(a_plan());
    p.items.push(p.items[0].clone());
    assert_eq!(check(&p).unwrap_err().0, "/items/2/device");
    let mut p = plan_of(a_plan());
    p.items[0].glow = Some(5000.0);
    assert_eq!(check(&p).unwrap_err().0, "/items/0/glow");
    let mut p = plan_of(a_plan());
    p.items[1].facing = Some(400.0);
    assert_eq!(check(&p).unwrap_err().0, "/items/1/facing");
    // Rounded corners: one each; a door's way of opening and a window's covering are their own.
    let mut p = plan_of(a_plan());
    p.rooms[0].round = Some(vec![0.0, 50.0]);
    assert_eq!(check(&p).unwrap_err().0, "/rooms/0/round");
    let mut p = plan_of(a_plan());
    p.walls[0].round = Some(vec![0.0, 40.0, 0.0]);
    assert_eq!(check(&p), Ok(()));
    let mut p = plan_of(a_plan());
    p.openings[1].style = Some(Style::Roller);
    assert_eq!(check(&p).unwrap_err().0, "/openings/1/style");
    let mut p = plan_of(a_plan());
    p.openings[0].cover = Some(Cover::Curtain);
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/cover");
    let mut p = plan_of(a_plan());
    p.openings[0].device = None;
    p.openings[0].part = Some("contact".into());
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/part");
    // Furniture of a known kind, of a size within reason, turned within a turn.
    let mut p = plan_of(a_plan());
    p.furniture[0].w = 0.0;
    assert_eq!(check(&p).unwrap_err().0, "/furniture/0/w");
    let mut p = plan_of(a_plan());
    p.furniture[0].rot = 720.0;
    assert_eq!(check(&p).unwrap_err().0, "/furniture/0/rot");
    let mut v = a_plan();
    v["furniture"][0]["kind"] = json!("piano");
    assert!(serde_json::from_value::<Plan>(v).is_err());
    // A door has a lock, a window none; a passage follows nothing; only a skylight has a device.
    let mut p = plan_of(a_plan());
    p.openings[1].lock = Some("d_lock".into());
    assert_eq!(check(&p).unwrap_err().0, "/openings/1/lock");
    let mut p = plan_of(a_plan());
    p.openings[0].lock = Some("d_lock".into());
    p.openings[0].style = Some(Style::Passage);
    assert_eq!(check(&p).unwrap_err().0, "/openings/0/style");
    let mut p = plan_of(a_plan());
    p.furniture[0].device = Some("d_bed".into());
    assert_eq!(check(&p).unwrap_err().0, "/furniture/0/device");
    // Labels say something, briefly; hatched areas are shapes; north is a turn.
    let mut p = plan_of(a_plan());
    p.labels[0].text = "  ".into();
    assert_eq!(check(&p).unwrap_err().0, "/labels/0/text");
    let mut p = plan_of(a_plan());
    p.voids[0].points.truncate(2);
    assert_eq!(check(&p).unwrap_err().0, "/voids/0/points");
    let mut p = plan_of(a_plan());
    p.north = Some(400.0);
    assert_eq!(check(&p).unwrap_err().0, "/north");
    // Nothing the contract does not name.
    let mut v = a_plan();
    v["rooms"][0]["colour"] = json!("red");
    assert!(serde_json::from_value::<Plan>(v).is_err());
}

#[tokio::test]
async fn a_floor_is_drawn_read_by_its_people_and_goes_with_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(
        c,
        "bob",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let (sa, sb) = (session(c, &amy), session(c, &bob));
    // Not drawn yet: an empty plan.
    let r = call(c, As::Cookie(&sb), None, "GET", "/places/p_home/plan", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json, empty());
    // Bob sees the home and may not change its plan; Amy may.
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PUT",
        "/places/p_home/plan",
        Some(a_plan()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/places/p_home/plan",
        Some(a_plan()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(c, As::Cookie(&sb), None, "GET", "/places/p_home/plan", None, &[]).await;
    assert_eq!(plan_of(r.json), plan_of(a_plan()));
    // A room has no plan; a plan out of its limits is refused, where it is wrong.
    let r = call(c, As::Cookie(&sa), None, "GET", "/places/p_hall/plan", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut bad = a_plan();
    bad["openings"][0]["seg"] = json!(5);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/places/p_home/plan",
        Some(bad),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json["error"]["field"], "/openings/0/seg", "{}", r.json);
    // Someone who may not see the home sees no plan of it.
    let eve = person(c, "eve", Rights::default()).await;
    let se = session(c, &eve);
    let r = call(c, As::Cookie(&se), None, "GET", "/places/p_home/plan", None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Removed, the floor is not drawn again.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        "/places/p_home/plan",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = call(c, As::Cookie(&sa), None, "GET", "/places/p_home/plan", None, &[]).await;
    assert_eq!(r.json, empty());
    // A floor's plan goes with the floor.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/places",
        Some(json!({ "name": "Upstairs", "type": "floor", "parent": "p_home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let fl = r.json["id"].as_str().unwrap().to_owned();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        &format!("/places/{fl}/plan"),
        Some(a_plan()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        &format!("/places/{fl}"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let fl2 = fl.clone();
    let left: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT COUNT(*) FROM floor_plan WHERE place = ?1",
                    params![fl2],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(left, 0);
}
