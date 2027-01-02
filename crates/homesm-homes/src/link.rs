//! One linked home with devices shown here: one event connection to its
//! core, subscribed to its devices, their values and the link's operations;
//! commands sent to its API. When it cannot be reached, its devices do not
//! answer here and the module says why; it is tried again after 5 s, 15 s,
//! 30 s, then every minute.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, NetworkState, OpState, Operation, RpcError, code};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::net::{self, Fault};
use crate::remote::{self, Item, Shown};

/// What waits for a link's task.
pub const QUEUE: usize = 64;
/// Commands waiting for their outcome, as the protocol allows at once.
const IN_FLIGHT: usize = 64;
/// Outcomes that arrived before their command's answer, kept a moment.
const EARLY: usize = 64;
/// The pauses before trying again.
const RETRY_S: [u64; 4] = [5, 15, 30, 60];
/// The time a command has to be accepted there, within the protocol's 5 s.
const ACCEPT_WAIT: Duration = Duration::from_secs(4);

pub struct Conf {
    pub link: String,
    pub address: String,
    pub token: String,
    pub name: String,
}

pub enum ToLink {
    /// The devices shown from this home now.
    Watch(Vec<String>),
    Command {
        params: Box<CommandParams>,
        remote: String,
        reply: Reply<()>,
    },
}

pub enum FromLink {
    State {
        link: String,
        state: NetworkState,
        detail: Option<String>,
    },
    /// The other home described a shown device again.
    Seen { shown: Shown, available: Availability },
    /// A shown device is no longer there for the link.
    Gone { link: String, remote: String },
    /// A device read for `show`.
    Shown {
        shown: Shown,
        available: Availability,
        name: Option<String>,
    },
}

/// A command's operation there, and the one here.
enum Mapped {
    Op { there: String, here: String },
}

