//! The Ring Alarm's real-time connection (`docs/modules/ring.md`, "The
//! alarm"): one WebSocket per location with a base station, opened with a
//! ticket from Ring's API. On it the module asks each base station for its
//! devices' documents, receives every change as it happens, and sends the
//! panel's change of mode.
//!
//! Limits: a message of at most 1 MiB; a ping every 30 s, and 90 s without
//! anything heard ends the connection; again after 1 s doubling to 60 s,
//! each time with a new ticket, from 1 s after a connection that lasted
//! five minutes.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::https::Client;
use homesm_oauth::Secret;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::api::{ApiError, Ring};

const PING: Duration = Duration::from_secs(30);
const SILENCE: Duration = Duration::from_secs(90);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const LASTED: Duration = Duration::from_secs(300);
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// What the module asks of a location's connection.
#[derive(Debug)]
pub enum ToAlarm {
    /// The panel's change of mode, to a base station.
    Set { seq: u64, dst: String, body: Value },
}

/// What a location's connection tells the module.
#[derive(Debug)]
pub enum FromAlarm {
    Up {
        location: String,
    },
    Down {
        location: String,
        why: String,
    },
    /// Ring refused the ticket: the sign-in has ended.
    Refused {
        location: String,
    },
    /// Documents of devices, whole or in part, from the base station `src`.
    Docs {
        location: String,
        src: Option<String>,
        body: Value,
    },
    /// Ring's answer to a `Set`.
    Answer {
        seq: u64,
        ok: bool,
    },
}

/// The message that asks a base station for its devices.
pub fn doc_list(dst: &str, seq: u64) -> String {
    json!({"channel": "message", "msg": {"msg": "DeviceInfoDocGetList", "dst": dst, "seq": seq}}).to_string()
}

/// The message that switches the panel `zid` to Ring's `mode`.
pub fn switch_mode(zid: &str, mode: &str) -> Value {
    json!([{
        "zid": zid,
        "command": {"v1": [{"commandType": "security-panel.switch-mode", "data": {"mode": mode, "bypass": []}}]}
    }])
}

fn set_message(seq: u64, dst: &str, body: &Value) -> String {
    json!({"channel": "message", "msg": {
        "msg": "DeviceInfoSet", "datatype": "DeviceInfoSetType", "dst": dst, "seq": seq, "body": body
    }})
    .to_string()
}

/// Reads one message of the connection.
pub fn read(location: &str, text: &str) -> Option<FromAlarm> {
    let v: Value = serde_json::from_str(text).ok()?;
    let msg = v.get("msg")?;
    let kind = msg.get("msg").and_then(Value::as_str).unwrap_or_default();
    let datatype = msg.get("datatype").and_then(Value::as_str).unwrap_or_default();
    if kind == "DeviceInfoSet" {
        let seq = msg.get("seq").and_then(Value::as_u64)?;
        let ok = msg.get("body").and_then(Value::as_array).is_none_or(|b| {
            b.iter()
                .all(|x| x.get("status").and_then(Value::as_i64).unwrap_or(0) == 0)
        });
        return Some(FromAlarm::Answer { seq, ok });
    }
    if datatype == "DeviceInfoDocType" || kind == "DeviceInfoDocGetList" || kind == "DataUpdate" {
        let body = msg.get("body").filter(|b| b.is_array())?.clone();
        return Some(FromAlarm::Docs {
            location: location.to_owned(),
            src: msg.get("src").and_then(Value::as_str).map(str::to_owned),
            body,
        });
    }
    None
}

