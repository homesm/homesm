//! Telegram's Bot API (core.telegram.org/bots/api): a bot the person makes
//! with BotFather. Messages go out with `sendMessage` (HTML, buttons as an
//! inline keyboard whose callback data carries the button and the
//! message's reference), or with a picture as `sendPhoto` with the message
//! as its caption where it fits; presses, replies and `/start` come back through
//! `getUpdates`, a long poll: one request held open for up to 50 s and
//! answered as soon as there is something. That is the one way to hear a
//! bot without a public address (the other, a webhook, needs one), and it
//! is not polling in the sense HomeSM avoids: nothing is asked again until
//! the held request ends.

use std::time::Duration;

use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request};
use serde_json::{Value, json};

use crate::net::{Form, SendError, Sent, from_status, said};
use crate::text::{Importance, Message, html, shorten};

pub const API: &str = "https://api.telegram.org";
/// Telegram's longest message, in characters.
pub const MAX_TEXT: usize = 4096;
/// Telegram's longest caption of a photo, in characters.
pub const MAX_CAPTION: usize = 1024;
/// Telegram's longest callback data, in bytes.
const MAX_CALLBACK: usize = 64;
/// Characters of what follows a command's word that are passed on.
pub const MAX_ARGS: usize = 1000;
/// How long a `getUpdates` request is held, and how long it may take.
pub const HOLD_S: u64 = 50;
const POLL_TIMEOUT: Duration = Duration::from_secs(HOLD_S + 15);
const LIMIT: usize = 64 * 1024;
/// Updates in one answer of `getUpdates`.
const UPDATES: u32 = 50;

fn request(api: &str, token: &str, method: &str, body: &Value) -> Request {
    Request::post(format!("{api}/bot{token}/{method}"), LIMIT)
        .private()
        .json(body)
}

/// What Telegram said: `result`, or why not.
fn answer(r: &homesm_modkit::https::Response) -> Result<Value, (Option<i64>, String)> {
    let v = r.json().unwrap_or(Value::Null);
    if v["ok"] == json!(true) {
        return Ok(v["result"].clone());
    }
    let text = v["description"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| said(&r.body));
    let retry = v["parameters"]["retry_after"]
        .as_i64()
        .map(|s| s.saturating_mul(1000));
    Err((retry, text))
}

fn send_error(r: &homesm_modkit::https::Response) -> SendError {
    match answer(r) {
        Ok(_) => SendError::Refused("Telegram answered strangely".into()),
        Err((retry, text)) => {
            if r.status == 429 {
                SendError::Retry {
                    after_ms: retry.or_else(|| r.retry_after_ms(now_ms())),
                    why: format!("Telegram asks to wait: {text}"),
                }
            } else {
                from_status("Telegram", r, Some(text), now_ms())
            }
        }
    }
}

/// The bot's user name, which checks the token.
pub async fn get_me(client: &Client, api: &str, token: &str) -> Result<String, String> {
    let r = client
        .send(&request(api, token, "getMe", &json!({})))
        .await
        .map_err(|e| format!("Telegram cannot be reached: {e}"))?;
    match answer(&r) {
        Ok(me) => me["username"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Telegram answered strangely".to_owned()),
        Err((_, _)) if r.status == 401 || r.status == 404 => {
            Err("Telegram did not accept this token. Copy it again from BotFather.".into())
        }
        Err((_, text)) => Err(format!("Telegram refused: {text}")),
    }
}

/// The callback data of a button: its number and the message's reference,
/// when they fit Telegram's 64 bytes.
pub fn callback_data(n: usize, reference: &str) -> String {
    let full = format!("{n}|{reference}");
    if full.len() <= MAX_CALLBACK {
        full
    } else {
        format!("{n}|")
    }
}

/// A button's number and the reference it carries (empty when it did not fit).
pub fn parse_callback(data: &str) -> Option<(usize, String)> {
    let (n, reference) = data.split_once('|')?;
    let n: usize = n.parse().ok()?;
    (1..=3).contains(&n).then(|| (n, reference.to_owned()))
}

/// The body of `sendMessage`.
pub fn message_body(chat: i64, m: &Message) -> Value {
    let mut text = String::new();
    if let Some(t) = m.title_shown() {
        text.push_str(&format!("<b>{}</b>\n", html(&t)));
    }
    // The text is cut so that the whole message stays within Telegram's
    // 4,096 characters (the title is at most 200, its marks a few more).
    text.push_str(&html(&shorten(&m.text, MAX_TEXT - 300)));
    let mut body = json!({
        "chat_id": chat,
        "text": text,
        "parse_mode": "HTML",
        "link_preview_options": { "is_disabled": true },
    });
    if m.importance == Importance::Low {
        body["disable_notification"] = json!(true);
    }
    if !m.buttons.is_empty() {
        let rows: Vec<Value> = m
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| json!([{ "text": b, "callback_data": callback_data(i + 1, &m.reference) }]))
            .collect();
        body["reply_markup"] = json!({ "inline_keyboard": rows });
    }
    body
}

