//! When rules run next (rules.md, "When rules run next"): the moments the
//! home's rules fire at from their triggers planned by time, each where the
//! trigger itself fires, across a clock change; what each says (until, the
//! pick, the devices); and the runs left out by hand: exactly that firing,
//! kept across a restart and a catch-up, gone after its moment, bounded,
//! taken back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339};
use homesm_rules::calendar::Detail;
use homesm_rules::doc::Pick;
use homesm_rules::{
    BestOf, CalInfo, CalItem, DocKind, Engine, Limits, NextKind, NextRun, Reader, SkipRefused, SystemEvent,
};
use serde_json::{Value, json};

fn amy() -> Reader {
    Reader::person("u_amy")
}

fn rule(id: &str, when: Value, then: Value) -> Value {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "mode": { "kind": "parallel" },
        "when": when, "then": then })
}

fn lamp_on() -> Value {
    json!([{ "id": "on", "do": "command", "target": { "device": "d_hall_lamp", "part": "main" },
        "capability": "onoff", "command": "turn_on" }])
}

fn next(w: &World, hours: i64) -> Vec<NextRun> {
    let (list, more) = w.engine.next_runs(&w.home, w.now, hours, &amy());
    assert!(!more);
    list
}

fn ats(list: &[NextRun], rule: &str) -> Vec<String> {
    list.iter()
        .filter(|m| m.rule == rule)
        .map(|m| format_rfc3339(m.at))
        .collect()
}

/// When each run of a rule started, real ones only, oldest first.
fn ran(w: &World, id: &str) -> Vec<String> {
    let mut v: Vec<String> = w
        .engine
        .traces(DocKind::Rule, id)
        .iter()
        .filter(|t| t.result != "ignored" && !t.steps.is_empty())
        .map(|t| format_rfc3339(t.started))
        .collect();
    v.sort();
    v
}

#[test]
fn a_time_trigger_on_workdays_plans_tomorrow_and_no_weekend_day() {
    // Thursday 26 November 2026, 12:00 in London.
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00", "days": ["workday"] }]),
        lamp_on(),
    ));
    // 24 hours from Thursday noon reach Friday's moment; 12 do not.
    assert!(next(&w, 12).is_empty());
    assert_eq!(next(&w, 24).len(), 1);
    let plan = next(&w, 48);
    // Friday 01:00 GMT; Saturday's 01:00 falls in the 48 hours but is no workday.
    assert_eq!(ats(&plan, "charge"), ["2026-11-27T01:00:00.000Z"]);
    let m = &plan[0];
    assert_eq!(
        (m.kind, m.trigger, m.trigger_id.as_str()),
        (NextKind::Time, 0, "t")
    );
    assert_eq!((m.until, m.skipped), (None, false));
    assert_eq!(m.devices, ["d_hall_lamp"]);
    assert_eq!(m.name, "charge");
    // The rule fires where the plan says.
    w.advance(48 * HOUR);
    assert_eq!(ran(&w, "charge"), ["2026-11-27T01:00:00.000Z"]);
}

#[test]
fn a_time_trigger_across_a_clock_change() {
    // Saturday 24 October 2026, 12:00 BST; Sunday the clocks go back.
    let mut w = World::new("2026-10-24T11:00:00Z");
    w.put(rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00", "days": ["workday"] }]),
        lamp_on(),
    ));
    // Monday 01:00 is in winter time: 01:00 UTC, not 00:00.
    assert_eq!(ats(&next(&w, 48), "charge"), ["2026-10-26T01:00:00.000Z"]);
    w.advance(48 * HOUR);
    assert_eq!(ran(&w, "charge"), ["2026-10-26T01:00:00.000Z"]);

    // Sunday 28 March 2027 the clocks skip 01:00 to 02:00: 01:30 comes at 02:30 BST.
    let mut w = World::new("2027-03-27T13:00:00Z");
    w.put(rule(
        "late",
        json!([{ "id": "t", "kind": "time", "at": "01:30" }]),
        lamp_on(),
    ));
    assert_eq!(ats(&next(&w, 24), "late"), ["2027-03-28T01:30:00.000Z"]);
    w.advance(24 * HOUR);
    assert_eq!(ran(&w, "late"), ["2027-03-28T01:30:00.000Z"]);
}

