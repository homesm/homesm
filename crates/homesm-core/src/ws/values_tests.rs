//! Who is sent which readings: the state of the topics `values:…` and their
//! changes, for an administrator, a person of one room, a guest of one
//! device, and a flat the common areas share a part with.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};

use super::*;
use crate::api::tests::{home, person};
use crate::model::Rights;

/// A plug with two parts, in `place`.
fn plug(c: &Arc<Core>, id: &str, place: Option<&str>) -> String {
    c.module_devices(
        "sim",
        vec![
            proto::Device::new(
                id,
                vec![Identifier::new("mac", id)],
                Availability::Online,
                vec![
                    Part::new("left", vec![PartCapability::new("onoff")]),
                    Part::new("right", vec![PartCapability::new("onoff")]),
                ],
            )
            .kind("plug"),
        ],
        false,
    );
    let mut m = lock(&c.model);
    let did = m.device_id_for("sim", id).cloned().unwrap();
    m.devices.get_mut(&did).unwrap().place = place.map(str::to_owned);
    did
}

fn turned(id: &str, part: &str, on: bool) -> proto::Reading {
    proto::Reading::new(id, part, "onoff", "on", Data::Bool(on)).at(1_700_000_000_000)
}

/// `person` in `home`, with the rights they have there.
fn principal(c: &Arc<Core>, person: &str, home: &str, rights: Rights) -> Principal {
    Principal {
        person: person.into(),
        read_all: rights.is_admin(),
        rights,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: home.into(),
        installation: Right::None,
        building: lock(&c.model).building.on,
    }
}

fn state_of(c: &Arc<Core>, p: &Principal, topic: &str) -> Json {
    serde_json::from_str(&state(c, p, topic).unwrap().text()).unwrap()
}

/// The devices and parts of a list of readings, in its order.
fn whose(list: &Json) -> Vec<(String, String)> {
    let s = |r: &Json, k: &str| r[k].as_str().unwrap().to_owned();
    list.as_array()
        .unwrap()
        .iter()
        .map(|r| (s(r, "device"), s(r, "part")))
        .collect()
}

/// Three plugs, in the hall, in the home itself and in no place, each part
/// on; and an administrator, a person of the hall and a guest of the plug
/// in the home.
async fn three(h: &crate::api::tests::Home) -> ([String; 3], [Principal; 3]) {
    let c = &h.core;
    let ids = [
        plug(c, "hall", Some("p_hall")),
        plug(c, "home", Some("p_home")),
        plug(c, "none", None),
    ];
    c.module_readings(
        "sim",
        ["none", "home", "hall"]
            .iter()
            .flat_map(|d| [turned(d, "right", true), turned(d, "left", true)])
            .collect(),
    );
    let hall = Rights {
        places: BTreeMap::from([("p_hall".to_owned(), Right::Control)]),
        ..Rights::default()
    };
    let guest = Rights {
        devices: BTreeMap::from([(ids[1].clone(), Right::See)]),
        ..Rights::default()
    };
    let mut who = Vec::new();
    for (name, rights) in [("amy", Rights::administrator()), ("ben", hall), ("guest", guest)] {
        let id = person(c, name, rights.clone()).await;
        who.push(principal(c, &id, "p_home", rights));
    }
    (ids, who.try_into().map_err(|_| ()).unwrap())
}

