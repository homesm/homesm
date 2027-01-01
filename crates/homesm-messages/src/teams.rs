//! Microsoft Teams through a channel's Workflows webhook (the Workflows
//! app's "Send webhook alerts to a channel", or a flow with the trigger
//! "When a Teams webhook request is received"): an HTTPS address that takes
//! a message with an Adaptive Card. Send only: an answer from a card's
//! button would reach HomeSM only at a public address, so the buttons are
//! written out. Office 365 connectors, the older webhooks, were retired.

use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request};
use serde_json::{Value, json};

use crate::net::{SendError, Sent, from_status, said};
use crate::text::{Importance, Message};

/// Teams takes messages of at most 28 KB.
const MAX_BYTES: usize = 28 * 1024;
const LIMIT: usize = 16 * 1024;

/// The message with its Adaptive Card (1.4).
pub fn payload(m: &Message) -> Value {
    let mut body = Vec::new();
    if let Some(t) = m.title_shown() {
        let mut title =
            json!({ "type": "TextBlock", "text": t, "weight": "Bolder", "size": "Medium", "wrap": true });
        if m.importance == Importance::High {
            title["color"] = json!("Attention");
        }
        body.push(title);
    }
    body.push(json!({ "type": "TextBlock", "text": m.text, "wrap": true }));
    if let Some(w) = m.buttons_written(false) {
        body.push(json!({ "type": "TextBlock", "text": w, "wrap": true, "isSubtle": true }));
    }
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "contentUrl": null,
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": body,
            },
        }],
    })
}

pub async fn send(client: &Client, url: &str, m: &Message) -> Result<Sent, SendError> {
    let mut body = payload(m);
    if body.to_string().len() > MAX_BYTES {
        // Only a text of many characters outside ASCII gets here.
        let short = Message {
            text: crate::text::shorten(&m.text, 2000),
            ..m.clone()
        };
        body = payload(&short);
    }
    let r = client
        .send(&Request::post(url, LIMIT).private().json(&body).accept("*/*"))
        .await
        .map_err(|e| SendError::retry(format!("Teams cannot be reached: {e}")))?;
    if (200..300).contains(&r.status) {
        Ok(Sent::new(None, "the Teams workflow took the message"))
    } else {
        Err(from_status(
            "The Teams workflow",
            &r,
            Some(said(&r.body)),
            now_ms(),
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn an_adaptive_card() {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "The door is open."),
            ("title", "Door"),
            ("importance", "high"),
            ("button_1", "Close"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        let p = payload(&Message::from_args(&args).unwrap());
        let card = &p["attachments"][0]["content"];
        assert_eq!(
            p["attachments"][0]["contentType"],
            "application/vnd.microsoft.card.adaptive"
        );
        assert_eq!(card["body"][0]["color"], "Attention");
        assert_eq!(card["body"][1]["text"], "The door is open.");
        assert_eq!(card["body"][2]["text"], "[Close]");
    }
}