#[test]
fn a_sun_trigger_with_an_offset_is_planned_where_it_fires() {
    let mut w = World::new("2026-11-26T09:00:00Z");
    w.put(rule(
        "dusk",
        json!([{ "id": "s", "kind": "sun", "event": "sunset", "offset": "-PT30M" }]),
        lamp_on(),
    ));
    let plan = next(&w, 48);
    assert_eq!(plan.len(), 2, "{plan:#?}");
    assert_eq!(plan[0].kind, NextKind::Sun);
    // Sunset in London late in November is about 15:57 GMT; half an hour before.
    let first = plan[0].at;
    assert!(
        first >= ms("2026-11-26T15:20:00Z") && first <= ms("2026-11-26T15:35:00Z"),
        "{}",
        format_rfc3339(first)
    );
    assert!((plan[1].at - first - DAY).abs() < 3 * MINUTE);
    w.advance(48 * HOUR);
    assert_eq!(
        ran(&w, "dusk"),
        plan.iter().map(|m| format_rfc3339(m.at)).collect::<Vec<_>>()
    );
}

#[test]
fn a_calendar_trigger_gives_the_previews_moments() {
    let mut w = World::new("2026-11-26T07:00:00Z");
    let c = with_feature(cap("calendar", &["event", "next_event"]), "track");
    w.home.add("d_family", "Family", "calendar", "p_home", vec![c]);
    w.home.cal.list.push(CalInfo {
        id: "d_family".into(),
        name: "Family".into(),
        features: vec!["track".into()],
        level: Some(Detail::Full),
        ..CalInfo::default()
    });
    for (id, starts) in [
        ("a", "2026-11-26T16:00:00Z"),
        ("b", "2026-11-27T08:00:00Z"),
        ("c", "2026-11-29T08:00:00Z"),
    ] {
        w.home.cal.items.push(CalItem {
            calendar: "d_family".into(),
            event: id.into(),
            occurrence: id.into(),
            starts: ms(starts),
            ends: ms(starts) + HOUR,
            title: Some(format!("Event {id}")),
            busy: true,
            detail: Detail::Full,
            ..CalItem::default()
        });
    }
    let doc = rule(
        "before",
        json!([{ "id": "c", "kind": "calendar", "moment": "starts", "offset": "-PT1H", "calendars": ["d_family"] }]),
        lamp_on(),
    );
    w.engine
        .put_as(doc, &w.home, w.now, Some("u_amy".into()))
        .unwrap();
    w.collect();
    let plan = next(&w, 48);
    let (preview, _) = w
        .engine
        .moments(&w.home, w.now, DocKind::Rule, "before", 2, &amy());
    let preview: Vec<String> = preview
        .iter()
        .filter(|(_, p, _)| p.at <= w.now + 48 * HOUR)
        .map(|(_, p, _)| format_rfc3339(p.at))
        .collect();
    assert_eq!(
        ats(&plan, "before"),
        ["2026-11-26T15:00:00.000Z", "2026-11-27T07:00:00.000Z"]
    );
    assert_eq!(ats(&plan, "before"), preview);
    assert!(plan.iter().all(|m| m.kind == NextKind::Calendar));
    // Ben does not see the family's calendar: none of its moments for him.
    w.home
        .cal
        .levels
        .insert((Some("u_ben".into()), "d_family".into()), None);
    let (for_ben, _) = w.engine.next_runs(&w.home, w.now, 48, &Reader::person("u_ben"));
    assert!(for_ben.is_empty(), "{for_ben:#?}");
}