/// The form of `sendPhoto`: the picture, with the message as its caption
/// (its text, keyboard and silence) when `caption`, else alone.
pub fn photo_form(body: &Value, jpeg: &[u8], caption: bool) -> (String, Vec<u8>) {
    let mut f = Form::new().text("chat_id", &body["chat_id"].to_string());
    if caption {
        f = f
            .text("caption", body["text"].as_str().unwrap_or_default())
            .text("parse_mode", "HTML");
        if !body["reply_markup"].is_null() {
            f = f.text("reply_markup", &body["reply_markup"].to_string());
        }
    }
    if body["disable_notification"] == json!(true) {
        f = f.text("disable_notification", "true");
    }
    f.file("photo", "picture.jpg", "image/jpeg", jpeg).finish()
}

async fn send_photo(
    client: &Client,
    api: &str,
    token: &str,
    form: (String, Vec<u8>),
) -> Result<Option<String>, SendError> {
    let req = Request::post(format!("{api}/bot{token}/sendPhoto"), LIMIT)
        .private()
        .body(form.0, form.1);
    let r = client
        .send(&req)
        .await
        .map_err(|e| SendError::retry(format!("Telegram cannot be reached: {e}")))?;
    if r.status == 200
        && let Ok(v) = answer(&r)
    {
        return Ok(v["message_id"].as_i64().map(|i| i.to_string()));
    }
    Err(send_error(&r))
}

/// Sends a message, with its picture when it has one: one photo with the
/// message as its caption where it fits Telegram's 1,024 characters, else
/// the message and then the photo. A picture Telegram refuses leaves the
/// message without it.
pub async fn send(
    client: &Client,
    api: &str,
    token: &str,
    chat: i64,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    let body = message_body(chat, m);
    let caption = body["text"]
        .as_str()
        .is_some_and(|t| t.chars().count() <= MAX_CAPTION);
    let mut note = String::new();
    if let Some(jpeg) = picture.filter(|_| caption) {
        match send_photo(client, api, token, photo_form(&body, jpeg, true)).await {
            Ok(id) => return Ok(Sent::new(id, "Telegram took the message with its picture")),
            Err(SendError::Refused(why)) => note = format!("; it refused its picture: {why}"),
            Err(e) => return Err(e),
        }
    }
    let r = client
        .send(&request(api, token, "sendMessage", &body))
        .await
        .map_err(|e| SendError::retry(format!("Telegram cannot be reached: {e}")))?;
    if r.status == 200
        && let Ok(v) = answer(&r)
    {
        let id = v["message_id"].as_i64().map(|i| i.to_string());
        if let Some(jpeg) = picture.filter(|_| !caption) {
            note = match send_photo(client, api, token, photo_form(&body, jpeg, false)).await {
                Ok(_) => ", and its picture after it".into(),
                Err(e) => format!("; its picture did not go: {}", e.why()),
            };
        }
        return Ok(Sent::new(id, format!("Telegram took the message{note}")));
    }
    Err(send_error(&r))
}

/// A short text: the welcome after `/start`.
pub async fn say(client: &Client, api: &str, token: &str, chat: i64, text: &str) -> Result<(), String> {
    let r = client
        .send(&request(
            api,
            token,
            "sendMessage",
            &json!({ "chat_id": chat, "text": text }),
        ))
        .await?;
    answer(&r).map(|_| ()).map_err(|(_, t)| t)
}

/// Says that a press was seen, and takes the buttons off the message: a
/// message is answered once.
pub async fn pressed(
    client: &Client,
    api: &str,
    token: &str,
    query: &str,
    chat: i64,
    message: i64,
    label: &str,
) {
    let _ = client
        .send(&request(
            api,
            token,
            "answerCallbackQuery",
            &json!({ "callback_query_id": query, "text": format!("\u{2713} {label}") }),
        ))
        .await;
    let _ = client
        .send(&request(
            api,
            token,
            "editMessageReplyMarkup",
            &json!({ "chat_id": chat, "message_id": message, "reply_markup": { "inline_keyboard": [] } }),
        ))
        .await;
}