pub async fn run(
    conf: Conf,
    mut remotes: Vec<String>,
    mut rx: mpsc::Receiver<ToLink>,
    back: mpsc::Sender<FromLink>,
    notifier: Notifier,
) {
    let (map_tx, mut map_rx) = mpsc::channel::<Mapped>(IN_FLIGHT);
    let mut ops: HashMap<String, String> = HashMap::new();
    let mut early: VecDeque<(String, Value)> = VecDeque::new();
    let mut tries = 0usize;
    let state = |s: NetworkState, detail: Option<String>| FromLink::State {
        link: conf.link.clone(),
        state: s,
        detail,
    };
    loop {
        let ws = net::events(&conf.address, &conf.token).await;
        let mut ws = match ws {
            Ok(ws) => ws,
            Err(f) => {
                let detail = match f {
                    Fault::Refused => format!("{} withdrew the link", conf.name),
                    Fault::Unreachable(_) => format!("{} is not reachable", conf.name),
                };
                let _ = back.send(state(NetworkState::Failed, Some(detail.clone()))).await;
                let wait = Duration::from_secs(RETRY_S[tries.min(RETRY_S.len() - 1)]);
                tries += 1;
                // Meanwhile commands are refused, and the devices shown follow.
                let until = tokio::time::Instant::now() + wait;
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep_until(until) => break,
                        m = rx.recv() => match m {
                            None => return,
                            Some(ToLink::Watch(r)) => remotes = r,
                            Some(ToLink::Command { reply, .. }) => {
                                let _ = reply.send(Err(RpcError::new(code::NOT_READY, detail.clone())));
                            }
                        },
                    }
                }
                continue;
            }
        };
        tries = 0;
        let _ = back.send(state(NetworkState::Running, None)).await;
        if subscribe(&mut ws, &remotes, false).await.is_err() {
            continue;
        }
        let refused = loop {
            tokio::select! {
                m = ws.next() => {
                    let Some(Ok(m)) = m else { break None };
                    let Message::Text(t) = m else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else { continue };
                    match v["type"].as_str() {
                        Some("state" | "changed") => frame(&conf, &v, &remotes, &back, &notifier).await,
                        Some("operation") => {
                            let there = v["data"]["id"].as_str().unwrap_or_default().to_owned();
                            match ops.get(&there) {
                                Some(here) => {
                                    if outcome(&conf, here, &v["data"], &notifier) {
                                        ops.remove(&there);
                                    }
                                }
                                None => {
                                    if early.len() >= EARLY {
                                        early.pop_front();
                                    }
                                    early.push_back((there, v["data"].clone()));
                                }
                            }
                        }
                        Some("reload") => {
                            if subscribe(&mut ws, &remotes, true).await.is_err() {
                                break None;
                            }
                        }
                        Some("refused") => {
                            break Some(v["error"]["message"].as_str().unwrap_or("refused").to_owned());
                        }
                        _ => {}
                    }
                }
                m = rx.recv() => match m {
                    None => {
                        let _ = ws.close(None).await;
                        return;
                    }
                    Some(ToLink::Watch(r)) => {
                        let new: Vec<String> = r.iter().filter(|x| !remotes.contains(x)).cloned().collect();
                        let old: Vec<String> = remotes.iter().filter(|x| !r.contains(x)).map(|x| format!("values:{x}")).collect();
                        remotes = r;
                        let topics: Vec<String> = new.iter().map(|x| format!("values:{x}")).collect();
                        let mut ok = true;
                        if !old.is_empty() {
                            ok &= ws.send(text(json!({ "op": "unsub", "topics": old }))).await.is_ok();
                        }
                        if !topics.is_empty() {
                            // The devices topic again, for the new devices' descriptions.
                            ok &= ws.send(text(json!({ "op": "unsub", "topics": ["devices"] }))).await.is_ok();
                            let mut all = vec!["devices".to_owned()];
                            all.extend(topics);
                            ok &= ws.send(text(json!({ "op": "sub", "topics": all }))).await.is_ok();
                        }
                        if !ok {
                            break None;
                        }
                    }
                    Some(ToLink::Command { params, remote, reply }) => {
                        if ops.len() >= IN_FLIGHT {
                            let _ = reply.send(Err(RpcError::new(code::BUSY, "too many commands at once")));
                            continue;
                        }
                        tokio::spawn(command(
                            Conf { link: conf.link.clone(), address: conf.address.clone(), token: conf.token.clone(), name: conf.name.clone() },
                            params, remote, reply, map_tx.clone(), notifier.clone(),
                        ));
                    }
                },
                Some(Mapped::Op { there, here }) = map_rx.recv() => {
                    let done = match early.iter().position(|(id, _)| *id == there) {
                        Some(i) => early.remove(i).is_some_and(|(_, op)| outcome(&conf, &here, &op, &notifier)),
                        None => false,
                    };
                    if !done {
                        ops.insert(there, here);
                    }
                }
            }
        };
        let detail = match refused {
            Some(why) => format!("{}: {why}", conf.name),
            None => format!("{} is not reachable", conf.name),
        };
        let _ = back.send(state(NetworkState::Failed, Some(detail))).await;
        // The commands waiting for an outcome get none from there.
        for (_, here) in ops.drain() {
            notifier.operation(
                Operation::new(&here, OpState::Unknown)
                    .evidence(format!("{} stopped answering before the outcome", conf.name)),
            );
        }
        tokio::time::sleep(Duration::from_secs(RETRY_S[0])).await;
    }
}

fn text(v: Value) -> Message {
    Message::Text(v.to_string().into())
}

/// Subscribes to the devices, the link's operations and each shown device's values.
async fn subscribe(ws: &mut net::Events, remotes: &[String], again: bool) -> Result<(), ()> {
    let mut topics = vec!["devices".to_owned(), "operations".to_owned()];
    topics.extend(remotes.iter().map(|r| format!("values:{r}")));
    if again {
        ws.send(text(json!({ "op": "unsub", "topics": topics })))
            .await
            .map_err(|_| ())?;
    }
    ws.send(text(json!({ "op": "sub", "topics": topics })))
        .await
        .map_err(|_| ())
}