/// A forecast with `now` (from 11:00 UTC) and `hour_1` … `hour_10`.
fn forecast(w: &mut World, temps: &[f64]) {
    w.home.add("d_forecast", "Forecast", "weather", "p_home", vec![]);
    let names: Vec<String> = (0..temps.len())
        .map(|k| if k == 0 { "now".into() } else { format!("hour_{k}") })
        .collect();
    let dev = w.home.devices.get_mut("d_forecast").unwrap();
    dev.parts = names
        .iter()
        .map(|n| homesm_rules::PartInfo {
            id: n.clone(),
            kind: None,
            capabilities: vec![cap("weather", &["starts", "temperature"])],
        })
        .collect();
    let first = ms("2026-11-10T12:00:00Z");
    for (k, t) in temps.iter().enumerate() {
        let starts = Data::Text(format_rfc3339(first + k as i64 * HOUR));
        w.preset("d_forecast", &names[k], "weather", "starts", starts);
        w.preset(
            "d_forecast",
            &names[k],
            "weather",
            "temperature",
            Data::Number(*t),
        );
    }
}

fn best(hours: u32, in_a_row: bool) -> Value {
    rule(
        "best",
        json!([{ "id": "b", "kind": "best_hours", "device": "d_forecast", "capability": "weather",
            "value": "temperature", "pick": "lowest", "hours": hours, "in_a_row": in_a_row, "until": "23:00" }]),
        lamp_on(),
    )
}

//                  11    12    13    14    15    16    17    18    19   20   21 (UTC)
const TEMPS: [f64; 11] = [30.0, 10.0, 11.0, 12.0, 15.0, 16.0, 17.0, 14.0, 13.0, 9.0, 8.0];

#[test]
fn best_hours_in_a_row_is_one_moment_until_their_end() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, true));
    let plan = next(&w, 24);
    assert_eq!(plan.len(), 1, "{plan:#?}");
    let m = &plan[0];
    // 19:00, 20:00 and 21:00 have the lowest sum (30).
    assert_eq!(format_rfc3339(m.at), "2026-11-10T20:00:00.000Z");
    assert_eq!(
        m.until.map(format_rfc3339).as_deref(),
        Some("2026-11-10T23:00:00.000Z")
    );
    assert_eq!(m.kind, NextKind::BestHours);
    assert_eq!(
        m.best,
        Some(BestOf {
            pick: Pick::Lowest,
            device: "d_forecast".into(),
            capability: "weather".into(),
            value: "temperature".into(),
        })
    );
    w.advance_to("2026-11-10T22:59:00Z");
    assert_eq!(ran(&w, "best"), ["2026-11-10T20:00:00.000Z"]);
}

#[test]
fn best_hours_without_in_a_row_is_one_moment_for_each_hour() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, false));
    let plan = next(&w, 24);
    // 12:00 (10), 20:00 (9) and 21:00 (8), each until its end.
    assert_eq!(
        ats(&plan, "best"),
        [
            "2026-11-10T13:00:00.000Z",
            "2026-11-10T21:00:00.000Z",
            "2026-11-10T22:00:00.000Z"
        ]
    );
    assert!(plan.iter().all(|m| m.until == Some(m.at + HOUR)), "{plan:#?}");
    // Once 12:00 has fired, it counts: two are left.
    w.advance_to("2026-11-10T14:00:00Z");
    assert_eq!(
        ats(&next(&w, 24), "best"),
        ["2026-11-10T21:00:00.000Z", "2026-11-10T22:00:00.000Z"]
    );
}

