//! Pushover (pushover.net/api): push notifications to the person's phones
//! through an application they create, with its token and their user key.
//! Messages go to `messages.json`, with a priority from the importance.
//! Pushover has no buttons: they are written out after the text.
//!
//! **An emergency** (priority 2) is repeated by Pushover every `retry`
//! seconds until someone acknowledges it or `expire` seconds have passed,
//! and Pushover gives a receipt for it. The acknowledgement is the answer:
//! the module reads the receipt on an exact timer while it waits, because
//! Pushover's other way, a callback, needs an address it can reach from the
//! internet. It is the module's one timer that asks a service again.

use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_modkit::https::{Client, Request, Response};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::net::{SendError, Sent, said};
use crate::text::{Buttons, Importance, Message, shorten};

pub const API: &str = "https://api.pushover.net/1";
/// Pushover's longest message and title, in characters.
pub const MAX_TEXT: usize = 1024;
pub const MAX_TITLE: usize = 250;
/// A device's name: letters, digits, `-` and `_`, at most 25.
const MAX_DEVICE: usize = 25;
/// Devices one channel names.
pub const MAX_DEVICES: usize = 5;
/// An emergency is repeated every 60 s (Pushover's least is 30) for
/// 30 minutes (its most is 3 hours, and 50 repetitions).
pub const RETRY_S: u64 = 60;
pub const EXPIRE_S: u64 = 1800;
/// The pauses between reads of a receipt: 5 s after the message went
/// (Pushover asks for no more than one read in 5 s), then 10 and 15 s, then
/// every 30 s until it is acknowledged or has expired.
pub const RECEIPT_AFTER_S: [u64; 4] = [5, 10, 15, 30];
const LIMIT: usize = 16 * 1024;
/// Pushover asks for at most two connections at a time from a program.
static SLOTS: Semaphore = Semaphore::const_new(2);

/// The pause before a receipt's next read, after `reads` reads.
pub fn receipt_pause(reads: usize) -> Duration {
    Duration::from_secs(RECEIPT_AFTER_S[reads.min(RECEIPT_AFTER_S.len() - 1)])
}

