//! The Bluetooth proxies the module listens through (`proxy.rs` is one
//! proxy's task): the hub's own on an SMHUB whose proxy holds the radio,
//! used without being asked, and the ESPHome proxies a person adds in the
//! set-up conversation "Bluetooth proxies", found by mDNS or entered by
//! address, each with its API key.

use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_esphome::bluetooth::Mode;
use homesm_esphome::conn;
use homesm_modkit::Reply;
use homesm_protocol::{Choice, SetupStep, Step};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

pub use homesm_esphome::mdns::Found;

use crate::proxy::{self, Link, MAX_PROXIES, Spec};
use crate::store::{HubProxy, SavedProxy};
use crate::{FlowState, Module, Proxy, picked, waiting};

/// The hub's own proxy's id among the proxies.
pub const HUB: &str = "hub";
/// How long a search for ESPHome devices listens for answers.
const DISCOVERY: Duration = Duration::from_secs(3);
/// How long the module waits for the proxies' tasks to say goodbye when it
/// stops.
const GOODBYE: Duration = Duration::from_secs(1);

/// What the module's own tasks tell it.
pub enum Inner {
    /// A search for ESPHome devices ended.
    Found { flow_id: String, found: Vec<Found> },
    /// A proxy was tried for the set-up conversation.
    Tried(Box<Tried>),
}

pub struct Tried {
    flow_id: String,
    reply: Reply<SetupStep>,
    /// The proxy changed (`hub`, or its id), or none for a new one.
    proxy: Option<String>,
    address: String,
    key: Option<String>,
    result: Result<Probe, String>,
}

/// What a proxy that answered said about itself.
pub struct Probe {
    name: String,
    friendly: String,
    /// Twelve hexadecimal digits.
    mac: Option<String>,
}

/// Whether a conversation's state belongs to "Bluetooth proxies".
pub fn of_proxies(s: &FlowState) -> bool {
    match s {
        FlowState::Proxies
        | FlowState::ProxyMenu { .. }
        | FlowState::Searching
        | FlowState::ProxyFound { .. }
        | FlowState::ProxyForm { .. }
        | FlowState::Trying => true,
        FlowState::Failed { back } => of_proxies(back),
        _ => false,
    }
}

/// How a proxy passes advertisements on, in words.
pub fn how(raw: bool, mode: Option<Mode>) -> String {
    let form = if raw {
        "raw advertisements"
    } else {
        "advertisements taken apart by the proxy"
    };
    match mode {
        Some(Mode::Active) => format!("{form}, scanning actively"),
        Some(Mode::Passive) => format!("{form}, scanning passively"),
        None => form.to_owned(),
    }
}

/// An API key as ESPHome shows it: 32 bytes in base64.
pub fn parse_key(text: &str) -> Result<[u8; 32], String> {
    let bytes = BASE64_STANDARD
        .decode(text.trim())
        .map_err(|_| "The key is not base64.".to_owned())?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| "The key is 44 characters, ending in =, as in the proxy's configuration.".to_owned())
}

/// `aabbcc000001` from `AA:BB:CC:00:00:01`.
fn mac_digits(mac: &str) -> Option<String> {
    let d: String = mac
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (d.len() == 12).then_some(d)
}

/// Why a proxy cannot be used, in words for the set-up conversation.
fn words(address: &str, e: &conn::Error) -> String {
    match e {
        conn::Error::Unreachable(_) => format!("Nothing answered at {address}."),
        conn::Error::NeedsKey => {
            "It uses encryption: its key is needed (api: encryption: key in its configuration).".into()
        }
        conn::Error::NotEncrypted => "It has no encryption: leave the key empty.".into(),
        conn::Error::WrongKey => "It refused the key.".into(),
        conn::Error::TimedOut => "It did not answer in time.".into(),
        other => format!("It cannot be used: {other}."),
    }
}