#[test]
fn rules_that_cannot_be_planned_or_are_off_have_no_moments() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(rule(
        "on_motion",
        json!([{ "id": "m", "kind": "value_changes",
            "value": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" } }]),
        lamp_on(),
    ));
    let mut off = rule(
        "off",
        json!([{ "id": "t", "kind": "time", "at": "18:00" }]),
        lamp_on(),
    );
    off["enabled"] = json!(false);
    w.put(off);
    // A rule with both kinds is planned from its time trigger alone.
    w.put(rule(
        "both",
        json!([{ "id": "m", "kind": "value_changes",
            "value": { "device": "d_hall_motion", "part": "main", "capability": "occupancy", "value": "occupied" } },
            { "id": "t", "kind": "time", "at": "18:00" }]),
        lamp_on(),
    ));
    let plan = next(&w, 24);
    assert_eq!(plan.len(), 1, "{plan:#?}");
    assert_eq!((plan[0].rule.as_str(), plan[0].trigger), ("both", 1));
}

#[test]
fn the_devices_are_those_the_steps_command_themselves_or_through_a_scene() {
    let mut w = World::new("2026-11-26T12:00:00Z").with_examples();
    w.put(rule(
        "evening",
        json!([{ "id": "t", "kind": "time", "at": "18:00" }]),
        json!([
            { "id": "scene", "do": "apply_scene", "scene": "evening" },
            { "id": "kitchen", "do": "command", "target": { "place": "p_kitchen", "kind": "light" },
              "capability": "onoff", "command": "turn_on" },
            { "id": "off", "enabled": false, "do": "command", "target": { "device": "d_bedside_lamp", "part": "main" },
              "capability": "onoff", "command": "turn_on" },
            { "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Evening" }] }
        ]),
    ));
    w.put(rule(
        "tell",
        json!([{ "id": "t", "kind": "time", "at": "18:00" }]),
        json!([{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Evening" }] }]),
    ));
    let plan = next(&w, 24);
    let evening = plan.iter().find(|m| m.rule == "evening").unwrap();
    let mut devices = evening.devices.clone();
    devices.sort();
    assert_eq!(
        devices,
        ["d_hall_lamp", "d_kitchen_light", "d_living_ceiling", "d_tv_strip"]
    );
    let tell = plan.iter().find(|m| m.rule == "tell").unwrap();
    assert!(tell.devices.is_empty());
}

#[test]
fn a_skip_drops_exactly_that_firing_and_is_gone_after_its_moment() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00" }]),
        lamp_on(),
    ));
    let friday = ms("2026-11-27T01:00:00Z");
    let (s, new) = w
        .engine
        .add_skip(&w.home, w.now, "charge", friday, "u_amy", &amy())
        .unwrap();
    assert!(new);
    assert_eq!((s.at, s.by.as_str(), s.made), (friday, "u_amy", w.now));
    // The same moment again, within a minute: the skip as it is.
    let (again, new) = w
        .engine
        .add_skip(&w.home, w.now, "charge", friday + 30_000, "u_ben", &amy())
        .unwrap();
    assert!(!new);
    assert_eq!(again, s);
    let plan = next(&w, 48);
    assert_eq!(plan.iter().map(|m| m.skipped).collect::<Vec<_>>(), [true, false]);
    w.advance_to("2026-11-28T02:00:00Z");
    // Friday's run was left out, Saturday's ran.
    assert_eq!(ran(&w, "charge"), ["2026-11-28T01:00:00.000Z"]);
    let traces = w.traces(DocKind::Rule, "charge");
    let skipped = traces.iter().find(|t| t.result == "ignored").unwrap();
    assert_eq!(format_rfc3339(skipped.started), "2026-11-27T01:00:00.000Z");
    assert_eq!(skipped.trigger.facts["note"], json!("skipped by Amy"));
    assert_eq!(skipped.trigger.facts["skipped_by"], json!("u_amy"));
    assert!(skipped.steps.is_empty());
    assert_eq!(w.sent().len(), 1, "one command, Saturday's");
    assert!(w.engine.skips().is_empty(), "gone once its moment passed");
}

#[test]
fn a_skip_needs_a_moment_of_the_rule_and_a_rule() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00" }]),
        lamp_on(),
    ));
    let off_by_two = ms("2026-11-27T01:02:00Z");
    assert_eq!(
        w.engine
            .add_skip(&w.home, w.now, "charge", off_by_two, "u_amy", &amy()),
        Err(SkipRefused::NoMoment)
    );
    // Three days ahead is beyond the 48 hours.
    assert_eq!(
        w.engine.add_skip(
            &w.home,
            w.now,
            "charge",
            ms("2026-11-29T01:00:00Z"),
            "u_amy",
            &amy()
        ),
        Err(SkipRefused::NoMoment)
    );
    assert_eq!(
        w.engine.add_skip(
            &w.home,
            w.now,
            "nothing",
            ms("2026-11-27T01:00:00Z"),
            "u_amy",
            &amy()
        ),
        Err(SkipRefused::NotFound)
    );
}

