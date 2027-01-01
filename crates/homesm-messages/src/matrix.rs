//! Matrix's client-server API (spec.matrix.org, v3), as a bot account with
//! an access token on any homeserver: matrix.org, or the person's own.
//! Messages go to a room as `m.room.message` (`m.text`, `m.notice` when
//! the message matters little), with the buttons written out and numbered;
//! answers are replies in words, heard through `/sync`, a long poll held
//! for up to 30 s. Rooms with end-to-end encryption are refused: the module
//! does not encrypt (docs/modules/messages.md says why).

use std::time::Duration;

use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request, Response, encode_component};
use serde_json::{Value, json};

use crate::net::{SendError, Sent, from_status, said};
use crate::text::{Buttons, Importance, Message, html};

/// How long a `/sync` is held, and how long it may take.
pub const HOLD_MS: u64 = 30_000;
const SYNC_TIMEOUT: Duration = Duration::from_secs(45);
const LIMIT: usize = 64 * 1024;
/// A sync's answer: a few rooms' new events.
const SYNC_LIMIT: usize = 512 * 1024;
/// Events of a room taken from one sync.
const EVENTS: u32 = 20;

fn get(base: &str, path: &str, token: &str) -> Request {
    Request::get(format!("{base}{path}"), LIMIT).header("authorization", format!("Bearer {token}"))
}