async fn probe(address: String, key: Option<[u8; 32]>, hub: bool) -> Result<Probe, String> {
    match proxy::open(&address, key, hub, proxy::PROBE).await {
        Ok(s) => {
            let is_proxy = s.info.bluetooth_proxy();
            let p = Probe {
                name: if s.info.name.is_empty() {
                    s.hello.name.clone()
                } else {
                    s.info.name.clone()
                },
                friendly: s.info.friendly_name.clone(),
                mac: mac_digits(&s.info.mac_address),
            };
            s.conn.close().await;
            if is_proxy {
                Ok(p)
            } else {
                let mut why = proxy::NOT_A_PROXY.to_owned();
                if let Some(f) = why.get_mut(..1) {
                    f.make_ascii_uppercase();
                }
                Err(format!("{why}."))
            }
        }
        Err(e) => Err(words(&address, &e)),
    }
}

fn form(text: &str, address: Option<&str>) -> Step {
    let mut properties = Map::new();
    if let Some(a) = address {
        properties.insert(
            "address".into(),
            json!({
                "type": "string",
                "title": "Address",
                "description": "Its IP address or host name, with :port when it is not 6053.",
                "minLength": 1,
                "maxLength": 259,
                "default": a
            }),
        );
    }
    properties.insert(
        "key".into(),
        json!({
            "type": "string",
            "title": "Encryption key",
            "description": "Its API key (api: encryption: key), 44 characters; empty for a proxy without encryption.",
            "maxLength": 64,
            "format": "password"
        }),
    );
    let required: Vec<&str> = if address.is_some() {
        vec!["address"]
    } else {
        Vec::new()
    };
    Step::form(
        if address.is_some() {
            "The Bluetooth proxy"
        } else {
            "The hub's ESPHome key"
        },
        Some(text.into()),
        json!({ "type": "object", "required": required, "properties": properties }),
    )
}

fn text_of<'a>(input: &'a Map<String, Value>, k: &str) -> &'a str {
    input.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

impl Module {
    fn hub_key(&self) -> [u8; 32] {
        match self.store.hub_proxy.as_ref().and_then(|h| h.key.as_deref()) {
            Some(k) => parse_key(k).unwrap_or_else(|why| {
                tracing::warn!("the hub's own proxy: its stored key is unusable: {why}");
                proxy::HUB_KEY
            }),
            None => proxy::HUB_KEY,
        }
    }

    /// Starts listening through the hub's own proxy (unless turned off) and
    /// every proxy that was added.
    pub(crate) fn start_proxies(&mut self) {
        if let Some(addr) = self.hub.clone()
            && !self.store.hub_proxy.as_ref().is_some_and(|h| h.off)
        {
            let key = self.hub_key();
            self.spawn_proxy(HUB, addr, Some(key), true, None);
        }
        for p in self.store.proxies.clone() {
            let key = p.key.as_deref().and_then(|k| match parse_key(k) {
                Ok(k) => Some(k),
                Err(why) => {
                    tracing::warn!("{}: its stored key is unusable: {why}", p.id);
                    None
                }
            });
            self.spawn_proxy(&p.id, p.address, key, false, p.name);
        }
    }

    fn spawn_proxy(
        &mut self,
        id: &str,
        host: String,
        key: Option<[u8; 32]>,
        hub: bool,
        label: Option<String>,
    ) {
        if self.proxies.len() >= MAX_PROXIES {
            tracing::warn!("{id}: at most {MAX_PROXIES} proxies are listened through");
            return;
        }
        let via = self.next_via;
        self.next_via = self.next_via.checked_add(1).unwrap_or(1);
        let (stop, stop_rx) = oneshot::channel();
        let spec = Spec {
            via,
            host: host.clone(),
            key,
            hub,
        };
        let task = tokio::spawn(proxy::run(
            spec,
            self.note_tx.clone(),
            self.want.subscribe(),
            stop_rx,
        ));
        self.proxies.insert(
            via,
            Proxy {
                id: id.to_owned(),
                label: label.unwrap_or_else(|| host.clone()),
                host,
                link: Link::Connecting,
                stop: Some(stop),
                task: Some(task),
            },
        );
    }

    /// Stops listening through a proxy; its task says goodbye by itself.
    fn stop_proxy(&mut self, id: &str) {
        self.proxies.retain(|_, p| p.id != id);
    }