/// A rule with 20 time triggers, every half hour from 00:00: 40 moments in 48 hours.
fn many(id: &str) -> Value {
    let when: Vec<Value> = (0..20)
        .map(|k| json!({ "id": format!("t{k}"), "kind": "time", "at": format!("{:02}:{:02}", k / 2, (k % 2) * 30) }))
        .collect();
    rule(id, json!(when), lamp_on())
}

#[test]
fn skips_are_at_most_20_a_rule_and_200_a_home() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(many("r0"));
    let moments: Vec<i64> = next(&w, 48).iter().map(|m| m.at).collect();
    assert_eq!(moments.len(), 40);
    for r in 1..11 {
        w.put(many(&format!("r{r}")));
    }
    // 440 moments: the first 200, and more.
    let (all, more) = w.engine.next_runs(&w.home, w.now, 48, &amy());
    assert_eq!((all.len(), more), (200, true));
    assert!(all.windows(2).all(|p| p[0].at <= p[1].at));
    for r in 0..10 {
        let id = format!("r{r}");
        for at in &moments[..20] {
            w.engine
                .add_skip(&w.home, w.now, &id, *at, "u_amy", &amy())
                .unwrap();
        }
        assert_eq!(
            w.engine
                .add_skip(&w.home, w.now, &id, moments[20], "u_amy", &amy()),
            Err(SkipRefused::RuleFull)
        );
    }
    assert_eq!(
        w.engine
            .add_skip(&w.home, w.now, "r10", moments[0], "u_amy", &amy()),
        Err(SkipRefused::HomeFull)
    );
    assert_eq!(w.engine.skips().len(), 200);
    // Taking one back makes room.
    assert!(w.engine.remove_skip(&w.home, w.now, "r0", moments[0]).is_some());
    assert!(w.engine.remove_skip(&w.home, w.now, "r0", moments[0]).is_none());
    assert!(
        w.engine
            .add_skip(&w.home, w.now, "r10", moments[0], "u_amy", &amy())
            .is_ok()
    );
}

#[test]
fn a_skip_taken_back_runs_after_all_and_a_removed_rule_takes_its_skips() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    let doc = rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00" }]),
        lamp_on(),
    );
    w.put(doc.clone());
    let friday = ms("2026-11-27T01:00:00Z");
    w.engine
        .add_skip(&w.home, w.now, "charge", friday, "u_amy", &amy())
        .unwrap();
    assert!(
        w.engine
            .remove_skip(&w.home, w.now, "charge", friday + 20_000)
            .is_some()
    );
    assert!(!next(&w, 24)[0].skipped);
    w.advance_to("2026-11-27T01:30:00Z");
    assert_eq!(ran(&w, "charge"), ["2026-11-27T01:00:00.000Z"]);

    w.engine
        .add_skip(&w.home, w.now, "charge", friday + DAY, "u_amy", &amy())
        .unwrap();
    assert!(
        w.engine.remove(DocKind::Rule, "charge").unwrap(),
        "its skips went with it"
    );
    w.put(doc);
    assert!(w.engine.skips().is_empty());
}

#[test]
fn a_skip_survives_a_restart() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    let doc = rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00" }]),
        lamp_on(),
    );
    w.put(doc.clone());
    let friday = ms("2026-11-27T01:00:00Z");
    w.engine
        .add_skip(&w.home, w.now, "charge", friday, "u_amy", &amy())
        .unwrap();
    let kept = w.engine.save_skips();
    assert_eq!(kept["format"], json!(1));
    // Another engine, as after a restart: the documents, then what was kept.
    w.engine = Engine::new(Limits::default());
    w.now = ms("2026-11-26T21:00:00Z");
    w.engine.load(doc, &w.home, w.now);
    w.engine.recheck_all(&w.home, w.now);
    w.engine.restore_skips(&w.home, &kept, w.now);
    w.engine.on_system(&w.home, w.now, SystemEvent::Started);
    w.collect();
    assert!(next(&w, 24)[0].skipped);
    w.advance_to("2026-11-27T01:30:00Z");
    assert!(ran(&w, "charge").is_empty());
    assert_eq!(w.last_trace("charge").result, "ignored");
    // A kept copy of another format, or of a rule that is gone, gives nothing back.
    let mut other = kept.clone();
    other["format"] = json!(2);
    let mut e = Engine::new(Limits::default());
    e.restore_skips(&w.home, &other, w.now);
    e.restore_skips(&w.home, &kept, w.now);
    assert!(e.skips().is_empty());
}