/// A topic's state or change from the other home.
async fn frame(
    conf: &Conf,
    v: &Value,
    remotes: &[String],
    back: &mpsc::Sender<FromLink>,
    notifier: &Notifier,
) {
    let topic = v["topic"].as_str().unwrap_or_default();
    let Some(data) = v["data"].as_array() else { return };
    if topic == "devices" {
        let mut seen = Vec::new();
        for d in data {
            let Some(id) = d["id"].as_str() else { continue };
            if !remotes.iter().any(|r| r == id) {
                continue;
            }
            if d.get("removed").is_some() {
                let _ = back
                    .send(FromLink::Gone {
                        link: conf.link.clone(),
                        remote: id.to_owned(),
                    })
                    .await;
                continue;
            }
            seen.push(id.to_owned());
            if let Some(shown) = remote::shown_of(&conf.link, d) {
                let _ = back
                    .send(FromLink::Seen {
                        shown,
                        available: remote::available(d),
                    })
                    .await;
            }
        }
        // The whole list: a device not in it is not there for the link.
        if v["type"] == "state" {
            for r in remotes.iter().filter(|r| !seen.contains(r)) {
                let _ = back
                    .send(FromLink::Gone {
                        link: conf.link.clone(),
                        remote: r.clone(),
                    })
                    .await;
            }
        }
        return;
    }
    let Some(remote) = topic.strip_prefix("values:") else {
        return;
    };
    if !remotes.iter().any(|r| r == remote) {
        return;
    }
    let here = remote::device_id(&conf.link, remote);
    for item in data {
        // Readings of a place topic name their device; only ours count.
        if item["device"].as_str().is_some_and(|d| d != remote) {
            continue;
        }
        match remote::item(&here, item) {
            Some(Item::Reading(r)) => notifier.reading(r),
            Some(Item::Event(e)) => notifier.event(&e.device, &e.part, &e.capability, &e.event, e.data),
            None => {}
        }
    }
}

/// An operation there, told here; true once it has ended.
fn outcome(conf: &Conf, here: &str, op: &Value, notifier: &Notifier) -> bool {
    let Some(state) = remote::op_state(op) else {
        return false;
    };
    if !state.is_final() {
        return false;
    }
    let evidence = op["evidence"].as_str().map(|e| format!("{}: {e}", conf.name));
    let error = op["error"].as_str().map(|e| format!("{}: {e}", conf.name));
    notifier.operation(Operation::new(here, state).evidence(evidence).error(error));
    true
}

/// Sends a command there and answers whether it was accepted.
async fn command(
    conf: Conf,
    p: Box<CommandParams>,
    remote: String,
    reply: Reply<()>,
    mapped: mpsc::Sender<Mapped>,
    notifier: Notifier,
) {
    let secs = (p.deadline_ms / 1000).clamp(1, 60);
    let body = json!({
        "part": p.part, "capability": p.capability, "command": p.command,
        "args": p.args, "timeout": format!("PT{secs}S"),
    });
    let path = format!("/api/v1/devices/{remote}/command");
    let a = net::request(
        &conf.address,
        &conf.token,
        hyper::Method::POST,
        &path,
        Some(&body),
        ACCEPT_WAIT,
    )
    .await;
    let r = match a {
        Ok(a) if a.status == 202 || a.status == 200 => {
            let there = a.json["id"].as_str().unwrap_or_default().to_owned();
            if remote::op_state(&a.json).is_some_and(|s| s.is_final()) {
                outcome(&conf, &p.op, &a.json, &notifier);
            } else {
                let _ = mapped
                    .send(Mapped::Op {
                        there,
                        here: p.op.clone(),
                    })
                    .await;
            }
            Ok(())
        }
        Ok(a) => {
            let why = a.json["error"]["message"]
                .as_str()
                .unwrap_or("refused")
                .to_owned();
            let c = match (a.status, a.json["error"]["code"].as_str()) {
                (403, _) => code::NOT_PERMITTED,
                (404, _) => code::UNKNOWN_DEVICE,
                (_, Some("unsupported_command")) => code::UNSUPPORTED_COMMAND,
                (422, _) => code::INVALID_ARGUMENTS,
                (429 | 503, _) => code::BUSY,
                _ => code::NOT_READY,
            };
            Err(RpcError::new(c, format!("{}: {why}", conf.name)))
        }
        Err(Fault::Refused) => Err(RpcError::new(
            code::NOT_PERMITTED,
            format!("{} withdrew the link", conf.name),
        )),
        Err(Fault::Unreachable(_)) => Err(RpcError::new(
            code::NOT_READY,
            format!("{} is not reachable", conf.name),
        )),
    };
    let _ = reply.send(r);
}
