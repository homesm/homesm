//! Slack (api.slack.com), in one of two ways:
//!
//! - **A Slack app with a bot token** (`xoxb-…`, scope `chat:write`) and an
//!   app-level token (`xapp-…`, scope `connections:write`) with Socket Mode
//!   and interactivity on. Messages go out with `chat.postMessage` as blocks,
//!   with buttons; a press comes back over Socket Mode, a WebSocket the
//!   module opens to Slack (`apps.connections.open`), so no public address
//!   is needed. The module acknowledges each envelope, reports the answer,
//!   and replaces the buttons with who answered (`chat.update`).
//! - **An incoming webhook**: send only, the buttons written out.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as Ws;

use crate::net::{SendError, Sent, from_status, listen_pause, said};
use crate::text::{Buttons, Message, shorten};
use crate::{Incoming, Listener};

pub const API: &str = "https://slack.com/api";
/// A section block's longest text, and a header's.
const MAX_SECTION: usize = 3000;
const MAX_HEADER: usize = 150;
const LIMIT: usize = 64 * 1024;
/// The block that holds the buttons, so a press's message can lose them.
const ACTIONS: &str = "homesm_answer";
/// With nothing from Slack for this long, the module pings; without a pong
/// within the same time again, it connects anew.
const QUIET: Duration = Duration::from_secs(180);
/// The longest frame taken from Slack.
const MAX_FRAME: usize = 256 * 1024;

/// `&`, `<` and `>` as Slack's text wants them.
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The blocks of a message: the title as a header, the text in sections,
/// and the buttons, each carrying its number and the message's reference.
pub fn blocks(m: &Message, buttons: bool) -> Value {
    let mut out = Vec::new();
    if let Some(t) = m.title_shown() {
        out.push(json!({ "type": "header", "text": { "type": "plain_text", "text": shorten(&t, MAX_HEADER), "emoji": true } }));
    }
    let mut text = escape(&m.text);
    if !buttons && let Some(w) = m.buttons_written(false) {
        text.push_str("\n\n");
        text.push_str(&escape(&w));
    }
    let chars: Vec<char> = text.chars().collect();
    for chunk in chars.chunks(MAX_SECTION) {
        out.push(json!({ "type": "section", "text": { "type": "mrkdwn", "text": chunk.iter().collect::<String>() } }));
    }
    if buttons && !m.buttons.is_empty() {
        let elements: Vec<Value> = m
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                json!({ "type": "button", "text": { "type": "plain_text", "text": b, "emoji": true },
                        "action_id": format!("answer_{}", i + 1), "value": format!("{}|{}", i + 1, m.reference) })
            })
            .collect();
        out.push(json!({ "type": "actions", "block_id": ACTIONS, "elements": elements }));
    }
    json!(out)
}

/// The plain text beside the blocks, for notifications and screen readers.
fn fallback(m: &Message) -> String {
    shorten(&m.plain(Buttons::Written), 4000)
}

fn api_request(api: &str, method: &str, token: &str, body: &Value) -> Request {
    Request::post(format!("{api}/{method}"), LIMIT)
        .header("authorization", format!("Bearer {token}"))
        .body("application/json; charset=utf-8", body.to_string().into_bytes())
}