#[test]
fn a_skipped_calendar_moment_caught_up_after_a_restart_stays_left_out() {
    let mut w = World::new("2026-11-25T08:00:00Z");
    let c = with_feature(cap("calendar", &["event", "next_event"]), "track");
    w.home.add("d_family", "Family", "calendar", "p_home", vec![c]);
    w.home.cal.list.push(CalInfo {
        id: "d_family".into(),
        name: "Family".into(),
        features: vec!["track".into()],
        level: Some(Detail::Full),
        ..CalInfo::default()
    });
    w.home.cal.items.push(CalItem {
        calendar: "d_family".into(),
        event: "e".into(),
        occurrence: "e".into(),
        starts: ms("2026-11-25T09:00:00Z"),
        ends: ms("2026-11-25T10:00:00Z"),
        title: Some("Piano".into()),
        busy: true,
        detail: Detail::Full,
        ..CalItem::default()
    });
    let doc = rule(
        "piano",
        json!([{ "id": "c", "kind": "calendar", "moment": "starts", "calendars": ["d_family"],
            "catch_up": { "policy": "late", "within": "PT30M" } }]),
        lamp_on(),
    );
    w.engine.set_saver(DocKind::Rule, "piano", Some("u_amy".into()));
    w.put(doc.clone());
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "piano",
            ms("2026-11-25T09:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    let kept = w.engine.save_skips();
    // Stopped from 07:00 to 08:20: the moment is caught up late, and still left out.
    w.engine = Engine::new(Limits::default());
    w.now = ms("2026-11-25T09:20:00Z");
    w.engine.set_saver(DocKind::Rule, "piano", Some("u_amy".into()));
    w.engine.load(doc, &w.home, w.now);
    w.engine.recheck_all(&w.home, w.now);
    w.engine.restore_skips(&w.home, &kept, w.now);
    w.engine.on_system(&w.home, w.now, SystemEvent::Started);
    w.collect();
    w.advance(MINUTE);
    assert!(
        ran(&w, "piano").is_empty(),
        "{:#?}",
        w.traces(DocKind::Rule, "piano")
    );
    let t = w.last_trace("piano");
    assert_eq!(t.result, "ignored");
    assert_eq!(t.trigger.facts["skipped_by"], json!("u_amy"));
    assert_eq!(w.engine.skips().len(), 1, "kept while a start may catch it up");
    // Once a start can no longer catch it up, the next wake takes it away.
    w.now += 3 * HOUR;
    w.engine.tick(&w.home, w.now);
    assert!(w.engine.skips().is_empty());
}

#[test]
fn a_chosen_hour_left_out_counts_as_fired() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, false));
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T13:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    w.advance_to("2026-11-10T22:59:00Z");
    // No other hour in 12:00's place.
    assert_eq!(
        ran(&w, "best"),
        ["2026-11-10T21:00:00.000Z", "2026-11-10T22:00:00.000Z"]
    );

    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, true));
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T20:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    w.advance_to("2026-11-10T22:59:00Z");
    assert!(ran(&w, "best").is_empty(), "no other hours in a row that evening");
}

