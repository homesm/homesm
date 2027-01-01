//! What a visitor may try, judged by the lists alone: which requests ask to,
//! which commands and arguments pass, and what a scene may hold. The home of
//! a story with visitors in it is in the program's own tests
//! (crates/homesm/tests/demo.rs).

use homesm_protocol::Limits;

use super::*;

fn args(v: Json) -> Map<String, Json> {
    v.as_object().cloned().unwrap()
}

fn has(capability: &str, options: Option<(&str, &[&str])>) -> PartCapability {
    let mut c = PartCapability::new(capability);
    if let Some((of, list)) = options {
        let list: Vec<String> = list.iter().map(|o| (*o).to_owned()).collect();
        c.limits.insert(of.into(), Limits::default().options(list));
    }
    c
}

/// The status and the code a command is answered with, or none when it passes.
fn answer(command: &str, has: &PartCapability, a: Json) -> Option<(u16, &'static str)> {
    allowed(command, has, &args(a))
        .err()
        .map(|e| (e.status.as_u16(), e.code))
}

const REFUSED: Option<(u16, &str)> = Some((403, CODE));
const WRONG: Option<(u16, &str)> = Some((422, "invalid"));

#[test]
fn which_requests_try_something() {
    let post = |p: &str| asked(&Method::POST, &format!("/api/v1{p}"));
    assert_eq!(post("/devices/d_1/command"), Some(Try::Device("d_1".into())));
    assert_eq!(post("/places/r_1/command"), Some(Try::Place("r_1".into())));
    assert_eq!(
        post("/automation/scenes/evening/run"),
        Some(Try::Scene("evening".into()))
    );
    for no in [
        "/devices//command",
        "/devices/d_1/command/more",
        "/devices/d_1",
        "/devices/command",
        "/automation/rules/evening/run",
        "/automation/routines/evening/run",
        "/automation/scenes/run",
        "/automation/scenes/evening/stop",
        "/modules/sim/command",
    ] {
        assert_eq!(post(no), None, "{no}");
    }
    assert_eq!(asked(&Method::PUT, "/api/v1/devices/d_1/command"), None);
    assert_eq!(asked(&Method::POST, "/mcp/v1"), None);
}

#[test]
fn a_command_is_one_of_the_list() {
    assert_eq!(answer("turn_on", &has("onoff", None), json!({})), None);
    assert_eq!(
        answer(
            "set_level",
            &has("level", None),
            json!({ "level": 40, "transition": "PT2S" })
        ),
        None
    );
    assert_eq!(
        answer(
            "set_color",
            &has("color", None),
            json!({ "color": { "rgb": "#ff8800" } })
        ),
        None
    );
    assert_eq!(
        answer("set_volume", &has("volume", None), json!({ "volume": 20 })),
        None
    );
    for (capability, command, a) in [
        ("lock", "unlock", json!({})),
        ("alarm_panel", "disarm", json!({ "code": "1234" })),
        ("siren", "turn_on", json!({})),
        ("valve", "open", json!({})),
        ("ev_charger", "start", json!({})),
        ("speech", "say", json!({ "text": "Hello" })),
        ("messaging", "send", json!({ "text": "Hello" })),
        (
            "media_playback",
            "play_url",
            json!({ "url": "http://example.com/a.mp3" }),
        ),
        ("vacuum", "clean_rooms", json!({ "rooms": "Kitchen" })),
        ("vacuum", "set_fan_speed", json!({ "fan_speed": "quiet" })),
        ("text", "set_text", json!({ "text": "Hello" })),
        ("onoff", "none_such", json!({})),
        ("none_such", "turn_on", json!({})),
    ] {
        assert_eq!(
            answer(command, &has(capability, None), a),
            REFUSED,
            "{capability} {command}"
        );
    }
}

/// No text of a visitor's passes: not as an option nobody listed, not as an
/// argument the command does not have, not as a length of time.
#[test]
fn an_argument_is_no_text() {
    let effects = has("light_effect", Some(("effect", &["Candle", "Rainbow"])));
    assert_eq!(
        answer("set_effect", &effects, json!({ "effect": "Candle", "speed": 10 })),
        None
    );
    assert_eq!(
        answer("set_effect", &effects, json!({ "effect": "Hello all" })),
        REFUSED
    );
    assert_eq!(answer("set_effect", &effects, json!({ "effect": 7 })), REFUSED);
    // The catalogue leaves an effect's options to the device: with none
    // listed, any text would do elsewhere.
    let unlisted = has("light_effect", None);
    assert_eq!(
        answer("set_effect", &unlisted, json!({ "effect": "Hello all" })),
        REFUSED
    );
    let level = has("level", None);
    let long = format!("PT{}1S", "0".repeat(40));
    for (a, code) in [
        (json!({ "level": 40, "transition": long }), REFUSED),
        (json!({ "level": 40, "transition": "Hello all" }), WRONG),
        (json!({ "level": "Hello all" }), WRONG),
        (json!({ "level": 40, "note": "Hello all" }), WRONG),
        (json!({ "level": 400 }), WRONG),
        (json!({}), WRONG),
    ] {
        assert_eq!(answer("set_level", &level, a.clone()), code, "{a}");
    }
    let color = has("color", None);
    for a in [
        json!({ "color": "red" }),
        json!({ "color": { "rgb": "Hello all" } }),
        json!({ "color": { "name": "red" } }),
    ] {
        assert_eq!(answer("set_color", &color, a.clone()), WRONG, "{a}");
    }
}

