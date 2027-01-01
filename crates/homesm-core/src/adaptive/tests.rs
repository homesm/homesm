//! Adaptive Lighting: the colour of the day at sunrise, midday, the evening
//! and the night, and the level with brightness; the steps at exact moments
//! and their timer; each light's own range, a light with only colour, and
//! quiet hours; the colour before a light comes on, a colour from anything
//! else pausing it until it is turned off, the light's own readings; the
//! API, the record of changes, undo, resume and the pauses kept.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::sun::{SunDay, sun_day};
use homesm_base::time::{DAY, days_from_civil, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::{DeviceRec, Place, Rights, ValueState};

const LONDON: (f64, f64) = (51.51, -0.13);

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

/// Sunrise, solar noon and sunset in London on 10 November 2026.
fn sun_of_the_day() -> (i64, i64, i64) {
    let SunDay::RisesAndSets { rise, set, noon } =
        sun_day(days_from_civil(2026, 11, 10), LONDON.0, LONDON.1, 0.833)
    else {
        panic!("the sun rises in London");
    };
    (rise, noon, set)
}

fn place(m: &mut Model, id: &str, kind: &str, parent: Option<&str>) {
    m.places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            parent: parent.map(Into::into),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

fn device(m: &mut Model, id: &str, kind: &str, place: &str, caps: Json) {
    let info: proto::Device = serde_json::from_value(json!({
        "device": id, "identifiers": [], "availability": "online",
        "parts": [{ "part": "main", "capabilities": caps }],
    }))
    .unwrap();
    m.devices.insert(
        id.into(),
        DeviceRec {
            id: id.into(),
            home: "p_home".into(),
            module: "sim".into(),
            module_device: id.into(),
            name: id.into(),
            kind: kind.into(),
            kind_declared_by: None,
            place: Some(place.into()),
            hidden: false,
            added: 0,
            info,
            parts: BTreeMap::new(),
            last_events: BTreeMap::new(),
            helper: None,
            icon: None,
            part_map: BTreeMap::new(),
            replacements: Vec::new(),
            firmware_run: None,
            person: None,
            waiting: None,
            part_of: None,
        },
    );
}

fn value(m: &mut Model, d: &str, c: &str, v: &str, data: Data) {
    m.values.insert(
        (d.into(), "main".into(), c.into(), v.into()).into(),
        ValueState {
            data,
            quality: Quality::Fresh,
            at: 0,
            since: 0,
        },
    );
}

fn white_caps() -> Json {
    json!([
        { "capability": "onoff" },
        { "capability": "level", "features": ["transition"], "limits": { "level": { "min": 1 } } },
        { "capability": "color_temperature", "limits": { "kelvin": { "min": 2700, "max": 6500 } } },
    ])
}

/// A home in London: a living room with a white ceiling light, a colour
/// strip that has only colour, a plain lamp that only dims and a plug; a
/// bedroom with a white lamp; a hall lamp chosen alone. The living room
/// follows, the strip is an exception, the hall lamp follows alone.
fn model() -> Model {
    let mut m = Model::default();
    m.meta.tz = TimeZone::named("Europe/London").unwrap();
    m.meta.location = Some(LONDON);
    place(&mut m, "p_home", "home", None);
    place(&mut m, "p_living", "room", Some("p_home"));
    place(&mut m, "p_sofa", "zone", Some("p_living"));
    place(&mut m, "p_bedroom", "room", Some("p_home"));
    place(&mut m, "p_hall", "room", Some("p_home"));
    device(&mut m, "d_ceiling", "light", "p_living", white_caps());
    device(
        &mut m,
        "d_bulb",
        "light",
        "p_sofa",
        json!([{ "capability": "onoff" }, { "capability": "level" }, { "capability": "color" }]),
    );
    device(
        &mut m,
        "d_strip",
        "light",
        "p_living",
        json!([{ "capability": "onoff" }, { "capability": "color" }]),
    );
    device(
        &mut m,
        "d_dimmer",
        "light",
        "p_living",
        json!([{ "capability": "onoff" }, { "capability": "level" }]),
    );
    device(
        &mut m,
        "d_plug",
        "plug",
        "p_living",
        json!([{ "capability": "onoff" }]),
    );
    device(&mut m, "d_bed", "light", "p_bedroom", white_caps());
    device(&mut m, "d_hall", "light", "p_hall", white_caps());
    for d in ["d_ceiling", "d_bulb", "d_strip", "d_dimmer", "d_bed", "d_hall"] {
        value(&mut m, d, "onoff", "on", Data::Bool(true));
    }
    m.adaptive.homes.insert(
        "p_home".into(),
        Settings {
            places: vec!["p_living".into()],
            lights: vec![PartRef {
                device: "d_hall".into(),
                part: "main".into(),
            }],
            except: vec![PartRef {
                device: "d_strip".into(),
                part: "main".into(),
            }],
            ..Settings::default()
        },
    );
    m
}

fn settings(m: &Model) -> Settings {
    m.adaptive.homes["p_home"].clone()
}

fn person_cause() -> Cause {
    Cause::new(CauseBy::Person, "u_amy")
}

fn turn_on(m: &Model, device: &str, cause: &Cause, now: i64) -> OnCommand {
    let d = &m.devices[device];
    on_command(m, d, "main", "onoff", "turn_on", cause, now)
}

// ------------------------------------------------------------------ the colour of the day

#[test]
fn warm_at_sunrise_cool_at_midday_warm_in_the_evening_and_at_night() {
    let (rise, noon, set) = sun_of_the_day();
    let s = Settings::default();
    let sun = SunTimes::around(noon, LONDON.0, LONDON.1);
    let k = |t: i64| s.moment(sun.share(t)).kelvin;
    assert_eq!(k(rise), 2200.0, "sunrise is the warmest");
    assert_eq!(
        k(rise + (noon - rise) / 2).rem_euclid(STEP_KELVIN),
        0.0,
        "in steps"
    );
    assert!(k(rise + (noon - rise) / 2) > 2200.0 && k(rise + (noon - rise) / 2) < 5000.0);
    // The middle between sunrise and sunset is the coolest; solar noon is
    // within a few minutes of it.
    assert_eq!(k(rise + (set - rise) / 2), 5000.0, "midday is the coolest");
    assert!(k(noon) >= 4900.0, "{}", k(noon));
    // The evening comes down as the morning went up.
    let morning = k(rise + 3_600_000);
    let evening = k(set - 3_600_000);
    assert_eq!(morning, evening, "a half sine over the day");
    assert!(morning > 2200.0 && morning < 4000.0, "{morning}");
    assert_eq!(k(set), 2200.0, "sunset is the warmest");
    assert_eq!(k(set + 3 * 3_600_000), 2200.0, "the evening is warm");
    assert_eq!(k(set + (rise + DAY - set) / 2), 2200.0, "and the night");
    // The level stays full while brightness does not follow.
    assert_eq!(s.moment(sun.share(set + 3 * 3_600_000)).level, 100.0);
}

#[test]
fn with_brightness_the_level_goes_down_through_the_evening() {
    let (rise, noon, set) = sun_of_the_day();
    let s = Settings {
        brightness: true,
        lowest_level: 30.0,
        ..Settings::default()
    };
    let sun = SunTimes::around(set, LONDON.0, LONDON.1);
    let l = |t: i64| s.moment(sun.share(t)).level;
    assert_eq!(l(noon), 100.0, "full by day");
    assert_eq!(l(rise + 600_000), 100.0);
    assert_eq!(l(set), 100.0, "full at sunset");
    let next_rise = match sun_day(days_from_civil(2026, 11, 11), LONDON.0, LONDON.1, 0.833) {
        SunDay::RisesAndSets { rise, .. } => rise,
        _ => panic!("the sun rises"),
    };
    let middle = set + (next_rise - set) / 2;
    assert_eq!(l(middle), 30.0, "the lowest at the middle of the night");
    let late_evening = l(set + 3 * 3_600_000);
    assert!(late_evening > 30.0 && late_evening < 100.0, "{late_evening}");
    assert_eq!(late_evening.rem_euclid(STEP_LEVEL), 0.0, "in steps");
    assert!(l(set + 4 * 3_600_000) <= late_evening, "going down");
    assert!(l(next_rise - 3_600_000) > 30.0, "and up again before sunrise");
}

#[test]
fn where_the_sun_stays_up_or_down() {
    let s = Settings {
        brightness: true,
        ..Settings::default()
    };
    // Longyearbyen at midsummer and in midwinter.
    let midsummer = at("2026-06-21T13:00:00Z");
    let sun = SunTimes::around(midsummer, 78.2, 15.6);
    assert_eq!(
        s.moment(sun.share(midsummer)),
        Moment {
            kelvin: 5000.0,
            level: 100.0
        }
    );
    assert!(next_change(&s, &sun, midsummer).is_none(), "nothing changes");
    let midwinter = at("2026-12-21T13:00:00Z");
    let sun = SunTimes::around(midwinter, 78.2, 15.6);
    assert_eq!(
        s.moment(sun.share(midwinter)),
        Moment {
            kelvin: 2200.0,
            level: 30.0
        }
    );
}

#[test]
fn the_next_step_is_the_exact_moment_the_colour_changes() {
    let (rise, noon, set) = sun_of_the_day();
    let s = Settings {
        brightness: true,
        ..Settings::default()
    };
    let sun = SunTimes::around(noon, LONDON.0, LONDON.1);
    let q = |t: i64| s.moment(sun.share(t));
    // Through the whole day each step comes exactly when the moment
    // changes, and the moment never changes in between.
    let mut t = rise - 3_600_000;
    let mut steps = 0;
    while t < set + 12 * 3_600_000 {
        let Some(next) = next_change(&s, &sun, t) else {
            break;
        };
        assert!(next > t);
        assert_eq!(q(next - 1000), q(t), "nothing changes before the step");
        assert_ne!(q(next), q(t), "the step changes it");
        let (a, b) = (q(t), q(next));
        assert!(
            (a.kelvin - b.kelvin).abs() <= STEP_KELVIN && (a.level - b.level).abs() <= STEP_LEVEL,
            "one step at a time: {a:?} to {b:?}"
        );
        t = next;
        steps += 1;
    }
    // 2200 K to 5000 K and back is 56 steps of colour; the evening and
    // the morning add the level's.
    assert!((56..200).contains(&steps), "{steps} steps");
    // A step falls at midday too, where the colour turns.
    assert!(next_change(&Settings::default(), &sun, noon - 3_600_000).is_some());
}

#[test]
fn white_as_a_colour_lies_on_the_line_of_white_light() {
    let [x, y] = white_xy(2700.0);
    assert!(
        (x - 0.4599).abs() < 0.003 && (y - 0.4106).abs() < 0.003,
        "{x} {y}"
    );
    let [x, y] = white_xy(6500.0);
    assert!(
        (x - 0.3135).abs() < 0.003 && (y - 0.3237).abs() < 0.003,
        "{x} {y}"
    );
    let [x, _] = white_xy(1000.0);
    assert_eq!(
        x,
        white_xy(1667.0)[0],
        "below the approximation's range: its warmest"
    );
}

// ------------------------------------------------------------------ which lights, and how

#[test]
fn which_lights_follow_and_with_what() {
    let m = model();
    let s = settings(&m);
    let mut ids: Vec<&str> = lights(&m, "p_home", &s).iter().map(|l| l.d.id.as_str()).collect();
    ids.sort_unstable();
    // The strip is an exception, the plain dimmer follows nothing without
    // brightness, the plug is no light, the bedroom is not chosen.
    assert_eq!(ids, ["d_bulb", "d_ceiling", "d_hall"]);
    let d = &m.devices["d_bulb"];
    assert_eq!(
        follows(&s, d, "main"),
        Some(Follows {
            color: Some(With::Color),
            level: false
        })
    );
    let with = Settings {
        brightness: true,
        ..s.clone()
    };
    assert_eq!(
        follows(&with, &m.devices["d_dimmer"], "main"),
        Some(Follows {
            color: None,
            level: true
        }),
        "a light that only dims follows its level"
    );
    assert_eq!(follows(&with, &m.devices["d_plug"], "main"), None);
}

#[test]
fn each_light_within_its_own_range_and_quiet_hours() {
    let mut m = model();
    let (rise, noon, _) = sun_of_the_day();
    let f = Follows {
        color: Some(With::ColorTemperature),
        level: true,
    };
    let d = m.devices["d_ceiling"].clone();
    // Warmer than the light can go: its warmest.
    let t = target(
        &m,
        f,
        &d,
        "main",
        Moment {
            kelvin: 2200.0,
            level: 40.0,
        },
        rise,
    );
    assert_eq!(t.kelvin, Some(2700.0));
    assert_eq!(t.level, Some(40.0));
    assert_eq!(t.xy, None);
    // A light with only colour gets the white of it as a colour.
    let bulb = m.devices["d_bulb"].clone();
    let t = target(
        &m,
        Follows {
            color: Some(With::Color),
            level: false,
        },
        &bulb,
        "main",
        Moment {
            kelvin: 4000.0,
            level: 100.0,
        },
        noon,
    );
    assert_eq!(t.xy, Some(white_xy(4000.0)));
    assert_eq!((t.kelvin, t.level), (None, None));
    // Quiet hours in the living room: no cooler than warm white, no
    // brighter than the quiet level.
    m.quiet.homes.insert(
        "p_home".into(),
        crate::quiet::Settings {
            on: true,
            from: "00:00".into(),
            until: "23:59".into(),
            places: vec!["p_living".into()],
            light_level: 15.0,
            ..crate::quiet::Settings::default()
        },
    );
    let t = target(
        &m,
        f,
        &d,
        "main",
        Moment {
            kelvin: 5000.0,
            level: 100.0,
        },
        noon,
    );
    assert_eq!((t.kelvin, t.level), (Some(2700.0), Some(15.0)));
    let hall = m.devices["d_hall"].clone();
    let t = target(
        &m,
        f,
        &hall,
        "main",
        Moment {
            kelvin: 5000.0,
            level: 100.0,
        },
        noon,
    );
    assert_eq!(
        (t.kelvin, t.level),
        (Some(5000.0), Some(100.0)),
        "the hall is not quiet"
    );
}

// ------------------------------------------------------------------ the command path

#[test]
fn a_light_turned_on_is_sent_the_colour_first() {
    let mut m = model();
    let (rise, _, set) = sun_of_the_day();
    let noon = rise + (set - rise) / 2;
    value(&mut m, "d_ceiling", "onoff", "on", Data::Bool(false));
    let c = turn_on(&m, "d_ceiling", &person_cause(), noon);
    assert_eq!(c.before.len(), 1, "{c:?}");
    let (cap, cmd, args) = &c.before[0];
    assert_eq!((*cap, *cmd), ("color_temperature", "set_color_temperature"));
    assert!(args["kelvin"].as_f64().unwrap() >= 4900.0);
    // With brightness, the level too; a level asked for is kept.
    m.adaptive.homes.get_mut("p_home").unwrap().brightness = true;
    let c = turn_on(&m, "d_ceiling", &person_cause(), noon);
    assert_eq!(
        c.before.iter().map(|b| b.0).collect::<Vec<_>>(),
        ["color_temperature", "level"]
    );
    let d = m.devices["d_ceiling"].clone();
    let c = on_command(&m, &d, "main", "level", "set_level", &person_cause(), noon);
    assert_eq!(
        c.before.iter().map(|b| b.0).collect::<Vec<_>>(),
        ["color_temperature"],
        "set_level while off turns it on, at its own level"
    );
    assert_eq!(c.told("set_level"), "set_level");
    // Its level may have turned it on already: a toggle is told as turning on.
    let c = on_command(&m, &d, "main", "onoff", "toggle", &person_cause(), noon);
    assert_eq!((c.before.len(), c.told("toggle")), (2, "turn_on"));
    let hall = m.devices["d_hall"].clone();
    let c = on_command(&m, &hall, "main", "onoff", "toggle", &person_cause(), noon);
    assert_eq!(c.told("toggle"), "toggle", "one that is on goes off");
    // A light with only colour is sent the white as a colour.
    value(&mut m, "d_bulb", "onoff", "on", Data::Bool(false));
    let c = turn_on(&m, "d_bulb", &person_cause(), noon);
    assert_eq!(c.before[0].0, "color");
    // A light already on, a light that does not follow, and Adaptive
    // Lighting's own command get nothing first.
    let c = turn_on(&m, "d_hall", &person_cause(), noon);
    assert!(c.before.is_empty(), "already on");
    value(&mut m, "d_bed", "onoff", "on", Data::Bool(false));
    assert_eq!(turn_on(&m, "d_bed", &person_cause(), noon), OnCommand::default());
    assert_eq!(turn_on(&m, "d_ceiling", &cause(), noon), OnCommand::default());
    // Without the home's location, nothing.
    m.meta.location = None;
    assert!(turn_on(&m, "d_ceiling", &person_cause(), noon).before.is_empty());
}

#[test]
fn a_colour_from_anything_else_pauses_it_until_the_light_is_off() {
    let mut m = model();
    let (rise, _, set) = sun_of_the_day();
    let noon = rise + (set - rise) / 2;
    let d = m.devices["d_ceiling"].clone();
    // A rule's colour: paused.
    let rule = Cause::new(CauseBy::Rule, "r_movie").with_parent(Some("op_run_1".into()));
    let c = on_command(
        &m,
        &d,
        "main",
        "color_temperature",
        "set_color_temperature",
        &rule,
        noon,
    );
    assert!(c.apply(&mut m, "d_ceiling", "main", noon), "the pause is new");
    assert_eq!(
        m.adaptive.paused_of("d_ceiling", "main"),
        Paused {
            color: true,
            level: false
        }
    );
    // A level does not pause the colour, nor the level while brightness
    // does not follow.
    let c = on_command(&m, &d, "main", "level", "set_level", &person_cause(), noon);
    assert!(!c.apply(&mut m, "d_ceiling", "main", noon));
    // Turned off and on again: it comes on in the colour of the moment, as
    // the pause ended when it was turned off (a reading, below); while it
    // is paused it is not sent a colour.
    value(&mut m, "d_ceiling", "onoff", "on", Data::Bool(false));
    assert!(turn_on(&m, "d_ceiling", &person_cause(), noon).before.is_empty());
    m.adaptive.set_paused("d_ceiling", "main", Paused::default());
    assert!(!turn_on(&m, "d_ceiling", &person_cause(), noon).before.is_empty());
    // A mood (a scene) pauses its lights the same way; with brightness, a
    // level from it pauses the level.
    m.adaptive.homes.get_mut("p_home").unwrap().brightness = true;
    value(&mut m, "d_ceiling", "onoff", "on", Data::Bool(true));
    let scene = Cause::new(CauseBy::Scene, "relax_living_room");
    let c = on_command(&m, &d, "main", "level", "set_level", &scene, noon);
    c.apply(&mut m, "d_ceiling", "main", noon);
    assert_eq!(
        m.adaptive.paused_of("d_ceiling", "main"),
        Paused {
            color: false,
            level: true
        }
    );
    // Adaptive Lighting's own command pauses nothing.
    let hall = m.devices["d_hall"].clone();
    let c = on_command(
        &m,
        &hall,
        "main",
        "color_temperature",
        "set_color_temperature",
        &cause(),
        noon,
    );
    assert!(!c.apply(&mut m, "d_hall", "main", noon));
}

// ------------------------------------------------------------------ steps

#[test]
fn a_step_sends_what_changed_to_the_lights_that_are_on() {
    let mut m = model();
    let (rise, _, set) = sun_of_the_day();
    let noon = rise + (set - rise) / 2;
    value(
        &mut m,
        "d_ceiling",
        "color_temperature",
        "kelvin",
        Data::Number(3000.0),
    );
    value(
        &mut m,
        "d_hall",
        "color_temperature",
        "kelvin",
        Data::Number(4980.0),
    );
    value(&mut m, "d_bulb", "onoff", "on", Data::Bool(false));
    m.adaptive.set_paused("d_hall", "main", Paused::default());
    let list = step_sends(&m, "p_home", noon);
    // The hall lamp shows the colour already (within 50 K), the bulb is
    // off, the strip is an exception.
    assert_eq!(list.len(), 1, "{list:?}");
    let (d, part, cap, cmd, args) = &list[0];
    assert_eq!(
        (d.as_str(), part.as_str(), *cap, *cmd),
        ("d_ceiling", "main", "color_temperature", "set_color_temperature")
    );
    assert!(args["kelvin"].as_f64().unwrap() >= 4900.0);
    assert_eq!(args["transition"], TRANSITION, "it fades");
    // A paused light, and one that cannot be reached, are left alone.
    m.adaptive.set_paused(
        "d_ceiling",
        "main",
        Paused {
            color: true,
            level: false,
        },
    );
    assert!(step_sends(&m, "p_home", noon).is_empty());
    m.adaptive.set_paused("d_ceiling", "main", Paused::default());
    m.devices.get_mut("d_ceiling").unwrap().info.availability = proto::Availability::Offline;
    assert!(step_sends(&m, "p_home", noon).is_empty());
}

#[tokio::test]
async fn one_timer_per_home_set_for_the_next_step() {
    let h = home().await;
    let c = &h.core;
    assert_eq!(next_due(c), None, "nothing follows: no timer");
    {
        let mut m = lock(&c.model);
        m.meta.location = Some(LONDON);
        m.adaptive.homes.insert(
            "p_home".into(),
            Settings {
                places: vec!["p_hall".into()],
                ..Settings::default()
            },
        );
    }
    let now = now_ms();
    let due_at = next_due(c).expect("a timer");
    let s = lock(&c.model).adaptive.of("p_home");
    let sun = SunTimes::around(now, LONDON.0, LONDON.1);
    let expected = next_change(&s, &sun, now).unwrap_or(now + LOOK_AGAIN_MS);
    assert!((due_at - expected).abs() < 2_000, "{due_at} {expected}");
    // A step that has come is taken, and the next is at least a minute on.
    lock(&c.model).adaptive.armed.insert("p_home".into(), now - 1);
    due(c);
    let next = next_due(c).unwrap();
    assert!(next >= now + MIN_GAP_MS - 1_000, "{next} {now}");
    // Without the home's location there is nothing to wait for.
    {
        let mut m = lock(&c.model);
        m.meta.location = None;
        m.adaptive.rearm();
    }
    assert_eq!(next_due(c), None);
}

// ------------------------------------------------------------------ readings

/// A core with the model's devices, in London.
async fn core_with_lights() -> (crate::api::tests::Home, Arc<Core>) {
    let h = home().await;
    let c = h.core.clone();
    {
        let mut m = lock(&c.model);
        let mine = model();
        m.meta.location = Some(LONDON);
        for (k, v) in mine.places {
            m.places.entry(k).or_insert(v);
        }
        m.devices = mine.devices;
        m.values = mine.values;
        m.adaptive.homes = mine.adaptive.homes;
    }
    (h, c)
}

fn changed(
    d: &str,
    cap: &str,
    val: &str,
    old: Data,
    new: Data,
    cause: Option<Cause>,
) -> Vec<(crate::model::ValueKey, Option<Data>, Data, Option<Cause>)> {
    vec![(
        (d.into(), "main".into(), cap.into(), val.into()).into(),
        Some(old),
        new,
        cause,
    )]
}

#[tokio::test]
async fn a_colour_set_at_the_light_pauses_it_and_off_ends_the_pause() {
    let (_h, c) = core_with_lights().await;
    // The light's own remote sets a colour: no cause, nothing sent lately.
    on_readings(
        &c,
        &changed(
            "d_ceiling",
            "color_temperature",
            "kelvin",
            Data::Number(4000.0),
            Data::Number(2700.0),
            None,
        ),
    );
    assert!(lock(&c.model).adaptive.paused_of("d_ceiling", "main").color);
    // Turned off: the pause ends.
    on_readings(
        &c,
        &changed(
            "d_ceiling",
            "onoff",
            "on",
            Data::Bool(true),
            Data::Bool(false),
            None,
        ),
    );
    assert_eq!(
        lock(&c.model).adaptive.paused_of("d_ceiling", "main"),
        Paused::default()
    );
    // What it sent itself, or close to it, does not pause it.
    let now = now_ms();
    lock(&c.model).adaptive.sent.insert(
        ("d_hall".into(), "main".into()),
        Sent {
            target: Target {
                kelvin: Some(3500.0),
                xy: None,
                level: None,
            },
            at: now - 60_000,
        },
    );
    on_readings(
        &c,
        &changed(
            "d_hall",
            "color_temperature",
            "kelvin",
            Data::Number(3400.0),
            Data::Number(3480.0),
            None,
        ),
    );
    assert!(
        !lock(&c.model).adaptive.paused_of("d_hall", "main").color,
        "within 50 K"
    );
    on_readings(
        &c,
        &changed(
            "d_hall",
            "color_temperature",
            "kelvin",
            Data::Number(3480.0),
            Data::Number(4200.0),
            Some(cause()),
        ),
    );
    assert!(
        !lock(&c.model).adaptive.paused_of("d_hall", "main").color,
        "its own cause"
    );
    // A first reading is not a change.
    on_readings(
        &c,
        &[(
            (
                "d_hall".into(),
                "main".into(),
                "color_temperature".into(),
                "kelvin".into(),
            )
                .into(),
            None,
            Data::Number(2000.0),
            None,
        )],
    );
    assert!(!lock(&c.model).adaptive.paused_of("d_hall", "main").color);
}

#[tokio::test]
async fn a_light_turned_on_at_its_switch_is_sent_the_colour_at_once() {
    let (_h, c) = core_with_lights().await;
    {
        let mut m = lock(&c.model);
        value(
            &mut m,
            "d_hall",
            "color_temperature",
            "kelvin",
            Data::Number(6500.0),
        );
    }
    on_readings(
        &c,
        &changed("d_hall", "onoff", "on", Data::Bool(false), Data::Bool(true), None),
    );
    // What was sent is remembered, for telling its own readings.
    let sent = lock(&c.model)
        .adaptive
        .sent
        .get(&("d_hall".to_owned(), "main".to_owned()))
        .copied();
    let sent = sent.expect("the colour was sent");
    assert!(sent.target.kelvin.is_some());
}

// ------------------------------------------------------------------ the API

async fn put(core: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(
        core,
        As::Cookie(s),
        None,
        "PUT",
        "/adaptive-lighting",
        Some(body),
        &[],
    )
    .await
}

#[tokio::test]
async fn the_settings_their_record_undo_and_resume() {
    let (_h, c) = core_with_lights().await;
    let amy = person(&c, "amy", Rights::administrator()).await;
    let sa = session(&c, &amy);
    let bo = person(
        &c,
        "bo",
        Rights {
            home: crate::model::Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sb = session(&c, &bo);
    lock(&c.model).adaptive.homes.clear();
    let r = call(&c, As::Cookie(&sb), None, "GET", "/adaptive-lighting", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["places"], json!([]));
    assert_eq!(r.json["warmest"], 2200.0);
    assert_eq!(r.json["needs_location"], false);
    assert!(r.json["now"]["kelvin"].is_number(), "{}", r.json);
    assert_eq!(r.json["following"], json!([]));
    let living = json!({ "places": ["p_living"], "except": [{ "device": "d_strip", "part": "main" }], "brightness": true });
    let r = put(&c, &sb, living.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "configuring the home is needed");
    for (bad, field) in [
        (json!({ "places": ["p_nowhere"] }), "/places/0"),
        (json!({ "places": ["p_living", "p_living"] }), "/places/1"),
        (
            json!({ "lights": [{ "device": "d_nothing", "part": "main" }] }),
            "/lights/0",
        ),
        (
            json!({ "except": [{ "device": "d_strip", "part": "left" }] }),
            "/except/0",
        ),
        (json!({ "warmest": 1000 }), "/warmest"),
        (json!({ "warmest": 4000, "coolest": 4050 }), "/coolest"),
        (json!({ "coolest": 12000 }), "/coolest"),
        (json!({ "lowest_level": 0 }), "/lowest_level"),
        (json!({ "lowest_level": 2.5 }), "/lowest_level"),
    ] {
        let r = put(&c, &sa, bad.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            "{bad}"
        );
        assert_eq!(r.json["error"]["field"], field, "{bad}: {}", r.json);
    }
    let r = put(&c, &sa, json!({ "wrong": 1 })).await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields are refused"
    );
    let r = put(&c, &sa, living).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["coolest"], 5000.0, "left out: the default");
    let following: Vec<&str> = r.json["following"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["device"].as_str().unwrap())
        .collect();
    assert!(
        following.contains(&"d_ceiling") && following.contains(&"d_dimmer"),
        "{following:?}"
    );
    assert!(!following.contains(&"d_strip"), "an exception");
    let ceiling = r.json["following"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["device"] == "d_ceiling")
        .unwrap()
        .clone();
    assert_eq!(ceiling["follows"], json!(["color", "level"]));
    assert_eq!(ceiling["with"], "color_temperature");
    assert!(
        ceiling["kelvin"].as_i64().unwrap() >= 2700,
        "within its range: {ceiling}"
    );
    // The record of changes, and undo puts the defaults back.
    let r = call(&c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let e = &r.json["entries"][0];
    assert_eq!(e["what"], "adaptive_lighting.changed", "{}", r.json);
    assert_eq!(e["subject"]["kind"], "adaptive_lighting");
    assert_eq!(e["undo"], "possible");
    let id = e["id"].as_str().unwrap().to_owned();
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/changes/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["before"]["places"], json!([]));
    assert_eq!(r.json["after"]["places"], json!(["p_living"]));
    assert_eq!(r.json["after"]["format"], 1);
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        !lock(&c.model).adaptive.of("p_home").any(),
        "nothing follows again"
    );
    // A pause, ended by a person who may control the light.
    put(&c, &sa, json!({ "places": ["p_living"] })).await;
    lock(&c.model).adaptive.set_paused(
        "d_ceiling",
        "main",
        Paused {
            color: true,
            level: false,
        },
    );
    let r = call(&c, As::Cookie(&sa), None, "GET", "/adaptive-lighting", None, &[]).await;
    let ceiling = r.json["following"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["device"] == "d_ceiling")
        .unwrap()
        .clone();
    assert_eq!(ceiling["paused"], json!(["color"]));
    let part = json!({ "device": "d_ceiling", "part": "main" });
    let r = call(
        &c,
        As::Cookie(&sb),
        None,
        "POST",
        "/adaptive-lighting/resume",
        Some(part),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["paused"], json!([]));
    assert_eq!(
        lock(&c.model).adaptive.paused_of("d_ceiling", "main"),
        Paused::default()
    );
    let r = call(
        &c,
        As::Cookie(&sb),
        None,
        "POST",
        "/adaptive-lighting/resume",
        Some(json!({ "device": "d_bed", "part": "main" })),
        &[],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "the bedroom lamp does not follow"
    );
    // Kept: a core started again reads the settings and the pauses.
    lock(&c.model).adaptive.set_paused(
        "d_hall",
        "main",
        Paused {
            color: true,
            level: false,
        },
    );
    save_pauses(&c);
    let a =
        c.db.call(|dbs| {
            let m = Model::default();
            load(&dbs.home, &dbs.state, &m)
        })
        .await
        .unwrap();
    assert_eq!(a.homes["p_home"].places, ["p_living"]);
    assert!(
        a.paused.is_empty(),
        "the lamp is not known to this model: its pause goes"
    );
    let m2 = {
        let m = lock(&c.model);
        Model {
            devices: m.devices.clone(),
            values: m.values.clone(),
            ..Model::default()
        }
    };
    let a =
        c.db.call(move |dbs| load(&dbs.home, &dbs.state, &m2))
            .await
            .unwrap();
    assert!(a.paused_of("d_hall", "main").color, "an on light keeps its pause");
}