/// What the Web API said: the whole answer when `ok`, else Slack's error.
fn ok_or_error(r: &homesm_modkit::https::Response) -> Result<Value, String> {
    let v = r.json().unwrap_or(Value::Null);
    if v["ok"] == json!(true) {
        Ok(v)
    } else {
        Err(v["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| said(&r.body)))
    }
}

/// The workspace's name, which checks the bot token.
pub async fn auth_test(client: &Client, api: &str, token: &str) -> Result<String, String> {
    let r = client
        .send(&api_request(api, "auth.test", token, &json!({})))
        .await
        .map_err(|e| format!("Slack cannot be reached: {e}"))?;
    match ok_or_error(&r) {
        Ok(v) => Ok(v["team"].as_str().unwrap_or("Slack").to_owned()),
        Err(e) if e == "invalid_auth" || e == "not_authed" || e == "account_inactive" => {
            Err("Slack did not accept the bot token. Copy it again from the app's OAuth page.".into())
        }
        Err(e) => Err(format!("Slack refused: {e}")),
    }
}

/// Sends a message as the bot; the answer names the channel's id.
pub async fn post(
    client: &Client,
    api: &str,
    token: &str,
    channel: &str,
    m: &Message,
) -> Result<(Sent, String), SendError> {
    let body = json!({ "channel": channel, "text": fallback(m), "blocks": blocks(m, true),
                       "unfurl_links": false, "unfurl_media": false });
    let r = client
        .send(&api_request(api, "chat.postMessage", token, &body))
        .await
        .map_err(|e| SendError::retry(format!("Slack cannot be reached: {e}")))?;
    if r.status != 200 {
        return Err(from_status("Slack", &r, Some(said(&r.body)), now_ms()));
    }
    match ok_or_error(&r) {
        Ok(v) => {
            let ts = v["ts"].as_str().map(str::to_owned);
            let id = v["channel"].as_str().unwrap_or(channel).to_owned();
            Ok((Sent::new(ts, "Slack took the message"), id))
        }
        Err(e) if e == "ratelimited" => Err(SendError::Retry {
            after_ms: r.retry_after_ms(now_ms()),
            why: "Slack asks to wait (too many messages)".into(),
        }),
        Err(e) if e == "not_in_channel" => Err(SendError::Refused(
            "the bot is not in this channel: invite it with /invite @<the app's name>".into(),
        )),
        Err(e) => Err(SendError::Refused(format!("Slack refused the message: {e}"))),
    }
}

/// Sends a message through an incoming webhook.
pub async fn post_webhook(client: &Client, url: &str, m: &Message) -> Result<Sent, SendError> {
    let body = json!({ "text": fallback(m), "blocks": blocks(m, false), "unfurl_links": false });
    let r = client
        .send(&Request::post(url, LIMIT).private().json(&body).accept("*/*"))
        .await
        .map_err(|e| SendError::retry(format!("Slack cannot be reached: {e}")))?;
    if r.status == 200 {
        Ok(Sent::new(None, "Slack took the message"))
    } else {
        Err(from_status("Slack", &r, Some(said(&r.body)), now_ms()))
    }
}

/// After a press: the buttons give way to who answered.
pub async fn mark_answered(client: &Client, api: &str, token: &str, p: &Press) {
    let mut blocks: Vec<Value> = p
        .blocks
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b["block_id"] != json!(ACTIONS))
        .collect();
    blocks.push(json!({ "type": "context", "elements": [
        { "type": "mrkdwn", "text": format!("\u{2713} *{}* \u{2014} {}", escape(&p.label), escape(&p.by)) } ] }));
    let body = json!({ "channel": p.channel, "ts": p.ts, "blocks": blocks, "text": p.label });
    let _ = client.send(&api_request(api, "chat.update", token, &body)).await;
}

/// A button pressed in Slack.
#[derive(Debug, Clone, PartialEq)]
pub struct Press {
    pub channel: String,
    pub ts: String,
    pub button: usize,
    pub reference: String,
    pub label: String,
    pub by: String,
    /// The message's blocks, to show who answered in place of the buttons.
    pub blocks: Value,
}

/// What an envelope of Socket Mode means.
#[derive(Debug, Clone, PartialEq)]
pub enum Envelope {
    Hello,
    /// Slack will close this connection: connect anew.
    Disconnect,
    /// Something to acknowledge, maybe a press.
    Event {
        id: String,
        press: Option<Box<Press>>,
    },
    Other,
}

pub fn envelope(text: &str) -> Envelope {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Envelope::Other;
    };
    match v["type"].as_str() {
        Some("hello") => return Envelope::Hello,
        Some("disconnect") => return Envelope::Disconnect,
        _ => {}
    }
    let Some(id) = v["envelope_id"].as_str() else {
        return Envelope::Other;
    };
    let p = &v["payload"];
    let press = (v["type"] == json!("interactive") && p["type"] == json!("block_actions"))
        .then(|| {
            let a = p["actions"].as_array()?.first()?;
            let (n, reference) = a["value"].as_str()?.split_once('|')?;
            let button: usize = n.parse().ok().filter(|n| (1..=3).contains(n))?;
            let user = &p["user"];
            let by = user["name"]
                .as_str()
                .or(user["username"].as_str())
                .or(user["id"].as_str())
                .unwrap_or_default()
                .to_owned();
            Some(Box::new(Press {
                channel: p["channel"]["id"]
                    .as_str()
                    .or(p["container"]["channel_id"].as_str())?
                    .to_owned(),
                ts: p["container"]["message_ts"]
                    .as_str()
                    .or(p["message"]["ts"].as_str())?
                    .to_owned(),
                button,
                reference: reference.to_owned(),
                label: a["text"]["text"].as_str().unwrap_or_default().to_owned(),
                by,
                blocks: p["message"]["blocks"].clone(),
            }))
        })
        .flatten();
    Envelope::Event {
        id: id.to_owned(),
        press,
    }
}