/// The traces of a rule's runs left out, oldest first: when, and the note.
fn left_out(w: &World, id: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = w
        .engine
        .traces(DocKind::Rule, id)
        .iter()
        .filter(|t| t.result == "ignored")
        .map(|t| {
            (
                format_rfc3339(t.started),
                t.trigger.facts["note"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn a_skipped_window_in_a_row_stays_skipped_when_the_forecast_moves() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, true));
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T20:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    // 18:00 turns cold: 18:00 to 21:00 is now the lowest (1 + 13 + 9).
    w.change(
        "d_forecast",
        "hour_7",
        "weather",
        "temperature",
        Data::Number(1.0),
    );
    let plan = next(&w, 24);
    assert_eq!(ats(&plan, "best"), ["2026-11-10T19:00:00.000Z"]);
    assert!(plan[0].skipped, "the window moved, and is still left out");
    w.advance_to("2026-11-10T22:59:00Z");
    assert!(ran(&w, "best").is_empty(), "nothing runs in that stretch");
    assert_eq!(
        left_out(&w, "best"),
        [("2026-11-10T19:00:00.000Z".to_owned(), "skipped by Amy".to_owned())]
    );
}

#[test]
fn a_skipped_window_in_a_row_is_taken_back_at_its_new_moment() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, true));
    // Left out at 19:00 to 22:00; the forecast moves it to 18:00.
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T20:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    w.change(
        "d_forecast",
        "hour_7",
        "weather",
        "temperature",
        Data::Number(1.0),
    );
    let plan = next(&w, 24);
    assert_eq!(ats(&plan, "best"), ["2026-11-10T19:00:00.000Z"]);
    assert!(plan[0].skipped);
    // Undo with the line's moment as it is now: the skip made at 19:00.
    let gone = w
        .engine
        .remove_skip(&w.home, w.now, "best", ms("2026-11-10T19:00:00Z"))
        .expect("the skip that covers the run");
    assert_eq!(format_rfc3339(gone.at), "2026-11-10T20:00:00.000Z");
    assert!(w.engine.skips().is_empty());
    assert!(!next(&w, 24)[0].skipped);
    w.advance_to("2026-11-10T19:01:00Z");
    assert_eq!(ran(&w, "best"), ["2026-11-10T19:00:00.000Z"]);
}

#[test]
fn without_in_a_row_a_skip_uses_up_one_hour_of_its_stretch() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    w.put(best(3, false));
    // 12:00, 20:00 and 21:00 are chosen; 20:00 is left out.
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T21:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    let plan = next(&w, 24);
    assert_eq!(
        plan.iter()
            .map(|m| (format_rfc3339(m.at), m.skipped))
            .collect::<Vec<_>>(),
        [
            ("2026-11-10T13:00:00.000Z".to_owned(), false),
            ("2026-11-10T21:00:00.000Z".to_owned(), true),
            ("2026-11-10T22:00:00.000Z".to_owned(), false)
        ]
    );
    w.advance_to("2026-11-10T14:10:00Z");
    // 20:00 turns warm, so it is no longer among the lowest: still one fewer runs.
    w.change(
        "d_forecast",
        "hour_9",
        "weather",
        "temperature",
        Data::Number(30.0),
    );
    assert_eq!(
        ats(&next(&w, 24), "best"),
        ["2026-11-10T21:00:00.000Z", "2026-11-10T22:00:00.000Z"]
    );
    w.advance_to("2026-11-10T22:59:00Z");
    assert_eq!(
        ran(&w, "best"),
        ["2026-11-10T13:00:00.000Z", "2026-11-10T22:00:00.000Z"]
    );
    assert_eq!(
        left_out(&w, "best"),
        [("2026-11-10T21:00:00.000Z".to_owned(), "skipped by Amy".to_owned())]
    );
}

#[test]
fn the_stretch_after_a_skipped_one_is_untouched() {
    // 36 hours of forecast: this evening's stretch, then the whole next one,
    // whose lowest three in a row are 02:00 to 05:00 UTC.
    let mut temps: Vec<f64> = TEMPS.to_vec();
    temps.extend((0..24).map(|k| if (4..7).contains(&k) { 1.0 } else { 20.0 }));
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &temps);
    w.put(best(3, true));
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T20:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    let plan = next(&w, 48);
    assert_eq!(
        plan.iter()
            .map(|m| (format_rfc3339(m.at), m.skipped))
            .collect::<Vec<_>>(),
        [
            ("2026-11-10T20:00:00.000Z".to_owned(), true),
            ("2026-11-11T03:00:00.000Z".to_owned(), false)
        ]
    );
    w.advance_to("2026-11-11T22:59:00Z");
    assert_eq!(ran(&w, "best"), ["2026-11-11T03:00:00.000Z"]);
    assert!(w.engine.skips().is_empty(), "gone once its stretch ended");
}