/// Keeps a location's connection open until the module stops it (drops
/// the sender of `rx`).
pub async fn run(
    location: String,
    ring: Ring,
    mut token: watch::Receiver<Option<Secret>>,
    mut rx: mpsc::Receiver<ToAlarm>,
    tx: mpsc::Sender<FromAlarm>,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let current = token.borrow_and_update().clone();
        let Some(t) = current else {
            if token.changed().await.is_err() {
                return;
            }
            continue;
        };
        let started = Instant::now();
        let ending = session(&location, &ring, &t, &mut rx, &tx).await;
        match ending {
            Ending::Stopped => return,
            Ending::Refused => {
                let _ = tx
                    .send(FromAlarm::Refused {
                        location: location.clone(),
                    })
                    .await;
                // Until the token changes.
                if token.changed().await.is_err() {
                    return;
                }
                continue;
            }
            Ending::Broken(why) => {
                let _ = tx
                    .send(FromAlarm::Down {
                        location: location.clone(),
                        why,
                    })
                    .await;
            }
        }
        if started.elapsed() >= LASTED {
            backoff = Duration::from_secs(1);
        }
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            m = rx.recv() => if m.is_none() { return },
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

enum Ending {
    Stopped,
    Refused,
    Broken(String),
}

async fn session(
    location: &str,
    ring: &Ring,
    token: &Secret,
    rx: &mut mpsc::Receiver<ToAlarm>,
    tx: &mpsc::Sender<FromAlarm>,
) -> Ending {
    let client = Client::new(Vec::new());
    let ticket = match ring.ticket(&client, token, location).await {
        Ok(t) => t,
        Err(ApiError::Unauthorized) => return Ending::Refused,
        Err(e) => return Ending::Broken(e.to_string()),
    };
    let host_only = ticket.host.split(':').next().unwrap_or_default();
    let scheme = if homesm_modkit::https::is_loopback(host_only) {
        "ws"
    } else {
        "wss"
    };
    let url = format!(
        "{scheme}://{}/ws?authcode={}&ack=false",
        ticket.host,
        homesm_modkit::https::encode_component(ticket.ticket.expose())
    );
    let stream = match client.connect(&url).await {
        Ok(s) => s,
        Err(e) => return Ending::Broken(format!("the alarm's connection failed: {e}")),
    };
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(MAX_MESSAGE);
    config.max_frame_size = Some(MAX_MESSAGE);
    let mut ws = match tokio_tungstenite::client_async_with_config(url.as_str(), stream, Some(config)).await {
        Ok((ws, _)) => ws,
        Err(e) => return Ending::Broken(format!("the alarm's connection was refused: {e}")),
    };
    drop(client);
    let _ = tx
        .send(FromAlarm::Up {
            location: location.to_owned(),
        })
        .await;
    for (i, (uuid, _)) in ticket.assets.iter().enumerate() {
        if ws
            .send(Message::text(doc_list(uuid, i as u64 + 1)))
            .await
            .is_err()
        {
            return Ending::Broken("the alarm's connection closed".into());
        }
    }
    let mut heard = Instant::now();
    let mut ping = tokio::time::interval_at(Instant::now() + PING, PING);
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    heard = Instant::now();
                    if let Some(note) = read(location, t.as_str())
                        && tx.send(note).await.is_err()
                    {
                        return Ending::Stopped;
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Ending::Broken("Ring closed the alarm's connection".into()),
                Some(Ok(_)) => heard = Instant::now(),
                Some(Err(e)) => return Ending::Broken(format!("the alarm's connection broke: {e}")),
            },
            m = rx.recv() => match m {
                None => {
                    let _ = ws.close(None).await;
                    return Ending::Stopped;
                }
                Some(ToAlarm::Set { seq, dst, body }) => {
                    if ws.send(Message::text(set_message(seq, &dst, &body))).await.is_err() {
                        return Ending::Broken("the alarm's connection closed".into());
                    }
                }
            },
            _ = ping.tick() => {
                if heard.elapsed() > SILENCE {
                    return Ending::Broken("nothing was heard from the alarm for 90 s".into());
                }
                if ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return Ending::Broken("the alarm's connection closed".into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    #[test]
    fn messages_are_read() {
        let docs = r#"{"channel":"DataUpdate","msg":{"msg":"DataUpdate","datatype":"DeviceInfoDocType","src":"a1","body":[{"zid":"x"}]}}"#;
        match read("l", docs) {
            Some(FromAlarm::Docs { src, body, .. }) => {
                assert_eq!(src.as_deref(), Some("a1"));
                assert_eq!(body[0]["zid"], "x");
            }
            other => panic!("{other:?}"),
        }
        let ans =
            r#"{"channel":"message","msg":{"msg":"DeviceInfoSet","seq":7,"body":[{"zid":"p","status":0}]}}"#;
        assert!(matches!(
            read("l", ans),
            Some(FromAlarm::Answer { seq: 7, ok: true, .. })
        ));
        let bad = r#"{"channel":"message","msg":{"msg":"DeviceInfoSet","seq":8,"body":[{"status":3}]}}"#;
        assert!(matches!(
            read("l", bad),
            Some(FromAlarm::Answer {
                seq: 8,
                ok: false,
                ..
            })
        ));
        assert!(read("l", r#"{"channel":"message","msg":{"msg":"SessionInfo"}}"#).is_none());
        assert!(read("l", "not json").is_none());
        let set: Value = serde_json::from_str(&set_message(3, "a1", &switch_mode("p", "all"))).unwrap();
        assert_eq!(set["msg"]["body"][0]["command"]["v1"][0]["data"]["mode"], "all");
        assert_eq!(set["msg"]["dst"], "a1");
    }
}