/// Whether a token or key looks like Pushover's: 30 letters and digits.
pub fn valid_key(k: &str) -> bool {
    k.len() == 30 && k.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Devices as Pushover takes them: names separated by commas, without
/// spaces; empty for every device of the user.
pub fn devices(s: &str) -> Option<String> {
    let list: Vec<&str> = s.split(',').map(str::trim).filter(|d| !d.is_empty()).collect();
    let ok = list.len() <= MAX_DEVICES
        && list.iter().all(|d| {
            d.len() <= MAX_DEVICE
                && d.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    ok.then(|| list.join(","))
}

/// Pushover's priority for an importance: low without a sound (-1), normal
/// (0), important past quiet hours (1) or as an emergency (2).
pub fn priority(i: Importance, emergency: bool) -> i8 {
    match i {
        Importance::Low => -1,
        Importance::Normal => 0,
        Importance::High if emergency => 2,
        Importance::High => 1,
    }
}

/// Where a channel's messages go.
pub struct Target<'a> {
    pub api: &'a str,
    pub token: &'a str,
    pub user: &'a str,
    /// Devices, separated by commas; empty for all.
    pub device: &'a str,
    pub emergency: bool,
}

/// The body of `messages.json`.
pub fn message_body(t: &Target<'_>, m: &Message) -> Value {
    let text = Message {
        title: None,
        importance: Importance::Normal,
        ..m.clone()
    }
    .plain(Buttons::Written);
    let p = priority(m.importance, t.emergency);
    let mut body = json!({
        "token": t.token,
        "user": t.user,
        "message": shorten(&text, MAX_TEXT),
        "priority": p,
    });
    if let Some(title) = m.title_shown() {
        body["title"] = json!(shorten(&title, MAX_TITLE));
    }
    if !t.device.is_empty() {
        body["device"] = json!(t.device);
    }
    if p == 2 {
        body["retry"] = json!(RETRY_S);
        body["expire"] = json!(EXPIRE_S);
    }
    body
}

/// What Pushover said: its first error, or the body.
fn errors(r: &Response) -> String {
    r.json()
        .and_then(|v| v["errors"][0].as_str().map(str::to_owned))
        .unwrap_or_else(|| said(&r.body))
}

/// A request's failure. Pushover asks that a request it could not take is
/// tried again only after 5 s; an answer of 4xx is not tried again.
fn send_error(r: &Response) -> SendError {
    match r.status {
        429 => SendError::Refused(
            "Pushover's monthly limit of messages is reached (HTTP 429); it is open again on the 1st".into(),
        ),
        500..=599 => SendError::Retry {
            after_ms: Some(5000),
            why: format!("Pushover answered with an error (HTTP {})", r.status),
        },
        s => SendError::Refused(format!("Pushover refused the message (HTTP {s}): {}", errors(r))),
    }
}

async fn post(client: &Client, url: String, body: &Value) -> Result<Response, String> {
    let _slot = SLOTS.acquire().await.ok();
    client.send(&Request::post(url, LIMIT).json(body)).await
}

/// Checks the token, the user key and the devices: the devices the user
/// has, or why not.
pub async fn validate(
    client: &Client,
    api: &str,
    token: &str,
    user: &str,
    device: &str,
) -> Result<Vec<String>, String> {
    let mut body = json!({ "token": token, "user": user });
    if !device.is_empty() {
        body["device"] = json!(device);
    }
    let r = post(client, format!("{api}/users/validate.json"), &body)
        .await
        .map_err(|e| format!("Pushover cannot be reached: {e}"))?;
    let v = r.json().unwrap_or(Value::Null);
    if r.status == 200 && v["status"] == json!(1) {
        return Ok(v["devices"]
            .as_array()
            .map(|l| l.iter().filter_map(|d| d.as_str().map(str::to_owned)).collect())
            .unwrap_or_default());
    }
    Err(errors(&r))
}

/// A picture goes with the message as `attachment_base64`, its type as
/// `attachment_type` (Pushover takes at most 5 MB).
pub fn attach(body: &mut Value, jpeg: &[u8]) {
    body["attachment_base64"] = json!(BASE64_STANDARD.encode(jpeg));
    body["attachment_type"] = json!("image/jpeg");
}

/// Sends a message, with its picture when it has one. An emergency's
/// `Sent` carries its receipt. A message refused with its picture goes
/// again without it.
pub async fn send(
    client: &Client,
    t: &Target<'_>,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    if let Some(jpeg) = picture {
        let mut body = message_body(t, m);
        attach(&mut body, jpeg);
        return match send_body(client, t, &body).await {
            Ok(mut sent) => {
                sent.evidence.push_str(" with its picture");
                Ok(sent)
            }
            Err(SendError::Refused(why)) => {
                drop(body);
                let mut sent = send_body(client, t, &message_body(t, m)).await?;
                sent.evidence
                    .push_str(&format!("; it refused its picture: {why}"));
                Ok(sent)
            }
            Err(e) => Err(e),
        };
    }
    send_body(client, t, &message_body(t, m)).await
}

async fn send_body(client: &Client, t: &Target<'_>, body: &Value) -> Result<Sent, SendError> {
    let r = post(client, format!("{}/messages.json", t.api), body)
        .await
        .map_err(|e| SendError::Retry {
            after_ms: Some(5000),
            why: format!("Pushover cannot be reached: {e}"),
        })?;
    let v = r.json().unwrap_or(Value::Null);
    if r.status == 200 && v["status"] == json!(1) {
        let receipt = v["receipt"].as_str().filter(|s| valid_key(s)).map(str::to_owned);
        let evidence = if receipt.is_some() {
            "Pushover took the emergency and repeats it until it is acknowledged"
        } else {
            "Pushover took the message"
        };
        return Ok(Sent::new(receipt, evidence));
    }
    Err(send_error(&r))
}

/// What a receipt says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receipt {
    /// Not acknowledged yet, and repeated still.
    Waiting,
    /// Acknowledged, on the device named (empty when Pushover gives none).
    Acknowledged { device: String },
    /// Repeated for as long as it was to be, and not acknowledged.
    Expired,
}

/// Reads a receipt's answer.
pub fn read_receipt(v: &Value) -> Option<Receipt> {
    if v["status"] != json!(1) {
        return None;
    }
    if v["acknowledged"] == json!(1) {
        return Some(Receipt::Acknowledged {
            device: v["acknowledged_by_device"]
                .as_str()
                .map(|d| shorten(d, MAX_DEVICE))
                .unwrap_or_default(),
        });
    }
    if v["expired"] == json!(1) {
        return Some(Receipt::Expired);
    }
    Some(Receipt::Waiting)
}