/// A place's readings are those of its devices the person sees, sorted by
/// device and part, as the whole home's are.
#[tokio::test]
async fn a_places_readings_are_those_its_person_sees() {
    let h = home().await;
    let c = &h.core;
    let ([hall, home, none], [amy, ben, guest]) = three(&h).await;
    let of = |ids: &[&String]| {
        let mut out: Vec<(String, String)> = ids
            .iter()
            .flat_map(|d| ["left", "right"].map(|p| ((*d).clone(), p.to_owned())))
            .collect();
        out.sort();
        out
    };
    assert_eq!(whose(&state_of(c, &amy, "values:p_home")), of(&[&hall, &home]));
    assert_eq!(whose(&state_of(c, &amy, "values:p_hall")), of(&[&hall]));
    assert_eq!(
        whose(&state_of(c, &amy, "values:all")),
        of(&[&hall, &home, &none])
    );
    assert_eq!(whose(&state_of(c, &ben, "values:p_home")), of(&[&hall]));
    assert_eq!(whose(&state_of(c, &guest, "values:p_home")), of(&[&home]));
    assert_eq!(whose(&state_of(c, &guest, "values:p_hall")), of(&[]));
    assert_eq!(
        whose(&state_of(c, &guest, &format!("values:{home}"))),
        of(&[&home])
    );
    for topic in ["values:all".to_owned(), format!("values:{hall}")] {
        assert!(state(c, &guest, &topic).is_err(), "{topic}");
    }
}

/// What `p` is sent of every event that waits, holding `topics`.
fn sent(c: &Arc<Core>, p: &Principal, topics: &[&str], events: &[Arc<Event>]) -> Vec<Json> {
    let held: BTreeSet<String> = topics.iter().map(|t| (*t).to_owned()).collect();
    events
        .iter()
        .filter_map(|ev| route(c, p, &held, ev))
        .map(|t| serde_json::from_str(&t).unwrap())
        .collect()
}

fn waiting(rx: &mut crate::events::Shown) -> Vec<Arc<Event>> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

/// A change goes under the closest topic held, to those who see the device
/// alone: an administrator, a person of its room, a guest of the device.
#[tokio::test]
async fn a_change_goes_to_those_who_see_the_device() {
    let h = home().await;
    let c = &h.core;
    let ([hall, home, _], [amy, ben, guest]) = three(&h).await;
    let mut rx = c.bus.subscribe_shown();
    c.module_readings(
        "sim",
        vec![turned("hall", "left", false), turned("home", "right", false)],
    );
    let events = waiting(&mut rx);
    let got = |p: &Principal, topics: &[&str]| -> Vec<(String, String, String)> {
        sent(c, p, topics, &events)
            .iter()
            .flat_map(|f| {
                assert_eq!(f["type"], "changed");
                let topic = f["topic"].as_str().unwrap().to_owned();
                whose(&f["data"])
                    .into_iter()
                    .map(move |(d, p)| (topic.clone(), d, p))
            })
            .collect()
    };
    let one = |topic: &str, d: &str, part: &str| (topic.to_owned(), d.to_owned(), part.to_owned());
    let direct = format!("values:{hall}");
    let mut all = got(&amy, &["values:all", "values:p_hall"]);
    all.sort();
    let mut expected = vec![
        one("values:all", &home, "right"),
        one("values:p_hall", &hall, "left"),
    ];
    expected.sort();
    assert_eq!(all, expected);
    assert_eq!(
        got(&ben, &["values:p_home", "values:p_hall", &direct]),
        [one(&direct, &hall, "left")]
    );
    assert_eq!(
        got(&ben, &["values:p_home"]),
        [one("values:p_home", &hall, "left")]
    );
    assert_eq!(
        got(&guest, &["values:p_home"]),
        [one("values:p_home", &home, "right")]
    );
    assert_eq!(got(&guest, &["values:p_hall", "devices"]), []);
    assert_eq!(got(&amy, &["devices", "places"]), []);
}