fn errcode(r: &Response) -> (String, String) {
    let v = r.json().unwrap_or(Value::Null);
    (
        v["errcode"].as_str().unwrap_or_default().to_owned(),
        v["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| said(&r.body)),
    )
}

/// The client-server API's address for what a person gives: a server name
/// (`matrix.org`) or an address. A server that names another base address
/// in `/.well-known/matrix/client` is reached there.
pub async fn discover(client: &Client, given: &str) -> Result<String, String> {
    let given = given.trim().trim_end_matches('/');
    let base = if given.starts_with("https://") || given.starts_with("http://") {
        given.to_owned()
    } else {
        format!("https://{given}")
    };
    let url = homesm_modkit::https::parse_url(&base)?;
    if !url.tls && !homesm_modkit::https::is_loopback(&url.host) {
        return Err("give the homeserver's https:// address: the token must not travel unencrypted".into());
    }
    if let Ok(r) = client
        .send(&Request::get(
            format!("{base}/.well-known/matrix/client"),
            16 * 1024,
        ))
        .await
        && r.status == 200
        && let Some(b) = r
            .json()
            .and_then(|v| v["m.homeserver"]["base_url"].as_str().map(str::to_owned))
    {
        let b = b.trim_end_matches('/').to_owned();
        if b.starts_with("https://") || b == base {
            return Ok(b);
        }
    }
    Ok(base)
}

/// The account's user id, which checks the token.
pub async fn whoami(client: &Client, base: &str, token: &str) -> Result<String, String> {
    let r = client
        .send(&get(base, "/_matrix/client/v3/account/whoami", token))
        .await
        .map_err(|e| format!("The homeserver cannot be reached: {e}"))?;
    match r.status {
        200 => r
            .json()
            .and_then(|v| v["user_id"].as_str().map(str::to_owned))
            .ok_or_else(|| "The homeserver answered strangely".into()),
        401 => Err("The homeserver did not accept the access token.".into()),
        s => Err(format!(
            "The homeserver answered with an error (HTTP {s}): {}",
            errcode(&r).1
        )),
    }
}

/// Joins the room (by id or alias; the account must be invited, or the
/// room open) and gives its id.
pub async fn join(client: &Client, base: &str, token: &str, room: &str) -> Result<String, String> {
    let path = format!("/_matrix/client/v3/join/{}", encode_component(room));
    let r = client
        .send(
            &Request::post(format!("{base}{path}"), LIMIT)
                .header("authorization", format!("Bearer {token}"))
                .json(&json!({})),
        )
        .await
        .map_err(|e| format!("The homeserver cannot be reached: {e}"))?;
    match r.status {
        200 => r
            .json()
            .and_then(|v| v["room_id"].as_str().map(str::to_owned))
            .ok_or_else(|| "The homeserver answered strangely".into()),
        403 => Err(format!(
            "The account may not join this room: invite it first. ({})",
            errcode(&r).1
        )),
        404 => Err("No such room. Give its address (#name:server) or its id (!id:server).".into()),
        s => Err(format!(
            "The room could not be joined (HTTP {s}): {}",
            errcode(&r).1
        )),
    }
}

/// Whether the room is encrypted, from its `m.room.encryption` state.
pub async fn encrypted(client: &Client, base: &str, token: &str, room: &str) -> Result<bool, String> {
    let path = format!(
        "/_matrix/client/v3/rooms/{}/state/m.room.encryption/",
        encode_component(room)
    );
    let r = client
        .send(&get(base, &path, token))
        .await
        .map_err(|e| format!("The homeserver cannot be reached: {e}"))?;
    match r.status {
        200 => Ok(true),
        404 => Ok(false),
        s => Err(format!(
            "The room's settings cannot be read (HTTP {s}): {}",
            errcode(&r).1
        )),
    }
}

/// The room's name, where it has one.
pub async fn room_name(client: &Client, base: &str, token: &str, room: &str) -> Option<String> {
    let path = format!(
        "/_matrix/client/v3/rooms/{}/state/m.room.name/",
        encode_component(room)
    );
    let r = client.send(&get(base, &path, token)).await.ok()?;
    (r.status == 200)
        .then(|| r.json()?["name"].as_str().map(str::to_owned))
        .flatten()
        .filter(|n| !n.is_empty())
}

/// The content of a message: plain text, and the same as HTML with the
/// title in bold.
pub fn content(m: &Message) -> Value {
    let body = m.plain(Buttons::Numbered);
    let mut formatted = String::new();
    if let Some(t) = m.title_shown() {
        formatted.push_str(&format!("<b>{}</b><br>", html(&t)));
    }
    formatted.push_str(&html(&m.text).replace('\n', "<br>"));
    if let Some(w) = m.buttons_written(true) {
        formatted.push_str(&format!("<br><br>{}", html(&w)));
    }
    json!({
        "msgtype": if m.importance == Importance::Low { "m.notice" } else { "m.text" },
        "body": body,
        "format": "org.matrix.custom.html",
        "formatted_body": formatted,
    })
}

/// The content of a picture's message: the picture uploaded to the
/// homeserver's media repository.
pub fn image_content(uri: &str, size: usize) -> Value {
    json!({
        "msgtype": "m.image",
        "body": "picture.jpg",
        "url": uri,
        "info": { "mimetype": "image/jpeg", "size": size },
    })
}

/// Sends a message, and its picture after it when it has one: uploaded to
/// the media repository (`/_matrix/media/v3/upload`), then an `m.image`. A
/// picture that does not go leaves the message without it.
pub async fn send(
    client: &Client,
    base: &str,
    token: &str,
    room: &str,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    let id = put_event(client, base, token, room, &content(m)).await?;
    let mut evidence = "The homeserver took the message".to_owned();
    if let Some(jpeg) = picture {
        match upload(client, base, token, jpeg).await {
            Ok(uri) => match put_event(client, base, token, room, &image_content(&uri, jpeg.len())).await {
                Ok(_) => evidence.push_str(", and its picture after it"),
                Err(e) => evidence.push_str(&format!("; its picture did not go: {}", e.why())),
            },
            Err(e) => evidence.push_str(&format!("; its picture did not go: {}", e.why())),
        }
    }
    Ok(Sent::new(id, evidence))
}

/// Uploads a picture: its `mxc://` address.
async fn upload(client: &Client, base: &str, token: &str, jpeg: &[u8]) -> Result<String, SendError> {
    let r = client
        .send(
            &Request::post(
                format!("{base}/_matrix/media/v3/upload?filename=picture.jpg"),
                LIMIT,
            )
            .header("authorization", format!("Bearer {token}"))
            .body("image/jpeg", jpeg.to_vec()),
        )
        .await
        .map_err(|e| SendError::retry(format!("The homeserver cannot be reached: {e}")))?;
    if r.status == 200
        && let Some(uri) = r
            .json()
            .and_then(|v| v["content_uri"].as_str().map(str::to_owned))
            .filter(|u| u.starts_with("mxc://"))
    {
        return Ok(uri);
    }
    Err(event_error(&r))
}

/// Sends one event to the room: its id.
async fn put_event(
    client: &Client,
    base: &str,
    token: &str,
    room: &str,
    content: &Value,
) -> Result<Option<String>, SendError> {
    let path = format!(
        "/_matrix/client/v3/rooms/{}/send/m.room.message/homesm-{}",
        encode_component(room),
        homesm_base::ids::random(12)
    );
    let r = client
        .send(
            &Request::put(format!("{base}{path}"), LIMIT)
                .header("authorization", format!("Bearer {token}"))
                .json(content),
        )
        .await
        .map_err(|e| SendError::retry(format!("The homeserver cannot be reached: {e}")))?;
    if r.status == 200 {
        return Ok(r.json().and_then(|v| v["event_id"].as_str().map(str::to_owned)));
    }
    Err(event_error(&r))
}

fn event_error(r: &Response) -> SendError {
    let (code, text) = errcode(r);
    if r.status == 429 || code == "M_LIMIT_EXCEEDED" {
        let after = r
            .json()
            .and_then(|v| v["retry_after_ms"].as_i64())
            .or_else(|| r.retry_after_ms(now_ms()));
        return SendError::Retry {
            after_ms: after,
            why: "the homeserver asks to wait (too many messages)".into(),
        };
    }
    from_status("The homeserver", r, Some(format!("{code} {text}")), now_ms())
}

/// What a sync brought for the module.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Words in a room, maybe a reply to an event.
    Words {
        room: String,
        reply_to: Option<String>,
        text: String,
        by: String,
    },
    /// The room was encrypted.
    Encrypted { room: String },
    /// The account left the room, or was put out.
    Left { room: String },
}

