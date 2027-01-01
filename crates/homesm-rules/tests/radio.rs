//! Internet radio in rules: the example `radio-in-the-morning` checks
//! against a home with the online module's radio and a kitchen speaker that
//! plays addresses, is marked as needing the internet, and plays on the
//! speaker the address the station's `tune` gave, through the commands a
//! module carries out.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Data, Outcome};
use homesm_rules::{DeviceInfo, PartInfo};

const STATION: &str = "s_abcdef012345467889abcdef";
const LISTED: &str = "http://radio.example:8000/high";
const TUNED: &str = "http://radio.example:8000/high-moved";

fn radio_home(w: &mut World) {
    w.home.devices.insert(
        "d_radio".into(),
        DeviceInfo {
            id: "d_radio".into(),
            name: "Radio".into(),
            kind: "radio".into(),
            place: Some("p_home".into()),
            parts: vec![PartInfo {
                id: STATION.into(),
                kind: None,
                capabilities: vec![cap("radio_station", &["url", "codec", "bitrate"])],
            }],
            online: true,
            firmware_too_old: false,
        },
    );
    w.home.add(
        "d_kitchen_speaker",
        "Kitchen speaker",
        "speaker",
        "p_kitchen",
        vec![
            with_feature(cap("media_playback", &["state"]), "play_url"),
            cap("volume", &["volume"]),
        ],
    );
    w.home.internet.push("d_radio".into());
    w.preset(
        "d_radio",
        STATION,
        "radio_station",
        "url",
        Data::Text(LISTED.into()),
    );
    w.home.person_home("u_amy", true);
}

#[test]
fn a_rule_plays_the_address_a_station_was_tuned_to() {
    let mut w = World::new("2026-11-09T06:59:00Z");
    radio_home(&mut w);
    let doc = w.put(example("radio-in-the-morning.rule.json"));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet, "the station comes from the internet");

    // Monday 07:00 in London: the volume, then the station is tuned in.
    w.advance_to("2026-11-09T07:00:01Z");
    let sent = w.sent();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        ["d_kitchen_speaker.volume.set_volume"]
    );
    w.outcome(&sent[0].op, Outcome::Confirmed);
    let sent = w.sent();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        ["d_radio.radio_station.tune"]
    );
    assert_eq!(sent[0].part, STATION);
    assert!(sent[0].args.is_empty());
    // The module reports the address the directory gave, then confirms.
    w.change_by(
        "d_radio",
        STATION,
        "radio_station",
        "url",
        Data::Text(TUNED.into()),
        Some(sent[0].cause.clone()),
    );
    w.outcome(&sent[0].op, Outcome::Confirmed);
    let sent = w.sent();
    assert_eq!(
        sent.iter().map(short).collect::<Vec<_>>(),
        ["d_kitchen_speaker.media_playback.play_url"]
    );
    assert_eq!(sent[0].args.get("url"), Some(&Data::Text(TUNED.into())));
    w.outcome(&sent[0].op, Outcome::Confirmed);
    assert_eq!(
        w.ended(),
        [("radio_in_the_morning".to_owned(), "finished".to_owned())]
    );
}

#[test]
fn without_the_directory_the_last_address_is_played() {
    let mut w = World::new("2026-11-09T06:59:00Z");
    radio_home(&mut w);
    w.put(example("radio-in-the-morning.rule.json"));
    w.advance_to("2026-11-09T07:00:01Z");
    let sent = w.sent();
    w.outcome(&sent[0].op, Outcome::Confirmed);
    let sent = w.sent();
    // radio-browser.info cannot be reached: tune fails, the run goes on.
    w.outcome(&sent[0].op, Outcome::Failed);
    let sent = w.sent();
    assert_eq!(sent[0].args.get("url"), Some(&Data::Text(LISTED.into())));
    w.outcome(&sent[0].op, Outcome::Confirmed);
    assert_eq!(
        w.ended(),
        [(
            "radio_in_the_morning".to_owned(),
            "finished_with_problems".to_owned()
        )]
    );
    let trace = w.last_trace("radio_in_the_morning");
    assert_eq!(trace.steps.len(), 3);
}