/// The text a reading goes out as: every kind of value, no value while it
/// is unknown or unavailable, the same in a state, an answer and a change.
#[tokio::test]
async fn a_readings_text_is_the_same_everywhere() {
    let h = home().await;
    let c = &h.core;
    let id = plug(c, "quo\"te", Some("p_hall"));
    let key = |v: &str| (id.clone(), "left".to_owned(), "onoff".to_owned(), v.to_owned());
    let at = 1_700_000_000_123;
    let st = |data, quality| crate::model::ValueState {
        data,
        quality,
        at,
        since: at,
    };
    let color = homesm_base::Color {
        xy: Some([0.3127, 0.329]),
        hs: None,
        rgb: None,
    };
    let q = homesm_base::Quality::Fresh;
    let values = [
        ("a", st(Data::Bool(true), q), r#","data":true"#),
        ("b", st(Data::Number(21.0), q), r#","data":21.0"#),
        (
            "c",
            st(Data::Number(0.1), homesm_base::Quality::Stale),
            r#","data":0.1"#,
        ),
        (
            "d",
            st(Data::Text("a \"b\"\n".into()), q),
            r#","data":"a \"b\"\n""#,
        ),
        ("e", st(Data::Color(color), q), r#","data":{"xy":[0.3127,0.329]}"#),
        ("f", st(Data::Null, q), ""),
        ("g", st(Data::Bool(true), homesm_base::Quality::Unavailable), ""),
        ("h", st(Data::Bool(true), homesm_base::Quality::Unknown), ""),
    ];
    let mut texts = Vec::new();
    let mut rx = c.bus.subscribe_shown();
    {
        let mut m = lock(&c.model);
        let mut changed = crate::readings::Changed::new(&c.bus, &m);
        for (v, st, data) in values {
            texts.push(format!(
                r#"{{"device":"{id}","part":"left","capability":"onoff","value":"{v}","at":"2023-11-14T22:13:20.123Z","quality":"{}"{data}}}"#,
                st.quality.as_str()
            ));
            changed.add(&key(v).into(), &st, false);
            m.values.insert(key(v).into(), st);
        }
        let topics = changed.topics(&m);
        changed.send(&c.bus, topics);
    }
    let list = format!("[{}]", texts.join(","));
    let id = person(c, "amy", Rights::administrator()).await;
    let amy = principal(c, &id, "p_home", Rights::administrator());
    assert_eq!(state(c, &amy, "values:all").unwrap().text(), list);
    let held = BTreeSet::from(["values:p_home".to_owned()]);
    let frames: Vec<String> = waiting(&mut rx)
        .iter()
        .filter_map(|ev| route(c, &amy, &held, ev))
        .collect();
    assert_eq!(
        frames,
        [format!(
            r#"{{"type":"changed","topic":"values:p_home","data":{list}}}"#
        )]
    );
}

/// Of a device the common areas share a part of, a flat is sent that part:
/// in the state of its topic, the whole home's and in every change.
#[tokio::test]
async fn a_flat_is_sent_the_shared_part_alone() {
    let h = home().await;
    let c = &h.core;
    let ([_, door, _], _) = three(&h).await;
    {
        let mut m = lock(&c.model);
        m.building.on = true;
        m.building.grants.insert(
            "g_1".into(),
            crate::building::Grant {
                id: "g_1".into(),
                home: "p_home".into(),
                to: "p_flat".into(),
                place: None,
                device: Some(door.clone()),
                parts: vec!["right".into()],
                right: Right::See,
                protected: false,
                history: false,
                added: 0,
            },
        );
    }
    let rita = principal(c, "u_rita", "p_flat", Rights::administrator());
    let direct = format!("values:{door}");
    let right = [(door.clone(), "right".to_owned())];
    assert_eq!(whose(&state_of(c, &rita, "values:all")), right);
    assert_eq!(whose(&state_of(c, &rita, &direct)), right);
    let mut rx = c.bus.subscribe_shown();
    c.module_readings(
        "sim",
        vec![turned("home", "left", false), turned("home", "right", false)],
    );
    c.module_readings("sim", vec![turned("home", "left", true)]);
    let events = waiting(&mut rx);
    for topic in ["values:all", &direct] {
        let frames = sent(c, &rita, &[topic], &events);
        assert_eq!(
            frames.len(),
            1,
            "nothing of the part that is not shared: {frames:?}"
        );
        assert_eq!(frames[0]["topic"], topic);
        assert_eq!(whose(&frames[0]["data"]), right);
    }
    // The device itself, as the state of `devices` and `GET /devices` show it.
    let devices: Json = serde_json::from_str(&state(c, &rita, "devices").unwrap().text()).unwrap();
    assert_eq!(devices[0]["shared"]["parts"], json!(["right"]), "{devices}");
    assert!(devices[0].get("place").is_none(), "{devices}");
    let parts: Vec<&str> = devices[0]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(parts, ["right"], "{devices}");
}

/// With no connection open a change is not written, and the event still
/// names its device; a radar's positions make no event at all.
#[tokio::test]
async fn readings_are_written_only_for_a_connection() {
    let h = home().await;
    let c = &h.core;
    let ([hall, ..], _) = three(&h).await;
    let mut rx = c.bus.subscribe();
    let mut read = |c: &Arc<Core>, on| {
        c.module_readings("sim", vec![turned("hall", "left", on)]);
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let Topic::Values { device, readings, .. } = &ev.topic {
                out.push((device.clone(), readings.len()));
            }
        }
        out
    };
    assert_eq!(read(c, false), [(hall.clone(), 0)]);
    let open = c.bus.subscribe_shown();
    assert_eq!(read(c, true), [(hall.clone(), 1)]);
    drop(open);
    assert_eq!(read(c, false), [(hall, 0)]);
}

/// A change a command brought says that it goes at once; one a device told
/// of by itself does not.
#[tokio::test]
async fn what_a_command_brought_goes_at_once() {
    let h = home().await;
    let c = &h.core;
    let _ = three(&h).await;
    let mut rx = c.bus.subscribe_shown();
    let at_once = |rx: &mut crate::events::Shown| -> Vec<bool> {
        waiting(rx)
            .iter()
            .filter_map(|ev| match &ev.topic {
                Topic::Values { readings, .. } => Some(readings.at_once),
                _ => None,
            })
            .collect()
    };
    c.module_readings("sim", vec![turned("hall", "left", false)]);
    assert_eq!(at_once(&mut rx), [false]);
    let cause = homesm_base::Cause {
        by: homesm_base::CauseBy::Person,
        id: Some("u_amy".into()),
        parent: None,
    };
    c.module_readings("sim", vec![turned("hall", "left", true).cause(cause)]);
    assert_eq!(at_once(&mut rx), [true]);
}

fn at(from: tokio::time::Instant, ms: u64) -> tokio::time::Instant {
    from + std::time::Duration::from_millis(ms)
}

/// The first readings after a pause go at once; those of the next moment
/// wait until it is over and go as one frame a topic, in their order.
#[test]
fn readings_of_one_moment_go_as_one_frame() {
    let t0 = tokio::time::Instant::now();
    let mut j = Joined::default();
    j.add("values:all", "1", 1);
    assert!(j.goes(t0));
    let text = |f: Vec<crate::chat::live::Text>| f.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    assert_eq!(
        text(j.take(t0)),
        [r#"{"type":"changed","topic":"values:all","data":[1]}"#]
    );
    assert_eq!(j.due(), None, "nothing waits, no timer");
    j.add("values:all", "2,3", 2);
    j.add("values:d_x", "4", 1);
    j.add("values:all", "5", 1);
    assert!(!j.goes(at(t0, 99)));
    assert_eq!(j.due(), Some(t0 + JOIN));
    assert!(j.goes(at(t0, 100)));
    assert!(j.fits(496) && !j.fits(497), "at most 500 in all");
    assert_eq!(
        text(j.take(at(t0, 100))),
        [
            r#"{"type":"changed","topic":"values:all","data":[2,3,5]}"#,
            r#"{"type":"changed","topic":"values:d_x","data":[4]}"#
        ]
    );
    assert!(j.take(at(t0, 150)).is_empty());
    j.add("values:all", "6", 1);
    j.forget();
    assert_eq!((j.due(), j.len), (None, 0));
}