#[test]
fn a_skip_names_the_nearest_moment_and_is_taken_back_alone() {
    // 07:00 and 07:02 in London.
    let mut w = World::new("2026-11-26T06:00:00Z");
    w.put(rule(
        "two",
        json!([{ "id": "a", "kind": "time", "at": "07:00" }, { "id": "b", "kind": "time", "at": "07:02" }]),
        lamp_on(),
    ));
    let (s, _) = w
        .engine
        .add_skip(&w.home, w.now, "two", ms("2026-11-26T07:01:00Z"), "u_amy", &amy())
        .unwrap();
    // As near to both: the earlier, stored at its own moment.
    assert_eq!(format_rfc3339(s.at), "2026-11-26T07:00:00.000Z");
    let marks = |w: &World| next(w, 3).iter().map(|m| m.skipped).collect::<Vec<_>>();
    assert_eq!(marks(&w), [true, false]);
    w.engine
        .add_skip(&w.home, w.now, "two", ms("2026-11-26T07:02:00Z"), "u_amy", &amy())
        .unwrap();
    assert_eq!(marks(&w), [true, true]);
    // Taking back at 07:01 takes back the nearer one alone.
    let gone = w
        .engine
        .remove_skip(&w.home, w.now, "two", ms("2026-11-26T07:01:00Z"))
        .unwrap();
    assert_eq!(format_rfc3339(gone.at), "2026-11-26T07:00:00.000Z");
    assert_eq!(marks(&w), [false, true]);
    w.advance_to("2026-11-26T07:30:00Z");
    assert_eq!(ran(&w, "two"), ["2026-11-26T07:00:00.000Z"]);
    assert_eq!(left_out(&w, "two").len(), 1);
}

#[test]
fn a_paused_home_says_so_rather_than_skipped() {
    let mut w = World::new("2026-11-26T12:00:00Z");
    w.put(rule(
        "charge",
        json!([{ "id": "t", "kind": "time", "at": "01:00" }]),
        lamp_on(),
    ));
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "charge",
            ms("2026-11-27T01:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    w.engine.set_paused(Some("paused for the test".into()), w.now);
    w.advance_to("2026-11-27T01:30:00Z");
    assert_eq!(
        left_out(&w, "charge"),
        [(
            "2026-11-27T01:00:00.000Z".to_owned(),
            "paused for the test".to_owned()
        )]
    );
}

#[test]
fn the_plan_generation_moves_with_what_the_plan_reads() {
    let mut w = World::new("2026-11-10T12:30:00Z");
    forecast(&mut w, &TEMPS);
    let mut last = w.engine.plan_generation();
    let mut moved = |w: &World, what: &str| {
        let g = w.engine.plan_generation();
        assert!(g != last, "{what} moves it");
        last = g;
    };
    w.put(best(3, false));
    moved(&w, "a rule saved");
    // Nothing happens for a minute: the plan stands.
    let before = w.engine.plan_generation();
    w.advance(MINUTE);
    assert_eq!(w.engine.plan_generation(), before, "time alone keeps it");
    w.engine
        .add_skip(
            &w.home,
            w.now,
            "best",
            ms("2026-11-10T21:00:00Z"),
            "u_amy",
            &amy(),
        )
        .unwrap();
    moved(&w, "a skip");
    w.change(
        "d_forecast",
        "hour_9",
        "weather",
        "temperature",
        Data::Number(30.0),
    );
    moved(&w, "the forecast");
    w.engine
        .calendars_changed(&w.home, w.now, &["d_family".to_owned()]);
    moved(&w, "a calendar");
    w.engine.time_changed(&w.home, w.now);
    moved(&w, "the home's time");
    w.engine.set_paused(Some("paused".into()), w.now);
    moved(&w, "a pause");
    w.engine.remove(DocKind::Rule, "best").unwrap();
    moved(&w, "a rule removed");
}
