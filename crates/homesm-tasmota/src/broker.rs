//! The MQTT broker, when one is set: one connection for the module (MQTT
//! 3.1.1, QoS 0, keep-alive 30 s) that subscribes to the topics of each
//! device using it (`stat/<topic>/+`, `tele/<topic>/+`) and passes on what
//! they publish. Commands go over HTTP: on HomeSM's own broker it publishes
//! only requests on mqttsm's control topic (the accounts of the devices it
//! moves there). HomeSM's own MQTT client connects again by itself after
//! 1 s, doubling to 60 s.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bytes::Bytes;
use homesm_mqtt::client::{self, Address, Client, Event, Options};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::store::Broker;

/// The largest MQTT packet, and the largest message passed on.
pub const MAX_PACKET: usize = 32 * 1024;
pub const MAX_MESSAGE: usize = 16 * 1024;
/// Requests waiting in the client's queue, at most.
const CLIENT_QUEUE: usize = 32;
/// Subscriptions sent in one packet, at most.
const BATCH: usize = 16;
/// Control requests waiting for their answer, at most; and how long one
/// waits.
const MAX_PENDING: usize = 16;
pub const ANSWER: Duration = Duration::from_secs(5);

/// What the module asks the broker task.
#[derive(Debug)]
pub enum ToBroker {
    /// The whole set of device topics, whenever it changes.
    Topics(BTreeSet<String>),
    /// A request on HomeSM's own broker's control topic
    /// (`docs/modules/mqttsm.md#accounts-for-devices`): its answer, or why
    /// there is none, comes on `reply`.
    Control {
        body: Map<String, Value>,
        reply: Option<oneshot::Sender<Result<Value, String>>>,
    },
}

/// Asks HomeSM's own broker and waits for its answer.
pub async fn ask(tx: &mpsc::Sender<ToBroker>, body: Map<String, Value>) -> Result<Value, String> {
    let (reply, answer) = oneshot::channel();
    tx.send(ToBroker::Control {
        body,
        reply: Some(reply),
    })
    .await
    .map_err(|_| "the module's MQTT connection has stopped".to_owned())?;
    match tokio::time::timeout(ANSWER, answer).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err("the module's MQTT connection has stopped".into()),
        Err(_) => Err(format!(
            "HomeSM's MQTT broker did not answer within {} s",
            ANSWER.as_secs()
        )),
    }
}

/// The request that removes an account.
pub fn remove_account(name: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("command".into(), "remove_account".into());
    m.insert("name".into(), name.into());
    m
}

/// What the broker task tells the module.
#[derive(Debug)]
pub enum FromBroker {
    /// Connected, or not with the reason.
    Up(Result<(), String>),
    Message {
        topic: String,
        payload: Bytes,
    },
}

/// The broker as it stands in a sentence.
pub fn place_of(cfg: &Broker) -> String {
    if cfg.home {
        "HomeSM's MQTT broker".into()
    } else {
        format!("the broker at {}:{}", cfg.host, cfg.port)
    }
}

fn options(
    cfg: &Broker,
    socket: Option<&std::path::Path>,
    client_id: String,
    connect_timeout: Duration,
) -> Options {
    let address = if cfg.home {
        Address::Unix(socket.map(std::path::Path::to_path_buf).unwrap_or_default())
    } else {
        Address::Tcp {
            host: cfg.host.clone(),
            port: cfg.port,
        }
    };
    let mut o = Options::new(client_id, address);
    if !cfg.home {
        o = o.credentials(&cfg.user, &cfg.password);
    }
    o.keep_alive = Duration::from_secs(30);
    o.max_packet = MAX_PACKET;
    o.connect_timeout = connect_timeout;
    o
}

/// Tries a broker before it is saved: connects and waits for its answer.
pub async fn test(cfg: &Broker, socket: Option<&std::path::Path>) -> Result<(), String> {
    let place = place_of(cfg);
    if cfg.home && socket.is_none() {
        return Err("HomeSM's MQTT broker is not on this machine".into());
    }
    let id = format!("homesm-tasmota-test-{}", homesm_base::ids::random(6));
    let o = options(cfg, socket, id, Duration::from_secs(4));
    match tokio::time::timeout(Duration::from_secs(4), client::try_connect(&o)).await {
        Ok(r) => r.map_err(|e| e.plain(&place)),
        Err(_) => Err(format!("{place} did not answer within 4 s")),
    }
}

/// The topic filters of a device's topic.
fn filters(topic: &str) -> [String; 2] {
    [format!("stat/{topic}/+"), format!("tele/{topic}/+")]
}

/// Starts the broker task, which takes the devices' topics and control
/// requests on the sender it returns.
pub fn start(
    cfg: Broker,
    socket: Option<std::path::PathBuf>,
    out: mpsc::Sender<FromBroker>,
) -> (mpsc::Sender<ToBroker>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(16);
    (tx, tokio::spawn(run(cfg, socket, rx, out)))
}

type Pending = HashMap<String, oneshot::Sender<Result<Value, String>>>;