pub struct Synced {
    pub next_batch: String,
    pub events: Vec<Event>,
}

/// Why a sync ended without events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollError {
    Refused(String),
    Again(Option<i64>, String),
}

/// The filter of a sync: the rooms' messages and encryption, nothing else.
fn filter(rooms: &[String]) -> String {
    json!({
        "presence": { "types": [] },
        "account_data": { "types": [] },
        "room": {
            "rooms": rooms,
            "timeline": { "types": ["m.room.message", "m.room.encryption"], "limit": EVENTS },
            "state": { "types": ["m.room.encryption"] },
            "ephemeral": { "types": [] },
            "account_data": { "types": [] },
        },
    })
    .to_string()
}

/// One sync: from `since`, held up to 30 s; without `since`, the present
/// at once, with no events (what was said before is not an answer).
pub async fn sync(
    client: &Client,
    base: &str,
    token: &str,
    user: &str,
    rooms: &[String],
    since: Option<&str>,
) -> Result<Synced, PollError> {
    let mut path = format!(
        "/_matrix/client/v3/sync?filter={}&timeout={}",
        encode_component(&filter(rooms)),
        if since.is_some() { HOLD_MS } else { 0 }
    );
    if let Some(s) = since {
        path.push_str(&format!("&since={}", encode_component(s)));
    }
    let mut req = get(base, &path, token).timeout(SYNC_TIMEOUT);
    req.limit = SYNC_LIMIT;
    let r = client
        .send(&req)
        .await
        .map_err(|e| PollError::Again(None, format!("The homeserver cannot be reached: {e}")))?;
    if r.status != 200 {
        let (code, text) = errcode(&r);
        return Err(match r.status {
            401 => PollError::Refused(format!(
                "the homeserver no longer accepts the access token ({code}): remove the channel and add it again"
            )),
            429 => PollError::Again(
                r.json().and_then(|v| v["retry_after_ms"].as_i64()),
                "the homeserver asks to wait".into(),
            ),
            s => PollError::Again(
                None,
                format!("the homeserver answered with an error (HTTP {s}): {text}"),
            ),
        });
    }
    let v = r
        .json()
        .ok_or_else(|| PollError::Again(None, "the homeserver answered strangely".into()))?;
    let next_batch = v["next_batch"]
        .as_str()
        .ok_or_else(|| PollError::Again(None, "the homeserver answered strangely".into()))?
        .to_owned();
    let mut events = Vec::new();
    if since.is_some() {
        events = read_events(&v, user);
    }
    // Left rooms count even on the first sync: the account is out.
    if let Some(left) = v["rooms"]["leave"].as_object() {
        for room in left.keys() {
            events.push(Event::Left { room: room.clone() });
        }
    }
    Ok(Synced { next_batch, events })
}