/// Why a receipt could not be read: `true` when it never will be (Pushover
/// does not know it, or refuses the token).
pub type ReceiptError = (bool, String);

/// Reads an emergency's receipt.
pub async fn receipt(
    client: &Client,
    api: &str,
    token: &str,
    receipt: &str,
) -> Result<Receipt, ReceiptError> {
    let _slot = SLOTS.acquire().await.ok();
    let req = Request::get(format!("{api}/receipts/{receipt}.json?token={token}"), LIMIT).private();
    let r = client
        .send(&req)
        .await
        .map_err(|e| (false, format!("Pushover cannot be reached: {e}")))?;
    match r.status {
        200 => read_receipt(&r.json().unwrap_or(Value::Null))
            .ok_or_else(|| (false, format!("Pushover answered strangely: {}", errors(&r)))),
        400..=499 => Err((
            true,
            format!("Pushover refused the receipt (HTTP {}): {}", r.status, errors(&r)),
        )),
        s => Err((false, format!("Pushover answered with an error (HTTP {s})"))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    fn message(pairs: &[(&str, &str)]) -> Message {
        let args: BTreeMap<String, homesm_base::Data> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), homesm_base::Data::Text((*v).to_owned())))
            .collect();
        Message::from_args(&args).unwrap()
    }

    #[test]
    fn messages_and_their_priorities() {
        let t = Target {
            api: API,
            token: "a".repeat(30).leak(),
            user: "u".repeat(30).leak(),
            device: "pixel7,ipad",
            emergency: true,
        };
        let m = message(&[
            ("title", "Water"),
            ("text", "Water under the sink."),
            ("importance", "high"),
            ("button_1", "Seen"),
        ]);
        let b = message_body(&t, &m);
        assert_eq!(b["priority"], 2);
        assert_eq!(
            (b["retry"].as_u64(), b["expire"].as_u64()),
            (Some(60), Some(1800))
        );
        assert_eq!(b["title"], "\u{26a0}\u{fe0f} Water");
        assert_eq!(b["message"], "Water under the sink.\n\n[Seen]");
        assert_eq!(b["device"], "pixel7,ipad");
        let t = Target {
            emergency: false,
            device: "",
            ..t
        };
        let b = message_body(&t, &m);
        assert_eq!(b["priority"], 1);
        assert!(b.get("retry").is_none() && b.get("device").is_none());
        let b = message_body(
            &t,
            &message(&[("text", &"x".repeat(3000)), ("importance", "low")]),
        );
        assert_eq!(b["priority"], -1);
        assert_eq!(b["message"].as_str().unwrap().chars().count(), MAX_TEXT);
        assert!(b.get("title").is_none());
        assert_eq!(priority(Importance::Normal, true), 0);
    }

    #[test]
    fn keys_devices_and_receipts() {
        assert!(valid_key("azGDORePK8gMaC0QOYAMyEEuzJnyUi"));
        assert!(!valid_key("short") && !valid_key(&"é".repeat(15)));
        assert_eq!(devices(" pixel7, ipad ").as_deref(), Some("pixel7,ipad"));
        assert_eq!(devices("").as_deref(), Some(""));
        assert_eq!(devices("my phone"), None);
        assert_eq!(devices(&"d".repeat(26)), None);
        let waiting = json!({"status": 1, "acknowledged": 0, "acknowledged_at": 0, "acknowledged_by": "",
            "acknowledged_by_device": "", "last_delivered_at": 1783342871, "expired": 0, "expires_at": 1783344611,
            "called_back": 0, "called_back_at": 0, "request": "r"});
        assert_eq!(read_receipt(&waiting), Some(Receipt::Waiting));
        let mut done = waiting.clone();
        done["acknowledged"] = json!(1);
        done["acknowledged_by_device"] = json!("pixel7");
        assert_eq!(
            read_receipt(&done),
            Some(Receipt::Acknowledged {
                device: "pixel7".into()
            })
        );
        let mut gone = waiting.clone();
        gone["expired"] = json!(1);
        assert_eq!(read_receipt(&gone), Some(Receipt::Expired));
        assert_eq!(read_receipt(&json!({"status": 0})), None);
        let at: Vec<u64> = (0..6).map(|i| receipt_pause(i).as_secs()).collect();
        assert_eq!(
            at,
            [5, 10, 15, 30, 30, 30],
            "read 5, 15 and 30 s after sending, then every 30 s"
        );
    }
}