/// The address of a new Socket Mode connection.
async fn open(client: &Client, api: &str, app_token: &str) -> Result<String, (bool, String)> {
    let req = Request::post(format!("{api}/apps.connections.open"), LIMIT)
        .header("authorization", format!("Bearer {app_token}"))
        .body("application/x-www-form-urlencoded", Vec::new());
    let r = client
        .send(&req)
        .await
        .map_err(|e| (false, format!("Slack cannot be reached: {e}")))?;
    match ok_or_error(&r) {
        Ok(v) => v["url"]
            .as_str()
            .map(str::to_owned)
            .ok_or((false, "Slack gave no address for Socket Mode".into())),
        Err(e) if e == "invalid_auth" || e == "not_authed" || e == "not_allowed_token_type" => Err((
            true,
            "Slack did not accept the app-level token (xapp-…, with connections:write)".into(),
        )),
        Err(e) => Err((false, format!("Slack refused Socket Mode: {e}"))),
    }
}

/// Checks the app-level token by asking for a connection's address.
pub async fn check_app_token(client: &Client, api: &str, app_token: &str) -> Result<(), String> {
    open(client, api, app_token).await.map(|_| ()).map_err(|(_, e)| e)
}

/// Keeps a Socket Mode connection open and passes presses to the module.
pub async fn listen(
    client: Arc<Client>,
    api: String,
    app_token: String,
    key: String,
    tx: mpsc::Sender<Incoming>,
) {
    let mut failures = 0usize;
    loop {
        let problem = match connection(&client, &api, &app_token, &key, &tx).await {
            Ok(()) => {
                failures = 0;
                None
            }
            Err((refused, e)) => {
                failures += 1;
                Some((refused, e))
            }
        };
        let pause = match &problem {
            Some((true, _)) => Duration::from_secs(crate::net::REFUSED_RETRY_S),
            Some(_) => listen_pause(failures),
            None => Duration::from_secs(1),
        };
        if let Some((_, e)) = problem {
            let _ = tx
                .send(Incoming::Listening {
                    key: key.clone(),
                    problem: Some(e),
                })
                .await;
        }
        tokio::time::sleep(pause).await;
    }
}

