//! A rule that sends a message to a channel outside HomeSM (a Telegram
//! chat) with buttons, waits for the answer, and acts on it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_base::{Data, Outcome};
use homesm_rules::DocKind;

fn channel_home(w: &mut World) {
    w.home.add(
        "d_garage_door",
        "Garage door sensor",
        "contact_sensor",
        "p_garden",
        vec![cap("contact", &["open"])],
    );
    w.home.add(
        "d_garage_opener",
        "Garage door",
        "garage_door",
        "p_garden",
        vec![cap("window_covering", &["position"])],
    );
    w.home.add(
        "d_family_telegram",
        "Family chat",
        "message_channel",
        "p_home",
        vec![with_feature(
            with_feature(cap("messaging", &[]), "buttons"),
            "replies",
        )],
    );
    w.home.internet.push("d_family_telegram".into());
}

#[test]
fn a_message_with_buttons_and_its_answer() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    channel_home(&mut w);
    let doc = w.put(example("garage-open-telegram.rule.json"));
    let st = w.engine.state(doc.kind(), doc.id()).unwrap();
    assert!(st.problems.is_empty(), "{:#?}", st.problems);
    assert!(st.needs_internet, "a message channel's module needs the internet");
    w.preset("d_garage_door", "main", "contact", "open", Data::Bool(false));
    w.change("d_garage_door", "main", "contact", "open", Data::Bool(true));
    assert!(w.sent().is_empty(), "nothing before 15 minutes");
    w.advance(15 * 60_000 + 1);
    let sent = w.confirm_all();
    assert_eq!(sent.len(), 1, "{sent:#?}");
    let s = &sent[0];
    assert_eq!(
        (s.device.as_str(), s.capability.as_str(), s.command.as_str()),
        ("d_family_telegram", "messaging", "send")
    );
    assert_eq!(s.args["button_1"], Data::Text("Close it".into()));
    assert_eq!(s.args["importance"], Data::Text("high".into()));
    assert_eq!(s.args["reference"], Data::Text("garage".into()));
    // An answer to another message, and the other button, do nothing.
    w.event(
        "d_family_telegram",
        "main",
        "messaging",
        "answered",
        &[
            ("button", Data::Number(1.0)),
            ("text", Data::Text("Close it".into())),
            ("by", Data::Text("Amy".into())),
            ("reference", Data::Text("other".into())),
        ],
    );
    w.event(
        "d_family_telegram",
        "main",
        "messaging",
        "answered",
        &[
            ("button", Data::Number(2.0)),
            ("text", Data::Text("Leave it".into())),
            ("by", Data::Text("Bo".into())),
            ("reference", Data::Text("garage".into())),
        ],
    );
    assert!(w.sent().is_empty());
    w.event(
        "d_family_telegram",
        "main",
        "messaging",
        "answered",
        &[
            ("button", Data::Number(1.0)),
            ("text", Data::Text("Close it".into())),
            ("by", Data::Text("Amy".into())),
            ("reference", Data::Text("garage".into())),
        ],
    );
    let sent = w.sent();
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(
        (sent[0].device.as_str(), sent[0].command.as_str()),
        ("d_garage_opener", "close")
    );
    w.outcome(&sent[0].op, Outcome::Confirmed);
    let trace = w.last_trace("garage_open_telegram");
    assert_eq!(trace.result, "finished", "{trace:#?}");
    assert_eq!(w.engine.list(DocKind::Rule).len(), 1);
}