/// Who sent something, as Telegram names them: `First Last (@user)`.
fn who(from: &Value) -> String {
    let mut name = [from["first_name"].as_str(), from["last_name"].as_str()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(u) = from["username"].as_str() {
        if name.is_empty() {
            name = format!("@{u}");
        } else {
            name.push_str(&format!(" (@{u})"));
        }
    }
    name
}

/// What an update means for the module.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `/start` in a chat: the chat a set-up flow waits for.
    Start { chat: i64, chat_name: String },
    /// A button was pressed.
    Press {
        query: String,
        chat: i64,
        message: i64,
        button: usize,
        reference: String,
        by: String,
    },
    /// A command of the chat's own, `/lights_off` (`/lights_off@bot` in a
    /// group): its word, in lower case, without the slash; and what follows
    /// it (`/buy milk 2 l`), lines kept, at most [`MAX_ARGS`] characters.
    Command {
        chat: i64,
        word: String,
        args: String,
        by: String,
    },
    /// A message in words, maybe a reply to one of the bot's.
    Words {
        chat: i64,
        reply_to: Option<i64>,
        text: String,
        by: String,
    },
}

/// Reads one update; `None` for what the module does not use.
pub fn event(u: &Value) -> Option<Event> {
    if let Some(q) = u.get("callback_query") {
        let (button, reference) = parse_callback(q["data"].as_str()?)?;
        return Some(Event::Press {
            query: q["id"].as_str()?.to_owned(),
            chat: q["message"]["chat"]["id"].as_i64()?,
            message: q["message"]["message_id"].as_i64()?,
            button,
            reference,
            by: who(&q["from"]),
        });
    }
    let m = u.get("message")?;
    if m["from"]["is_bot"] == json!(true) {
        return None;
    }
    let chat = m["chat"]["id"].as_i64()?;
    let text = m["text"].as_str()?.trim();
    if text == "/start" || text.starts_with("/start ") || text.starts_with("/start@") {
        let c = &m["chat"];
        let chat_name = c["title"].as_str().map(str::to_owned).unwrap_or_else(|| who(c));
        return Some(Event::Start { chat, chat_name });
    }
    if let Some(rest) = text.strip_prefix('/') {
        let end = rest
            .find(|c: char| c == '@' || c.is_whitespace())
            .unwrap_or(rest.len());
        let word = rest[..end].to_ascii_lowercase();
        if (1..=32).contains(&word.len())
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            // After the word: the bot's name in a group, then what it is given.
            let after = &rest[end..];
            let after = match after.strip_prefix('@') {
                Some(bot) => bot.find(char::is_whitespace).map_or("", |i| &bot[i..]),
                None => after,
            };
            return Some(Event::Command {
                chat,
                word,
                args: shorten(after.trim(), MAX_ARGS),
                by: who(&m["from"]),
            });
        }
    }
    Some(Event::Words {
        chat,
        reply_to: m["reply_to_message"]["message_id"].as_i64(),
        text: shorten(text, 200),
        by: who(&m["from"]),
    })
}

/// Why a long poll ended without updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollError {
    /// The token is refused.
    Refused(String),
    /// Another program takes the bot's updates (or it has a webhook).
    Conflict(String),
    /// No connection, an error, too many requests: try again later.
    Again(Option<i64>, String),
}