    /// Stops every proxy's task, waiting a moment for each to give back its
    /// scanner's mode and say goodbye.
    pub(crate) async fn stop_proxies(&mut self) {
        let tasks: Vec<_> = std::mem::take(&mut self.proxies)
            .into_values()
            .filter_map(|mut p| {
                p.stop.take();
                p.task.take()
            })
            .collect();
        let by = Instant::now() + GOODBYE;
        for t in tasks {
            let _ = tokio::time::timeout_at(by, t).await;
        }
    }

    pub(crate) fn on_link(&mut self, via: u16, link: Link) {
        let Some(p) = self.proxies.get_mut(&via) else {
            return;
        };
        if p.link == link {
            return;
        }
        let mut named = None;
        if let Link::Listening { name, .. } = &link
            && !name.is_empty()
            && p.label != *name
        {
            p.label = name.clone();
            named = Some((p.id.clone(), name.clone()));
        }
        p.link = link;
        if let Some((id, name)) = named
            && let Some(s) = self.store.proxies.iter_mut().find(|s| s.id == id)
            && s.name.as_deref() != Some(name.as_str())
        {
            s.name = Some(name);
            self.save();
        }
        let health = self.health();
        tracing::info!("{}", health.detail.as_deref().unwrap_or_default());
        self.notifier.health(health);
    }

    pub(crate) fn on_inner(&mut self, i: Inner) {
        match i {
            Inner::Found { flow_id, found } => {
                if !self
                    .flows
                    .get(&flow_id)
                    .is_some_and(|f| f.state == FlowState::Searching)
                {
                    return;
                }
                let found: Vec<Found> = found.into_iter().take(64).collect();
                let step = self.found_step(&found);
                self.set_state(&flow_id, FlowState::ProxyFound { found });
                self.notifier.setup_updated(SetupStep::new(flow_id, step));
            }
            Inner::Tried(t) => self.tried(*t),
        }
    }

    fn proxy_words(&self, p: &Proxy) -> String {
        match &p.link {
            Link::Connecting => format!("{} · connecting", p.host),
            Link::Listening { raw, mode, .. } => format!("{} · listening: {}", p.host, how(*raw, *mode)),
            Link::Down(why) => format!("{} · {why}", p.host),
        }
    }

    /// The list of proxies, and what can be done.
    pub(crate) fn proxies_step(&self) -> Step {
        let mut choices = Vec::new();
        let hub_off = self.store.hub_proxy.as_ref().is_some_and(|h| h.off);
        if self.hub.is_some() && hub_off {
            choices.push(
                Choice::new(format!("p:{HUB}"), "This hub's own Bluetooth proxy")
                    .text("Not listened through."),
            );
        }
        for p in self.proxies.values() {
            choices.push(
                Choice::new(
                    format!("p:{}", p.id),
                    if p.id == HUB {
                        "This hub's own Bluetooth proxy".into()
                    } else {
                        p.label.clone()
                    },
                )
                .text(self.proxy_words(p)),
            );
        }
        if self.proxies.len() < MAX_PROXIES {
            choices.push(
                Choice::new("add", "Add a Bluetooth proxy")
                    .text("An ESPHome device with bluetooth_proxy in its configuration."),
            );
        }
        choices.push(Choice::new("done", "Done"));
        Step::choice(
            "Bluetooth proxies",
            Some("An ESPHome Bluetooth proxy passes on the Bluetooth advertisements it hears; the module listens through each one here, and a device is read the same whichever radio hears it.".into()),
            choices,
        )
    }

    fn menu_step(&self, id: &str) -> Step {
        let hub = id == HUB;
        let mut choices = Vec::new();
        if hub {
            let off = self.store.hub_proxy.as_ref().is_some_and(|h| h.off);
            choices.push(
                Choice::new("key", "Give the hub's ESPHome key")
                    .text("Only when it was changed on the hub's ESPHome page."),
            );
            choices.push(if off {
                Choice::new("on", "Listen through it")
            } else {
                Choice::new("off", "Stop listening through it")
                    .text("For a hub whose Bluetooth another system uses alone.")
            });
        } else {
            choices.push(Choice::new("edit", "Change its address or key"));
            choices.push(Choice::new("remove", "Remove it"));
        }
        choices.push(Choice::new("back", "Back"));
        let title = if hub {
            "This hub's own Bluetooth proxy".to_owned()
        } else {
            self.proxies
                .values()
                .find(|p| p.id == id)
                .map(|p| p.label.clone())
                .unwrap_or_else(|| id.to_owned())
        };
        Step::choice(title, None, choices)
    }