#[test]
fn every_command_of_the_list_is_the_catalogues() {
    for (capability, commands) in COMMANDS {
        let c = Catalogue::get()
            .capability(capability)
            .unwrap_or_else(|| panic!("{capability}"));
        for command in commands {
            let def = c
                .command(command)
                .unwrap_or_else(|| panic!("{capability} {command}"));
            assert!(
                def.args.iter().all(|a| !matches!(
                    a.kind,
                    ValueType::Text | ValueType::Instant | ValueType::TimeOfDay
                )),
                "{capability} {command} takes a text"
            );
        }
    }
    for kind in KINDS {
        assert!(!Catalogue::get().is_protected_kind(kind), "{kind} is protected");
    }
}

#[test]
fn one_visitor_leaves_the_others_theirs() {
    let mut b = Budgets::default();
    // One who presses everything gets a burst, then their part of a second.
    let pressed = |b: &mut Budgets, now: i64| (0..100).filter(|_| b.take(1, now, 1).is_ok()).count();
    assert_eq!(pressed(&mut b, 1_000), EACH_AT_ONCE as usize);
    assert_eq!(b.take(1, 1_000, 1), Err(1));
    // A scene of a whole burst waits until as many are there.
    let whole = EACH_AT_ONCE as usize * DEVICES;
    assert_eq!(
        b.take(1, 1_000, whole),
        Err(i64::from(EACH_AT_ONCE / EACH_PER_SECOND))
    );
    // Someone else has their own at the same moment, and in every later second.
    assert_eq!(b.take(2, 1_000, whole), Ok(()));
    for s in 2..60 {
        assert!(pressed(&mut b, s * 1_000) <= EACH_PER_SECOND as usize);
        assert_eq!(b.take(2, s * 1_000, 1), Ok(()), "second {s}");
        assert_eq!(b.take(3, s * 1_000, 1), Ok(()), "second {s}");
    }
}

/// No limit is for the day: whoever comes after a day of others who never
/// stopped tries as much as the first did.
#[test]
fn who_comes_late_in_the_day_tries_as_much() {
    let mut b = Budgets::default();
    for s in 1..=86_400 {
        for who in 0..4 {
            for _ in 0..2 {
                assert_eq!(b.take(who, s * 1_000, DEVICES), Ok(()), "second {s}");
            }
        }
    }
    let whole = EACH_AT_ONCE as usize * DEVICES;
    assert_eq!(b.take(99, 86_400_000, whole), Ok(()));
}

/// Trying scenes is what a demo invites to: a room's lamps and a scene count
/// once for every four devices.
#[test]
fn what_a_command_counts_for() {
    assert_eq!([0, 1, 4, 5, 8, 9, 60].map(cost), [1, 1, 1, 2, 2, 3, 15]);
    assert_eq!(cost(10_000), EACH_AT_ONCE, "never more than one visitor can have");
}

/// The proxy before the demo adds the visitor's address at the end; what
/// stands before it is the visitor's to write.
#[test]
fn whom_a_request_is_counted_for() {
    let who = |peer: &str, headers: &[&str]| {
        let mut r = Request::builder().extension(axum::extract::ConnectInfo(
            format!("{peer}:5000").parse::<std::net::SocketAddr>().unwrap(),
        ));
        for h in headers {
            r = r.header("x-forwarded-for", *h);
        }
        counted_for(&r.body(()).unwrap().into_parts().0)
    };
    let amy = who("127.0.0.1", &["198.51.100.7"]);
    assert_eq!(who("127.0.0.1", &["203.0.113.9, 198.51.100.7"]), amy);
    assert_eq!(who("127.0.0.1", &["203.0.113.9", "198.51.100.7"]), amy);
    assert_ne!(who("127.0.0.1", &["198.51.100.7, 203.0.113.9"]), amy);
    assert_ne!(who("127.0.0.2", &["198.51.100.7"]), amy);
    // What is no address names nobody.
    assert_eq!(who("127.0.0.1", &["Hello all"]), who("127.0.0.1", &[]));
}

#[test]
fn all_visitors_share_one_limit() {
    let mut b = Budgets::default();
    let of_many =
        |b: &mut Budgets, now: i64, from: u64| (0..200).filter(|i| b.take(from + i, now, 1).is_ok()).count();
    assert_eq!(of_many(&mut b, 1_000, 0), AT_ONCE as usize);
    // Another name for each request brings no more, and fills no memory.
    let more = of_many(&mut b, 2_000, 1_000);
    assert_eq!(more, PER_SECOND as usize);
    assert_eq!(of_many(&mut b, 3_000, 2_000), PER_SECOND as usize);
    assert!(b.each.len() <= MAX_APART);
}

/// A home is put back after a quiet while, and in the end also when it never
/// gets quiet.
#[test]
fn when_a_home_is_put_back() {
    let after = Duration::from_secs(180);
    let start = Instant::now();
    let mut t = Touched::default();
    assert_eq!(t.due(after), None);
    let home = || BTreeSet::from(["p_home".to_owned()]);
    t.at(start, home());
    assert_eq!(t.due(after), Some(start + after));
    for minute in 1..=30 {
        t.at(start + Duration::from_secs(60 * minute), home());
    }
    assert_eq!(t.due(after), Some(start + LONGEST));
    // Put back, the next thing tried begins anew.
    t = Touched::default();
    let later = start + Duration::from_secs(3_600);
    t.at(later, home());
    assert_eq!(t.due(after), Some(later + after));
}