/// One long poll: the updates from `offset` on, held up to 50 s.
pub async fn updates(
    client: &Client,
    api: &str,
    token: &str,
    offset: Option<i64>,
) -> Result<Vec<Value>, PollError> {
    let mut body =
        json!({ "timeout": HOLD_S, "limit": UPDATES, "allowed_updates": ["message", "callback_query"] });
    if let Some(o) = offset {
        body["offset"] = json!(o);
    }
    let req = request(api, token, "getUpdates", &body).timeout(POLL_TIMEOUT);
    let r = client
        .send(&req)
        .await
        .map_err(|e| PollError::Again(None, format!("Telegram cannot be reached: {e}")))?;
    match (r.status, answer(&r)) {
        (200, Ok(v)) => Ok(v.as_array().cloned().unwrap_or_default()),
        (401 | 404, _) => Err(PollError::Refused(
            "Telegram no longer accepts the bot's token: remove the channel and add it again with a new token".into(),
        )),
        (409, Err((_, text))) => Err(PollError::Conflict(format!(
            "another program takes this bot's messages, or the bot has a webhook ({text}); HomeSM hears no answers until it stops"
        ))),
        (429, Err((retry, text))) => Err(PollError::Again(retry, format!("Telegram asks to wait: {text}"))),
        (s, Err((_, text))) => Err(PollError::Again(None, format!("Telegram answered with an error (HTTP {s}): {text}"))),
        (s, Ok(_)) => Err(PollError::Again(None, format!("Telegram answered strangely (HTTP {s})"))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_message_with_buttons() {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "Hang it <out>."),
            ("title", "Washing & drying"),
            ("importance", "low"),
            ("button_1", "Done"),
            ("button_2", "Later"),
            ("reference", "n_x7c1m0q2ab"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        let m = Message::from_args(&args).unwrap();
        let b = message_body(-1001, &m);
        assert_eq!(b["text"], "<b>Washing &amp; drying</b>\nHang it &lt;out&gt;.");
        assert_eq!(b["disable_notification"], true);
        assert_eq!(
            b["reply_markup"]["inline_keyboard"][1][0]["callback_data"],
            "2|n_x7c1m0q2ab"
        );
        assert_eq!(parse_callback("2|n_x7c1m0q2ab"), Some((2, "n_x7c1m0q2ab".into())));
        assert_eq!(parse_callback("4|x"), None);
        assert_eq!(callback_data(1, &"é".repeat(40)), "1|");
    }

    #[test]
    fn updates_as_events() {
        let start = json!({"update_id": 5, "message": {"message_id": 1, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
            "chat": {"id": 7, "type": "private", "first_name": "Amy", "last_name": "Brown", "username": "amy_n"}, "text": "/start"}});
        assert_eq!(
            event(&start),
            Some(Event::Start {
                chat: 7,
                chat_name: "Amy Brown (@amy_n)".into()
            })
        );
        let group = json!({"update_id": 6, "message": {"message_id": 2, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
            "chat": {"id": -100, "type": "group", "title": "Family"}, "text": "/start@home_bot"}});
        assert_eq!(
            event(&group),
            Some(Event::Start {
                chat: -100,
                chat_name: "Family".into()
            })
        );
        let press = json!({"update_id": 7, "callback_query": {"id": "q1", "from": {"id": 7, "first_name": "Amy", "username": "amy_n"},
            "message": {"message_id": 42, "chat": {"id": -100}}, "data": "1|n_abc"}});
        assert_eq!(
            event(&press),
            Some(Event::Press {
                query: "q1".into(),
                chat: -100,
                message: 42,
                button: 1,
                reference: "n_abc".into(),
                by: "Amy (@amy_n)".into()
            })
        );
        let reply = json!({"update_id": 8, "message": {"message_id": 3, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
            "chat": {"id": -100, "type": "group", "title": "Family"}, "text": "2", "reply_to_message": {"message_id": 42}}});
        assert_eq!(
            event(&reply),
            Some(Event::Words {
                chat: -100,
                reply_to: Some(42),
                text: "2".into(),
                by: "Bo".into()
            })
        );
        assert_eq!(event(&json!({"update_id": 9, "edited_message": {}})), None);
        let command = json!({"update_id": 10, "message": {"message_id": 4, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
            "chat": {"id": -100, "type": "group", "title": "Family"}, "text": "/Lights_Off@home_bot now"}});
        assert_eq!(
            event(&command),
            Some(Event::Command {
                chat: -100,
                word: "lights_off".into(),
                args: "now".into(),
                by: "Bo".into()
            })
        );
        // What follows the word, its lines kept.
        let buy = json!({"update_id": 12, "message": {"message_id": 6, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
            "chat": {"id": 7, "type": "private"}, "text": "/buy\nmilk 2 l\nbread"}});
        assert!(
            matches!(event(&buy), Some(Event::Command { word, args, .. }) if word == "buy" && args == "milk 2 l\nbread")
        );
        let list = json!({"update_id": 13, "message": {"message_id": 7, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
            "chat": {"id": -100, "type": "group", "title": "Family"}, "text": "/list@home_bot"}});
        assert!(
            matches!(event(&list), Some(Event::Command { word, args, .. }) if word == "list" && args.is_empty())
        );
        // Not a word of one's own: words, as any.
        let path = json!({"update_id": 11, "message": {"message_id": 5, "from": {"id": 8, "is_bot": false, "first_name": "Bo"},
            "chat": {"id": -100, "type": "group", "title": "Family"}, "text": "/etc/hosts"}});
        assert!(matches!(event(&path), Some(Event::Words { .. })));
    }
}
