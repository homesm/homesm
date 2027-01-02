//! The MQTT broker: one connection for the module, with HomeSM's own MQTT
//! client (MQTT 3.1.1, QoS 0, keep-alive 30 s), which connects again by
//! itself after 1 s, doubling to 60 s. It follows every bridge's topics
//! (`+/bridge/info`, `+/bridge/devices`, `+/bridge/state`)
//! and the state and availability topics of each device added, and
//! publishes the commands, never retained.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use homesm_mqtt::client::{self, Address, Event, Options};
use tokio::sync::mpsc;

use crate::store::Broker;

/// The largest packet: a bridge's list of devices grows with its network.
pub const MAX_PACKET: usize = 8 * 1024 * 1024 + 1024;
/// The largest message passed on that is not a bridge's list.
pub const MAX_MESSAGE: usize = 256 * 1024;
/// Requests waiting in the client's queue, at most.
const CLIENT_QUEUE: usize = 64;
/// Subscriptions sent in one packet, at most.
const BATCH: usize = 16;
/// The topics of every bridge, whatever its base topic, and Home Assistant's
/// discovery configs, per entity and per device.
pub const BRIDGE_FILTERS: [&str; 5] = [
    "+/bridge/info",
    "+/bridge/devices",
    "+/bridge/state",
    "homeassistant/+/+/config",
    "homeassistant/+/+/+/config",
];

#[derive(Debug)]
pub enum FromBroker {
    /// Connected, or not with the reason.
    Up(Result<(), String>),
    Message {
        topic: String,
        payload: Bytes,
    },
}

#[derive(Debug)]
pub enum ToBroker {
    /// The whole set of device topics to follow, whenever it changes.
    Topics(BTreeSet<String>),
    Publish {
        topic: String,
        payload: Vec<u8>,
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

fn options(cfg: &Broker, socket: Option<&Path>, client_id: String, connect_timeout: Duration) -> Options {
    let address = if cfg.home {
        Address::Unix(socket.map(Path::to_path_buf).unwrap_or_default())
    } else {
        Address::Tcp {
            host: cfg.host.clone(),
            port: cfg.port,
        }
    };
    let mut o = Options::new(client_id, address);
    if !cfg.home && !cfg.user.is_empty() {
        o = o.credentials(&cfg.user, &cfg.password);
    }
    o.keep_alive = Duration::from_secs(30);
    o.max_packet = MAX_PACKET;
    o.connect_timeout = connect_timeout;
    o
}

/// Tries a broker before it is saved: connects and waits for its answer.
pub async fn test(cfg: &Broker, socket: Option<&Path>) -> Result<(), String> {
    let place = place_of(cfg);
    if cfg.home && socket.is_none() {
        return Err("HomeSM's MQTT broker is not on this machine".into());
    }
    let id = format!("homesm-mqtt-test-{}", homesm_base::ids::random(6));
    let o = options(cfg, socket, id, Duration::from_secs(4));
    match tokio::time::timeout(Duration::from_secs(4), client::try_connect(&o)).await {
        Ok(r) => r.map_err(|e| e.plain(&place)),
        Err(_) => Err(format!("{place} did not answer within 4 s")),
    }
}

/// Starts the broker task.
pub fn start(
    cfg: Broker,
    socket: Option<PathBuf>,
    out: mpsc::Sender<FromBroker>,
) -> (mpsc::Sender<ToBroker>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(64);
    (tx, tokio::spawn(run(cfg, socket, rx, out)))
}

async fn run(
    cfg: Broker,
    socket: Option<PathBuf>,
    mut asked: mpsc::Receiver<ToBroker>,
    out: mpsc::Sender<FromBroker>,
) {
    let place = place_of(&cfg);
    let id = format!("homesm-mqtt-{}", homesm_base::ids::random(8));
    let (client, mut events) = client::start(
        options(&cfg, socket.as_deref(), id, Duration::from_secs(5)),
        CLIENT_QUEUE,
    );
    let fixed: BTreeSet<String> = BRIDGE_FILTERS.iter().map(|s| (*s).to_owned()).collect();
    let mut want: BTreeSet<String> = fixed.clone();
    let mut have: BTreeSet<String> = BTreeSet::new();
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
                    let _ = out.send(FromBroker::Up(Ok(()))).await;
                }
                Some(Event::Message(m)) => {
                    // A bridge's list and a discovery config are waited for:
                    // dropping either would leave devices unknown.
                    let big = m.topic.ends_with("/bridge/devices") || m.topic.ends_with("/config");
                    if big || m.payload.len() <= MAX_MESSAGE {
                        // A bridge's list is waited for: dropping it would
                        // leave its devices unknown until it changes.
                        let msg = FromBroker::Message { topic: m.topic, payload: Bytes::from(m.payload) };
                        if big {
                            let _ = out.send(msg).await;
                        } else {
                            let _ = out.try_send(msg);
                        }
                    }
                }
                Some(Event::Lost(e)) => {
                    let why = e.plain(&place);
                    if connected {
                        tracing::warn!("{why}");
                    }
                    connected = false;
                    have.clear();
                    let _ = out.send(FromBroker::Up(Err(why))).await;
                }
                None => break,
            },
            t = asked.recv() => match t {
                Some(ToBroker::Topics(t)) => want = fixed.iter().cloned().chain(t).collect(),
                Some(ToBroker::Publish { topic, payload }) => {
                    if connected && client.try_publish(topic.clone(), payload, false).is_err() {
                        tracing::warn!("the MQTT connection is busy: {topic} was not sent");
                    }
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

/// A topic's base (its first level) and what follows it.
pub fn split_base(topic: &str) -> Option<(&str, &str)> {
    topic.split_once('/')
}
