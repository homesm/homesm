//! A notification with a still picture: the `notify` step's `picture`, the
//! check that it names a camera that takes pictures, and the camera part
//! the engine hands the core with the notification.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_rules::{Output, ProblemCode, instantiate};
use serde_json::{Value, json};

/// The front door as a doorbell with a camera that takes pictures, a
/// camera without that feature, and the porch light.
fn camera_home(w: &mut World) {
    w.home.add(
        "d_front_door",
        "Front door",
        "doorbell",
        "p_hall",
        vec![with_feature(cap("camera", &["person", "motion"]), "snapshot")],
    );
    w.home
        .devices
        .get_mut("d_front_door")
        .unwrap()
        .parts
        .push(homesm_rules::PartInfo {
            id: "doorbell".into(),
            kind: Some("doorbell".into()),
            capabilities: vec![cap("button", &[])],
        });
    w.home.add(
        "d_old_camera",
        "Old camera",
        "camera",
        "p_garden",
        vec![cap("camera", &["motion"])],
    );
    w.home.add(
        "d_porch_light",
        "Porch light",
        "light",
        "p_garden",
        vec![cap("onoff", &["on"])],
    );
}

fn rule(when: Value, picture: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": "r", "name": "R", "enabled": true, "when": when, "then": [
        { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Someone is there." }], "picture": picture }
    ] })
}

fn person_seen(device: &str) -> Value {
    json!([{ "id": "seen", "kind": "value_changes",
        "value": { "device": device, "part": "main", "capability": "camera", "value": "motion" }, "to": { "bool": true } }])
}

fn picture_of(o: &Output) -> Option<(String, String)> {
    match o {
        Output::Notify { picture, .. } => picture.clone(),
        _ => panic!("not a notification: {o:?}"),
    }
}

#[test]
fn the_example_sends_its_notification_with_the_cameras_picture() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    camera_home(&mut w);
    let doc = w.put(example("someone-at-the-door.rule.json"));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    // Someone rings: the part that fired is the doorbell, the picture the camera's.
    w.event("d_front_door", "doorbell", "button", "pressed", &[]);
    let n = w.notifications();
    assert_eq!(n.len(), 1);
    assert_eq!(picture_of(&n[0]), Some(("d_front_door".into(), "main".into())));
    let t = w.last_trace("someone_at_the_door");
    let note = t.steps[0].note.clone().unwrap_or_default();
    assert!(note.ends_with("with a picture from d_front_door main"), "{note}");
}

#[test]
fn the_part_that_fired_can_be_the_camera() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    camera_home(&mut w);
    w.put(rule(person_seen("d_front_door"), json!({ "trigger": "part" })));
    w.preset("d_front_door", "main", "camera", "motion", Data::Bool(false));
    w.change("d_front_door", "main", "camera", "motion", Data::Bool(true));
    let n = w.notifications();
    assert_eq!(picture_of(&n[0]), Some(("d_front_door".into(), "main".into())));
    // Without a picture the notification is as before.
    let mut w = World::new("2026-11-07T12:00:00Z");
    camera_home(&mut w);
    let mut r = rule(person_seen("d_front_door"), Value::Null);
    r["then"][0].as_object_mut().unwrap().remove("picture");
    w.put(r);
    w.preset("d_front_door", "main", "camera", "motion", Data::Bool(false));
    w.change("d_front_door", "main", "camera", "motion", Data::Bool(true));
    assert_eq!(picture_of(&w.notifications()[0]), None);
}

#[test]
fn a_picture_comes_from_a_camera_that_takes_pictures() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    camera_home(&mut w);
    let at = "/then/0/picture";
    // A camera without the feature snapshot.
    let p = w.refused(rule(
        person_seen("d_old_camera"),
        json!({ "device": "d_old_camera", "part": "main" }),
    ));
    assert!(has(&p, at, ProblemCode::WrongType), "{p:#?}");
    // A part that is no camera, named or as the part that fired.
    let p = w.refused(rule(
        person_seen("d_front_door"),
        json!({ "device": "d_porch_light", "part": "main" }),
    ));
    assert!(has(&p, at, ProblemCode::WrongType), "{p:#?}");
    let lamp = json!([{ "id": "on", "kind": "value_changes",
        "value": { "device": "d_porch_light", "part": "main", "capability": "onoff", "value": "on" } }]);
    let p = w.refused(rule(lamp, json!({ "trigger": "part" })));
    assert!(has(&p, at, ProblemCode::WrongType), "{p:#?}");
    // A device that is not there.
    let p = w.refused(rule(
        person_seen("d_front_door"),
        json!({ "device": "d_gone", "part": "main" }),
    ));
    assert!(p.iter().any(|x| x.at.starts_with(at)), "{p:#?}");
    // A group is no camera: refused as it is read.
    let p = w.refused(rule(
        person_seen("d_front_door"),
        json!({ "place": "p_hall", "kind": "doorbell" }),
    ));
    assert!(has(&p, at, ProblemCode::Shape), "{p:#?}");
}

#[test]
fn a_recipe_asks_which_camera() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    camera_home(&mut w);
    let recipe = json!({
        "format": 1, "type": "recipe", "id": "door_picture", "name": "A picture of the door",
        "blanks": [
            { "id": "camera", "title": "Which camera", "type": "part", "capability": "camera" }
        ],
        "rule": rule(person_seen("d_front_door"), json!({ "blank": "camera" }))
    });
    let recipe = w.put(recipe);
    let made = instantiate(
        &recipe,
        &json!({ "camera": { "device": "d_front_door", "part": "main" } }),
        "door_picture",
        "A picture of the door",
    )
    .unwrap();
    assert_eq!(
        made["then"][0]["picture"],
        json!({ "device": "d_front_door", "part": "main" })
    );
    w.put(made);
    // A blank for a lamp cannot stand for the camera.
    let mut bad = recipe_json_with("onoff");
    bad["id"] = json!("bad");
    let p = w.refused(bad);
    assert!(has(&p, "/rule/then/0/picture", ProblemCode::WrongType), "{p:#?}");
}

fn recipe_json_with(capability: &str) -> Value {
    json!({
        "format": 1, "type": "recipe", "id": "door_picture", "name": "A picture of the door",
        "blanks": [
            { "id": "camera", "title": "Which camera", "type": "part", "capability": capability }
        ],
        "rule": rule(person_seen("d_front_door"), json!({ "blank": "camera" }))
    })
}
