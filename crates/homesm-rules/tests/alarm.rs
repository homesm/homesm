//! The ready-made rule "Wake up with the home" (the example
//! `wake-up-with-alarm`), on a wake-up alarm's values: it checks against a
//! home with the alarm; the heating runs at the alarm's `ahead`; the waking
//! runs when the alarm begins to ring, not held back by quiet hours, with a
//! fade of 15 minutes in two steps of at most 10, and not again after a
//! snooze; Stop ends what still runs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::Data;
use homesm_base::time::{MINUTE, SECOND};
use homesm_rules::{DocKind, Output};

/// Monday, 06:00 in the home's time zone.
const MORNING: &str = "2026-11-09T05:00:00Z";
const RULE: &str = "wake_up_with_alarm";

/// Amy's alarm, the bedroom's blind, thermostat and speaker, and a voice.
fn bedroom(w: &mut World) {
    w.home.add(
        "d_amy_alarm",
        "Amy's alarm",
        "helper",
        "p_home",
        vec![cap(
            "alarm",
            &["state", "next", "ahead", "why", "snoozed_until", "skip_next"],
        )],
    );
    w.home.add(
        "d_bedroom_blind",
        "Bedroom blind",
        "blind",
        "p_bedroom",
        vec![cap("window_covering", &["position"])],
    );
    w.home.add(
        "d_bedroom_thermostat",
        "Bedroom thermostat",
        "thermostat",
        "p_bedroom",
        vec![with_limits(
            cap("thermostat", &["setpoint", "mode"]),
            "mode",
            None,
            None,
            &["off", "heat"],
        )],
    );
    w.home.add(
        "d_voice",
        "House voice",
        "voice",
        "p_home",
        vec![with_limits(
            cap("speech", &["voice"]),
            "voice",
            None,
            None,
            &["Rachel"],
        )],
    );
    w.home.internet.push("d_voice".into());
    w.home.add(
        "d_bedroom_speaker",
        "Bedroom speaker",
        "speaker",
        "p_bedroom",
        vec![
            with_feature(cap("media_playback", &["state"]), "play_url"),
            cap("volume", &["volume"]),
        ],
    );
    w.preset("d_amy_alarm", "main", "alarm", "state", Data::Text("off".into()));
    w.preset(
        "d_amy_alarm",
        "main",
        "alarm",
        "ahead",
        Data::Text("2026-11-09T05:30:00.000Z".into()),
    );
}

fn state(w: &mut World, s: &str) {
    w.change("d_amy_alarm", "main", "alarm", "state", Data::Text(s.into()));
}

fn says(w: &World) -> usize {
    w.log.iter().filter(|o| matches!(o, Output::Say { .. })).count()
}

/// The commands to the bedroom's light: (command, level, transition).
fn light(sent: &[Sent]) -> Vec<(String, Option<Data>, Option<Data>)> {
    sent.iter()
        .filter(|s| s.device == "d_bedside_lamp")
        .map(|s| {
            (
                format!("{}.{}", s.capability, s.command),
                s.args.get("level").cloned(),
                s.args.get("transition").cloned(),
            )
        })
        .collect()
}

fn ready() -> World {
    let mut w = World::new(MORNING);
    bedroom(&mut w);
    w.put(example("wake-up-with-alarm.rule.json"));
    let st = w.engine.state(DocKind::Rule, RULE).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    w
}

#[test]
fn the_heating_runs_at_the_alarms_ahead() {
    let mut w = ready();
    w.advance_to("2026-11-09T05:29:00Z");
    assert!(w.confirm_all().is_empty());
    w.advance_to("2026-11-09T05:31:00Z");
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        (
            sent[0].device.as_str(),
            sent[0].capability.as_str(),
            sent[0].command.as_str()
        ),
        ("d_bedroom_thermostat", "thermostat", "set_setpoint")
    );
    // The next morning's.
    w.change(
        "d_amy_alarm",
        "main",
        "alarm",
        "ahead",
        Data::Text("2026-11-10T05:30:00.000Z".into()),
    );
    w.advance_to("2026-11-10T05:31:00Z");
    assert_eq!(w.confirm_all().len(), 1);
}

#[test]
fn the_waking_runs_at_the_ring_not_after_a_snooze_and_stop_ends_it() {
    let mut w = ready();
    w.advance_to("2026-11-09T06:00:00Z");
    w.confirm_all();
    state(&mut w, "ringing");
    let sent = w.confirm_all();
    assert!(
        sent.iter().all(|s| s.ignores_quiet_hours),
        "not held back by quiet hours"
    );
    let pct = |n: f64| Some(Data::Number(n));
    let half = Some(Data::Text("PT7M30S".into()));
    assert_eq!(
        light(&sent),
        vec![
            ("level.set_level".into(), pct(1.0), None),
            ("onoff.turn_on".into(), None, None),
            ("color_temperature.set_color_temperature".into(), None, None),
            ("level.set_level".into(), pct(40.0), half.clone()),
        ],
        "from warm white, the first of two steps"
    );
    assert!(
        sent.iter()
            .any(|s| s.device == "d_bedroom_blind" && s.command == "open")
    );
    assert_eq!(says(&w), 1, "good morning");
    // A snooze and the ring again do not start it again.
    state(&mut w, "snoozed");
    state(&mut w, "ringing");
    assert!(w.confirm_all().is_empty());
    assert_eq!(says(&w), 1);
    // The second step after the first.
    w.advance(7 * MINUTE + 31 * SECOND);
    assert_eq!(
        light(&w.confirm_all()),
        vec![("level.set_level".into(), pct(80.0), half)]
    );
    // Stop: what still runs ends.
    let mut w = ready();
    w.advance_to("2026-11-09T06:00:00Z");
    w.confirm_all();
    state(&mut w, "ringing");
    w.confirm_all();
    w.advance(MINUTE);
    state(&mut w, "off");
    w.advance(10 * MINUTE);
    assert!(light(&w.confirm_all()).is_empty(), "no second step after Stop");
    assert!(
        w.traces(DocKind::Rule, RULE)
            .iter()
            .any(|t| t.result == "stopped"),
        "{:?}",
        w.traces(DocKind::Rule, RULE)
            .iter()
            .map(|t| t.result.clone())
            .collect::<Vec<_>>()
    );
}