fn read_events(v: &Value, user: &str) -> Vec<Event> {
    let mut out = Vec::new();
    let Some(joined) = v["rooms"]["join"].as_object() else {
        return out;
    };
    for (room, r) in joined {
        let state = r["state"]["events"].as_array().into_iter().flatten();
        let timeline = r["timeline"]["events"].as_array().into_iter().flatten();
        for e in state.chain(timeline) {
            match e["type"].as_str() {
                Some("m.room.encryption") => out.push(Event::Encrypted { room: room.clone() }),
                Some("m.room.message") if e["sender"].as_str() != Some(user) => {
                    let c = &e["content"];
                    if !matches!(c["msgtype"].as_str(), Some("m.text" | "m.notice")) {
                        continue;
                    }
                    let Some(body) = c["body"].as_str() else { continue };
                    let reply_to = c["m.relates_to"]["m.in_reply_to"]["event_id"]
                        .as_str()
                        .map(str::to_owned);
                    // A reply carries the quoted message first, as lines
                    // beginning with "> ": the answer is what follows.
                    let text: Vec<&str> = body.lines().filter(|l| !l.starts_with('>')).collect();
                    out.push(Event::Words {
                        room: room.clone(),
                        reply_to,
                        text: crate::text::shorten(text.join("\n").trim(), 200),
                        by: e["sender"].as_str().unwrap_or_default().to_owned(),
                    });
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn content_and_sync() {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "Done?"),
            ("title", "Washing"),
            ("button_1", "Yes"),
            ("button_2", "No"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        let m = Message::from_args(&args).unwrap();
        let c = content(&m);
        assert_eq!(c["msgtype"], "m.text");
        assert_eq!(c["body"], "Washing\nDone?\n\n[1] Yes  [2] No");
        assert_eq!(
            c["formatted_body"],
            "<b>Washing</b><br>Done?<br><br>[1] Yes  [2] No"
        );
        let v = json!({"next_batch": "s2", "rooms": {"join": {"!r:x": {"timeline": {"events": [
            {"type": "m.room.message", "sender": "@bot:x", "event_id": "$1", "content": {"msgtype": "m.text", "body": "mine"}},
            {"type": "m.room.message", "sender": "@amy:x", "event_id": "$2", "content": {"msgtype": "m.text",
                "body": "> <@bot:x> Washing\n> Done?\n\nyes", "m.relates_to": {"m.in_reply_to": {"event_id": "$1"}}}},
            {"type": "m.room.encryption", "sender": "@amy:x", "state_key": "", "content": {"algorithm": "m.megolm.v1.aes-sha2"}}
        ]}}}}});
        let e = read_events(&v, "@bot:x");
        assert_eq!(
            e,
            vec![
                Event::Words {
                    room: "!r:x".into(),
                    reply_to: Some("$1".into()),
                    text: "yes".into(),
                    by: "@amy:x".into()
                },
                Event::Encrypted { room: "!r:x".into() },
            ]
        );
        assert!(filter(&["!r:x".into()]).contains("\"limit\":20"));
    }
}