async fn connection(
    client: &Client,
    api: &str,
    app_token: &str,
    key: &str,
    tx: &mpsc::Sender<Incoming>,
) -> Result<(), (bool, String)> {
    let url = open(client, api, app_token).await?;
    let stream = client.connect(&url).await.map_err(|e| (false, e))?;
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    let (mut ws, _) = tokio_tungstenite::client_async_with_config(url.as_str(), stream, Some(config))
        .await
        .map_err(|e| (false, format!("Socket Mode could not be opened: {e}")))?;
    let mut pinged = false;
    loop {
        let next = tokio::time::timeout(QUIET, ws.next()).await;
        let msg = match next {
            Err(_) if pinged => return Err((false, "Slack stopped answering on Socket Mode".into())),
            Err(_) => {
                pinged = true;
                ws.send(Ws::Ping(Vec::new().into()))
                    .await
                    .map_err(|e| (false, e.to_string()))?;
                continue;
            }
            Ok(None) => return Ok(()),
            Ok(Some(Err(e))) => return Err((false, format!("Socket Mode broke off: {e}"))),
            Ok(Some(Ok(m))) => m,
        };
        pinged = false;
        let text = match msg {
            Ws::Text(t) => t.to_string(),
            Ws::Close(_) => return Ok(()),
            _ => continue,
        };
        match envelope(&text) {
            Envelope::Hello => {
                let _ = tx
                    .send(Incoming::Listening {
                        key: key.to_owned(),
                        problem: None,
                    })
                    .await;
            }
            Envelope::Disconnect => return Ok(()),
            Envelope::Event { id, press } => {
                ws.send(Ws::text(json!({ "envelope_id": id }).to_string()))
                    .await
                    .map_err(|e| (false, e.to_string()))?;
                if let Some(p) = press {
                    let _ = tx
                        .send(Incoming::Heard {
                            listener: Listener::Slack(key.to_owned()),
                            event: crate::Heard::Slack(p),
                        })
                        .await;
                }
            }
            Envelope::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn blocks_and_presses() {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "Water <under> the sink & more"),
            ("title", "Leak"),
            ("importance", "high"),
            ("button_1", "Seen"),
            ("reference", "n_1"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        let m = Message::from_args(&args).unwrap();
        let b = blocks(&m, true);
        assert_eq!(b[0]["type"], "header");
        assert_eq!(b[1]["text"]["text"], "Water &lt;under&gt; the sink &amp; more");
        assert_eq!(b[2]["elements"][0]["value"], "1|n_1");
        let w = blocks(&m, false);
        assert_eq!(w.as_array().unwrap().len(), 2, "no buttons through a webhook");
        assert!(w[1]["text"]["text"].as_str().unwrap().ends_with("[Seen]"));
        let env = json!({"envelope_id": "e1", "type": "interactive", "accepts_response_payload": false,
            "payload": {"type": "block_actions", "user": {"id": "U1", "username": "amy", "name": "amy"},
                "container": {"type": "message", "message_ts": "171.0001", "channel_id": "C1"},
                "channel": {"id": "C1", "name": "home"}, "message": {"ts": "171.0001", "blocks": b},
                "actions": [{"action_id": "answer_1", "block_id": ACTIONS, "value": "1|n_1", "type": "button",
                             "text": {"type": "plain_text", "text": "Seen"}}]}});
        match envelope(&env.to_string()) {
            Envelope::Event { id, press: Some(p) } => {
                assert_eq!(id, "e1");
                assert_eq!(
                    (p.channel.as_str(), p.ts.as_str(), p.button),
                    ("C1", "171.0001", 1)
                );
                assert_eq!(
                    (p.reference.as_str(), p.label.as_str(), p.by.as_str()),
                    ("n_1", "Seen", "amy")
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            envelope(r#"{"type":"hello","num_connections":1}"#),
            Envelope::Hello
        );
        assert_eq!(
            envelope(r#"{"type":"disconnect","reason":"refresh_requested"}"#),
            Envelope::Disconnect
        );
        assert_eq!(
            envelope(r#"{"envelope_id":"e2","type":"events_api","payload":{}}"#),
            Envelope::Event {
                id: "e2".into(),
                press: None
            }
        );
    }
}