    fn found_step(&self, found: &[Found]) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                // Already listened through: added, or the hub's own (by its
                // node name; it answers on the hub's own address).
                let added = self.store.proxies.iter().any(|p| {
                    p.address == f.host || f.mac.as_deref().is_some_and(|m| p.id == format!("px_{m}"))
                }) || self.proxies.values().any(|p| p.id == HUB && p.label == f.name);
                let mut words = vec![f.host.clone()];
                if f.encrypted {
                    words.push("encrypted".into());
                }
                if added {
                    words.push("already added".into());
                }
                Choice::new(
                    format!("f:{}", f.host),
                    f.friendly_name.clone().unwrap_or_else(|| f.name.clone()),
                )
                .text(words.join(" · "))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address"));
        let text = if found.is_empty() {
            "No ESPHome device answered on the network; enter the proxy's address."
        } else {
            "ESPHome devices on the network. Which one is the Bluetooth proxy?"
        };
        Step::choice("Which proxy?", Some(text.into()), choices)
    }

    fn search(&mut self, flow_id: &str) -> Step {
        self.set_state(flow_id, FlowState::Searching);
        let (tx, flow) = (self.inner_tx.clone(), flow_id.to_owned());
        tokio::spawn(async move {
            let found = homesm_esphome::mdns::discover(DISCOVERY)
                .await
                .unwrap_or_default();
            let _ = tx.send(Inner::Found { flow_id: flow, found }).await;
        });
        waiting(
            "Looking for ESPHome devices",
            "Asking the network for ESPHome devices for 3 s.".into(),
        )
    }

    fn form_for(&mut self, flow_id: &str, proxy: Option<String>, address: String, text: &str) -> Step {
        let hub = proxy.as_deref() == Some(HUB);
        let step = form(text, (!hub).then_some(address.as_str()));
        self.set_state(flow_id, FlowState::ProxyForm { proxy, address });
        step
    }

    /// A step of "Bluetooth proxies". Answers at once, or once a proxy has
    /// been tried (within the protocol's 5 s).
    pub(crate) fn proxy_step(
        &mut self,
        flow_id: String,
        state: FlowState,
        input: &Map<String, Value>,
        reply: Reply<SetupStep>,
    ) {
        let step = match state {
            FlowState::Proxies => match picked(input).as_deref() {
                Some("done") => Step::done("Bluetooth proxies", None),
                Some("add") if self.proxies.len() < MAX_PROXIES => self.search(&flow_id),
                Some(c) => match c.strip_prefix("p:") {
                    Some(id)
                        if (id == HUB && self.hub.is_some()) || self.proxies.values().any(|p| p.id == id) =>
                    {
                        self.set_state(&flow_id, FlowState::ProxyMenu { proxy: id.to_owned() });
                        self.menu_step(id)
                    }
                    _ => self.proxies_step(),
                },
                None => self.proxies_step(),
            },
            FlowState::ProxyMenu { proxy } => match picked(input).as_deref() {
                Some("key") if proxy == HUB => {
                    let addr = self.hub.clone().unwrap_or_default();
                    self.form_for(
                        &flow_id,
                        Some(proxy),
                        addr,
                        "The key shown on the hub's ESPHome page, 44 characters. Leave it empty for the key the hub came with.",
                    )
                }
                Some("off") if proxy == HUB => {
                    let key = self.store.hub_proxy.as_ref().and_then(|h| h.key.clone());
                    self.store.hub_proxy = Some(HubProxy { off: true, key });
                    self.save();
                    self.stop_proxy(HUB);
                    self.notifier.health(self.health());
                    Step::done(
                        "No longer listening through the hub's own proxy",
                        Some("Devices are heard through BlueZ and the other proxies only.".into()),
                    )
                }
                Some("on") if proxy == HUB => {
                    let key = self.store.hub_proxy.as_ref().and_then(|h| h.key.clone());
                    self.store.hub_proxy = (key.is_some()).then_some(HubProxy { off: false, key });
                    self.save();
                    if let Some(addr) = self.hub.clone()
                        && !self.proxies.values().any(|p| p.id == HUB)
                    {
                        let key = self.hub_key();
                        self.spawn_proxy(HUB, addr, Some(key), true, None);
                    }
                    self.notifier.health(self.health());
                    Step::done("Listening through the hub's own proxy", None)
                }
                Some("edit") => {
                    let addr = self
                        .store
                        .proxies
                        .iter()
                        .find(|p| p.id == proxy)
                        .map(|p| p.address.clone())
                        .unwrap_or_default();
                    self.form_for(
                        &flow_id,
                        Some(proxy),
                        addr,
                        "Its address and its API key (empty for a proxy without encryption).",
                    )
                }
                Some("remove") => {
                    let label = self
                        .proxies
                        .values()
                        .find(|p| p.id == proxy)
                        .map(|p| p.label.clone())
                        .unwrap_or_else(|| proxy.clone());
                    self.store.proxies.retain(|p| p.id != proxy);
                    self.save();
                    self.stop_proxy(&proxy);
                    self.notifier.health(self.health());
                    Step::done(
                        format!("Removed {label}"),
                        Some("It is no longer listened through.".into()),
                    )
                }
                Some("back") => {
                    self.set_state(&flow_id, FlowState::Proxies);
                    self.proxies_step()
                }
                _ => self.menu_step(&proxy),
            },
            FlowState::Searching => waiting(
                "Looking for ESPHome devices",
                "Asking the network for ESPHome devices for 3 s.".into(),
            ),
            FlowState::ProxyFound { found } => match picked(input).as_deref() {
                Some("address") => self.form_for(
                    &flow_id,
                    None,
                    String::new(),
                    "The proxy's address and its API key (empty for a proxy without encryption).",
                ),
                Some(c) => match c
                    .strip_prefix("f:")
                    .and_then(|h| found.iter().find(|f| f.host == h))
                {
                    Some(f) => {
                        let text = if f.encrypted {
                            "It uses encryption: give its API key (api: encryption: key)."
                        } else {
                            "It has no encryption: leave the key empty."
                        };
                        let host = f.host.clone();
                        self.form_for(&flow_id, None, host, text)
                    }
                    None => self.found_step(&found),
                },
                None => self.found_step(&found),
            },
            FlowState::ProxyForm { proxy, address } => {
                let hub = proxy.as_deref() == Some(HUB);
                let address = if hub {
                    address
                } else {
                    text_of(input, "address").to_owned()
                };
                let key_text = text_of(input, "key").to_owned();
                let key = if key_text.is_empty() {
                    Ok(None)
                } else {
                    parse_key(&key_text).map(Some)
                };
                let new = proxy.is_none() && !self.store.proxies.iter().any(|p| p.address == address);
                let problem = if !hub && !conn::valid_host(&address) {
                    Some("This is not an address: an IP address or a host name, with :port when it is not 6053.".to_owned())
                } else if new && self.proxies.len() >= MAX_PROXIES {
                    Some(format!(
                        "The module listens through at most {MAX_PROXIES} proxies."
                    ))
                } else {
                    key.as_ref().err().cloned()
                };
                match (problem, key) {
                    (Some(why), _) | (None, Err(why)) => self.form_for(&flow_id, proxy, address, &why),
                    (None, Ok(key)) => {
                        let host = if hub {
                            address.clone()
                        } else {
                            conn::with_port(&address)
                        };
                        let probe_key = if hub {
                            Some(key.unwrap_or(proxy::HUB_KEY))
                        } else {
                            key
                        };
                        self.set_state(&flow_id, FlowState::Trying);
                        if let Some(f) = self.flows.get_mut(&flow_id) {
                            f.at = Instant::now();
                        }
                        let tx = self.inner_tx.clone();
                        tokio::spawn(async move {
                            let result = probe(host.clone(), probe_key, hub).await;
                            let t = Tried {
                                flow_id,
                                reply,
                                proxy,
                                address: host,
                                key: (!key_text.is_empty()).then_some(key_text),
                                result,
                            };
                            let _ = tx.send(Inner::Tried(Box::new(t))).await;
                        });
                        return;
                    }
                }
            }
            FlowState::Trying => waiting("Trying the proxy", "Connecting to it.".into()),
            FlowState::Failed { back } => {
                let back = *back;
                match back {
                    FlowState::ProxyForm { proxy, address } => {
                        self.form_for(&flow_id, proxy, address, "Check the address and the key.")
                    }
                    _ => {
                        self.set_state(&flow_id, FlowState::Proxies);
                        self.proxies_step()
                    }
                }
            }
            _ => self.proxies_step(),
        };
        self.answer(flow_id, step, reply);
    }

    /// A proxy was tried: kept and listened through, or the reason.
    fn tried(&mut self, t: Tried) {
        let Tried {
            flow_id,
            reply,
            proxy,
            address,
            key,
            result,
        } = t;
        if !self.flows.contains_key(&flow_id) {
            let _ = reply.send(Ok(SetupStep::new(
                flow_id,
                Step::error("This conversation has ended", None),
            )));
            return;
        }
        let step = match result {
            Err(why) => {
                self.set_state(
                    &flow_id,
                    FlowState::Failed {
                        back: Box::new(FlowState::ProxyForm {
                            proxy,
                            address: address.clone(),
                        }),
                    },
                );
                Step::error("This proxy cannot be used", Some(why))
            }
            Ok(p) if proxy.as_deref() == Some(HUB) => {
                self.store.hub_proxy = key.clone().map(|k| HubProxy {
                    off: false,
                    key: Some(k),
                });
                self.save();
                self.stop_proxy(HUB);
                let k = self.hub_key();
                self.spawn_proxy(HUB, address, Some(k), true, Some(p.name));
                self.notifier.health(self.health());
                Step::done("Listening through the hub's own proxy", None)
            }
            Ok(p) => {
                let id = match &p.mac {
                    Some(m) => format!("px_{m}"),
                    None => format!("px_{}", homesm_base::ids::random(12)),
                };
                // The same proxy at a new address, or another one at the
                // address of the one being changed, replaces it.
                let old: Vec<String> = self
                    .store
                    .proxies
                    .iter()
                    .filter(|s| s.id == id || s.address == address || proxy.as_deref() == Some(s.id.as_str()))
                    .map(|s| s.id.clone())
                    .collect();
                for o in &old {
                    self.stop_proxy(o);
                }
                self.store.proxies.retain(|s| !old.contains(&s.id));
                let kept = key.as_deref().and_then(|k| parse_key(k).ok());
                self.store.proxies.push(SavedProxy {
                    id: id.clone(),
                    address: address.clone(),
                    key,
                    name: Some(p.name.clone()),
                });
                self.save();
                self.spawn_proxy(&id, address, kept, false, Some(p.name.clone()));
                self.notifier.health(self.health());
                let title = if p.friendly.is_empty() { p.name } else { p.friendly };
                Step::done(
                    format!("Listening through {title}"),
                    Some("What it hears is read as what this machine hears: add the devices with \"Add a Bluetooth device\".".into()),
                )
            }
        };
        self.answer(flow_id, step, reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_words() {
        assert!(parse_key("AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=").is_ok());
        assert!(parse_key("AQID").is_err());
        assert!(parse_key("not base64!").is_err());
        assert_eq!(mac_digits("AA:BB:CC:00:00:01").as_deref(), Some("aabbcc000001"));
        assert_eq!(mac_digits("AA:BB"), None);
        assert_eq!(
            how(true, Some(Mode::Passive)),
            "raw advertisements, scanning passively"
        );
        assert_eq!(
            words("10.0.0.5:6053", &conn::Error::Unreachable("refused".into())),
            "Nothing answered at 10.0.0.5:6053."
        );
        assert!(of_proxies(&FlowState::Failed {
            back: Box::new(FlowState::Trying)
        }));
        assert!(!of_proxies(&FlowState::Choosing));
    }
}