async fn run(
    cfg: Broker,
    socket: Option<std::path::PathBuf>,
    mut asked: mpsc::Receiver<ToBroker>,
    out: mpsc::Sender<FromBroker>,
) {
    let place = place_of(&cfg);
    let id = format!("homesm-tasmota-{}", homesm_base::ids::random(8));
    // Where HomeSM's own broker answers this connection's control requests.
    let reply_topic = format!("{}{id}", homesm_mqtt::control::REPLY);
    let (client, mut events) = client::start(
        options(&cfg, socket.as_deref(), id, Duration::from_secs(5)),
        CLIENT_QUEUE,
    );
    let mut want: BTreeSet<String> = BTreeSet::new();
    let mut have: BTreeSet<String> = BTreeSet::new();
    let mut pending: Pending = HashMap::new();
    let mut connected = false;
    // Subscriptions the client's queue had no room for are sent again.
    let mut retry = tokio::time::interval(Duration::from_secs(1));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = retry.tick(), if connected && want != have => {}
            ev = events.recv() => match ev {
                Some(Event::Connected) => {
                    tracing::info!("connected to {place}");
                    connected = true;
                    have.clear();
                    if cfg.home {
                        // Before any request: the broker takes a connection's
                        // packets in order.
                        let _ = client.try_subscribe_many(vec![reply_topic.clone()]);
                    }
                    let _ = out.try_send(FromBroker::Up(Ok(())));
                }
                Some(Event::Message(m)) => {
                    if m.topic == reply_topic {
                        answered(&mut pending, &m.payload);
                    } else if m.payload.len() <= MAX_MESSAGE {
                        let _ = out.try_send(FromBroker::Message { topic: m.topic, payload: Bytes::from(m.payload) });
                    }
                }
                Some(Event::Lost(e)) => {
                    let why = e.plain(&place);
                    if connected {
                        tracing::warn!("{why}");
                    }
                    connected = false;
                    have.clear();
                    for (_, tx) in pending.drain() {
                        let _ = tx.send(Err(why.clone()));
                    }
                    let _ = out.try_send(FromBroker::Up(Err(why)));
                }
                None => break,
            },
            t = asked.recv() => match t {
                Some(ToBroker::Topics(t)) => want = t.iter().flat_map(|t| filters(t)).collect(),
                Some(ToBroker::Control { body, reply }) => {
                    let up = connected && cfg.home;
                    control(&client, up, &reply_topic, &mut pending, body, reply);
                }
                None => break,
            },
        }
        if connected {
            for gone in have.difference(&want).cloned().collect::<Vec<_>>() {
                if client.try_unsubscribe(gone.clone()).is_ok() {
                    have.remove(&gone);
                }
            }
            // Every batch at once: waiting for the next message before the
            // next batch left devices unfollowed while nothing came.
            loop {
                let new: Vec<String> = want.difference(&have).take(BATCH).cloned().collect();
                if new.is_empty() || client.try_subscribe_many(new.clone()).is_err() {
                    break;
                }
                have.extend(new);
            }
        }
    }
    let _ = client.try_disconnect();
}

/// Publishes a control request with an id of its own and the topic of the
/// answer; the answer is waited for when someone asks for it.
fn control(
    client: &Client,
    up: bool,
    reply_topic: &str,
    pending: &mut Pending,
    mut body: Map<String, Value>,
    reply: Option<oneshot::Sender<Result<Value, String>>>,
) {
    pending.retain(|_, tx| !tx.is_closed());
    let refused = if !up {
        Some("HomeSM's MQTT broker is not connected")
    } else if pending.len() >= MAX_PENDING {
        Some("too many requests are waiting for HomeSM's MQTT broker")
    } else {
        None
    };
    if let Some(why) = refused {
        if let Some(r) = reply {
            let _ = r.send(Err(why.into()));
        }
        return;
    }
    let request = homesm_base::ids::random(10);
    body.insert("request".into(), request.clone().into());
    body.insert("reply".into(), reply_topic.into());
    let payload = Value::Object(body).to_string().into_bytes();
    match client.try_publish(homesm_mqtt::control::TOPIC.into(), payload, false) {
        Ok(()) => {
            if let Some(r) = reply {
                pending.insert(request, r);
            }
        }
        Err(_) => {
            if let Some(r) = reply {
                let _ = r.send(Err("the module's MQTT connection is busy".into()));
            }
        }
    }
}

/// An answer on the reply topic, for the request it names.
fn answered(pending: &mut Pending, payload: &[u8]) {
    let Ok(v) = serde_json::from_slice::<Value>(payload) else {
        return;
    };
    let Some(tx) = v["request"].as_str().and_then(|r| pending.remove(r)) else {
        return;
    };
    let r = if v["ok"] == true {
        Ok(v)
    } else {
        Err(v["error"]
            .as_str()
            .unwrap_or("HomeSM's MQTT broker refused the request")
            .to_owned())
    };
    let _ = tx.send(r);
}

/// A message's topic as prefix, device topic and last level:
/// `("tele", "tasmota_1BBA5C", "STATE")`.
pub fn split(topic: &str) -> Option<(&str, &str, &str)> {
    let (prefix, rest) = topic.split_once('/')?;
    let (device, last) = rest.rsplit_once('/')?;
    (!device.is_empty() && !device.contains('/')).then_some((prefix, device, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_reach_their_request() {
        let mut pending = Pending::new();
        let (tx, mut rx) = oneshot::channel();
        pending.insert("r1".into(), tx);
        answered(&mut pending, b"{\"request\":\"r2\",\"ok\":true}");
        assert_eq!(pending.len(), 1, "another request's answer");
        answered(&mut pending, b"not json");
        answered(
            &mut pending,
            b"{\"request\":\"r1\",\"ok\":false,\"error\":\"full\"}",
        );
        assert!(pending.is_empty());
        assert_eq!(rx.try_recv().unwrap(), Err("full".to_owned()));
    }

    #[test]
    fn topics_are_split() {
        assert_eq!(
            split("tele/tasmota_1BBA5C/STATE"),
            Some(("tele", "tasmota_1BBA5C", "STATE"))
        );
        assert_eq!(split("stat/plug/POWER1"), Some(("stat", "plug", "POWER1")));
        assert_eq!(split("tele/a/b/STATE"), None);
        assert_eq!(split("tele/STATE"), None);
        assert_eq!(
            filters("plug"),
            ["stat/plug/+".to_owned(), "tele/plug/+".to_owned()]
        );
    }
}
