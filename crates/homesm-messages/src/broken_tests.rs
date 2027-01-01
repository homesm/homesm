//! Broken input never ends the module: answers and events of the message
//! services, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::Value;

use crate::{net, ntfy, pushover, slack, telegram, text, webhook};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const PRESS: &str = r#"{"type":"interactive","envelope_id":"e1","payload":{"type":"block_actions","user":{"id":"U1","username":"amy","name":"amy"},"container":{"message_ts":"1.2","channel_id":"C1"},"channel":{"id":"C1"},"message":{"ts":"1.2","blocks":[{"type":"section"}]},"actions":[{"value":"2|k1","text":{"text":"Yes €"}}]}}"#;

#[test]
fn events_of_chats() {
    let seeds = [
        PRESS,
        r#"{"update_id":7,"callback_query":{"id":"9","data":"1|a1b2","from":{"first_name":"Amy","last_name":"€"},"message":{"message_id":5,"chat":{"id":-100}}}}"#,
        r#"{"update_id":8,"message":{"message_id":6,"chat":{"id":42,"title":"Home"},"from":{"username":"amy"},"text":"/lights@homesm_bot  on now","reply_to_message":{"message_id":3}}}"#,
        r#"{"time":1795000000,"event":"message","topic":"t","message":"abcdefghijkl|2"}"#,
        r#"{"status":1,"acknowledged":1,"acknowledged_by_device":"phone €","expired":0}"#,
    ];
    broken::json("a chat's event", &seeds, 12_000, |t| {
        slack::envelope(t);
        ntfy::read_line(t.as_bytes());
        net::said(t.as_bytes());
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            telegram::event(&v);
            pushover::read_receipt(&v);
        }
    });
}

#[test]
fn words() {
    let seeds = [
        "/start x",
        "1|a1b2",
        "Yes, please €",
        "X-Key: value",
        "2",
        "[1] Yes",
    ];
    let buttons = ["Yes".to_owned(), "Nein, später €".to_owned()];
    broken::text("a chat's words", &seeds, 20_000, |t| {
        telegram::parse_callback(t);
        ntfy::parse_answer(t);
        ntfy::header_text(t);
        text::button_of_reply(t, &buttons);
        for max in [0, 1, 5, 200] {
            text::shorten(t, max);
            text::shorten_bytes(t, max);
        }
        text::html(t);
        slack::escape(t);
        webhook::parse_header(t);
        pushover::devices(t);
    });
}

/// A service that names no time or one far ahead is asked again within the
/// hour, and never without a break.
#[test]
fn a_named_pause_is_a_second_to_an_hour() {
    for (asked, s) in [(i64::MIN, 1), (0, 1), (5_000, 5), (i64::MAX, 3_600)] {
        assert_eq!(net::asked_pause(asked).as_secs(), s);
    }
}
