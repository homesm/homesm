//! The simulated networks, so that "Add a device" and the Networks page can
//! be tried with no radio: up to two Zigbee networks a person sets up, each
//! on a radio of its own, whose pairing windows let simulated devices join
//! one after another; Bluetooth heard through simulated listeners; and
//! devices found on the home network, one of them too old for the module
//! (`docs/development/simulated-module.md`, "Networks"). Each network is
//! stopped, started and restarted on request, and stays stopped in the home
//! file until it is started.

use std::time::Duration;

use homesm_protocol::{
    Choice, FirmwareRequired, MapEnd, MapLink, Network, NetworkMap, NetworkState, OpState, Operation,
    OperationKind, OperationStartParams, Radio, RpcError, SetupFlow, SetupStep, Step, code, connects,
    purpose,
};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::home::{DeviceSpec, ZigbeeNet};
use crate::setup::{State, picked};
use crate::sim::{Gone, Sim, SimDevice, unique_id};
use crate::types::DeviceType;

/// The ids of the simulated networks, as devices name them.
pub const ZIGBEE: &str = "zigbee";
pub const ZIGBEE_2: &str = "zigbee2";
pub const BLUETOOTH: &str = "bluetooth";
/// The simulated Zigbee networks, in the order they are set up.
const ZIGBEES: [&str; 2] = [ZIGBEE, ZIGBEE_2];

/// The set-up conversations of the networks: id, title, purpose and the way
/// of connecting they belong to.
const FLOWS: [(&str, &str, &str, &str); 5] = [
    (
        "zigbee",
        "Set up the simulated Zigbee network",
        purpose::NETWORK,
        connects::ZIGBEE,
    ),
    (
        "channel",
        "Find the best Zigbee channel",
        purpose::CHANNEL,
        connects::ZIGBEE,
    ),
    (
        "bluetooth",
        "Choose what listens for simulated Bluetooth",
        purpose::NETWORK,
        connects::BLUETOOTH,
    ),
    (
        "bluetooth_add",
        "Add a simulated Bluetooth device",
        purpose::ADD,
        connects::BLUETOOTH,
    ),
    ("lan", "Add a simulated Wi-Fi device", purpose::ADD, connects::LAN),
];

/// The radios a simulated Zigbee network can run on, one network each.
const RADIOS: [(&str, &str); 3] = [
    ("smhub", "Simulated SMHUB radio 1 (TI CC2652P)"),
    ("ultima", "Simulated SLZB-Ultima3 radio 1 (TI CC2674P10)"),
    ("usb", "Simulated USB stick (Silicon Labs EFR32MG21)"),
];

/// What can listen for simulated Bluetooth devices: id, title, what it is.
const LISTENERS: [(&str, &str, &str); 3] = [
    (
        "adapter",
        "This machine's Bluetooth (simulated)",
        "The Bluetooth adapter of the machine HomeSM runs on.",
    ),
    (
        "hub_proxy",
        "The SMHUB's own Bluetooth proxy (simulated)",
        "The SMHUB's ESPHome Bluetooth proxy.",
    ),
    (
        "proxy",
        "Hall proxy (simulated ESPHome)",
        "An ESPHome Bluetooth proxy elsewhere in the home.",
    ),
];

/// What joins a pairing window of the first Zigbee network, in turn. The
/// second one is joined by plugs of one model without a name of their own,
/// as a pack of identical plugs joins.
const JOINING: [(&str, DeviceType); 6] = [
    ("Aqara temperature sensor", DeviceType::ClimateSensor),
    ("IKEA bulb", DeviceType::WhiteLamp),
    ("Hue motion sensor", DeviceType::MotionSensor),
    ("Tuya plug", DeviceType::Plug),
    ("Aqara door sensor", DeviceType::ContactSensor),
    ("IKEA remote", DeviceType::Remote),
];

/// What is heard nearby through the listeners: id, label, type, what it reports.
const HEARD: [(&str, &str, DeviceType, &str); 4] = [
    (
        "bt_a4c138565384",
        "Xiaomi thermometer",
        DeviceType::ClimateSensor,
        "21.4 °C, 45 % humidity",
    ),
    (
        "bt_a4c13811c0de",
        "Govee thermometer",
        DeviceType::ClimateSensor,
        "19.8 °C, 52 % humidity",
    ),
    ("bt_e2a1d0c3b4f5", "Key tag", DeviceType::Tag, "near"),
    (
        "bt_582d34aa0b17",
        "Xiaomi door sensor",
        DeviceType::ContactSensor,
        "closed",
    ),
];

/// What answers on the home network: id, label, type, address.
const FOUND: [(&str, &str, DeviceType, &str); 3] = [
    ("wifi_strip", "LED strip", DeviceType::LedStrip, "192.0.2.31"),
    ("wifi_plug", "Wi-Fi plug", DeviceType::Plug, "192.0.2.32"),
    (
        "wifi_speaker",
        "Kitchen speaker",
        DeviceType::Speaker,
        "192.0.2.33",
    ),
];

/// What else answers on the home network: a bulb whose firmware is older
/// than the simulation works with (id, label, model, address). It is
/// listed and cannot be added.
const TOO_OLD: (&str, &str, &str, &str) = (
    "wifi_old_bulb",
    "Old Wi-Fi bulb",
    "Simulated bulb B1",
    "192.0.2.34",
);

/// What the simulation needs of the bulb, and the page that says how to
/// update a simulated device.
pub(crate) fn too_old_firmware() -> FirmwareRequired {
    FirmwareRequired::new("v2.0.0")
        .installed("v1.4.2")
        .help_url(HELP_URL)
}

/// Where the simulation's "maker" says how its firmware is updated.
pub(crate) const HELP_URL: &str = "https://home-sm.com/docs/development/simulated-module/#firmware-too-old";

/// Devices that join one pairing window, at most, the first after
/// [`FIRST_JOIN`] and each next one [`NEXT_JOIN`] later.
const JOINS_PER_WINDOW: u32 = 3;
const FIRST_JOIN: Duration = Duration::from_secs(4);
const NEXT_JOIN: Duration = Duration::from_secs(8);
/// A pairing window's length when the request does not say.
const PAIRING_S: u32 = 180;
/// How long a device that joins again is away from the network.
const REJOIN: Duration = Duration::from_secs(3);
/// How long a simulated network takes to stop, and to start, as a radio
/// takes a moment to close its port and to form its network again.
const STOPPING: Duration = Duration::from_secs(1);
const STARTING: Duration = Duration::from_secs(2);

/// A network being stopped (`up` false) or started: its operation. One per
/// network at most, so three at most.
#[derive(Debug, Clone)]
pub(crate) struct NetChange {
    pub op: String,
    pub network: String,
    pub up: bool,
}

/// A pairing window that is open, on one of the Zigbee networks.
#[derive(Debug, Clone)]
pub(crate) struct Pairing {
    pub op: String,
    pub network: String,
    pub joined: u32,
    /// A device already on the network that joins it again in this window,
    /// and whether it did.
    pub again: Option<String>,
    pub rejoined: bool,
}

/// Where a network's conversation stands; a Zigbee network's by its id.
#[derive(Debug, Clone)]
pub(crate) enum NetState {
    ZigbeeRadio,
    ZigbeeMenu(String),
    ZigbeeChannel(String),
    ZigbeeMove(String),
    ZigbeeRemove(String),
    Listeners,
    Heard,
    Found,
    Address,
}

pub fn is_radio(id: &str) -> bool {
    RADIOS.iter().any(|(r, _)| *r == id)
}

pub fn is_listener(id: &str) -> bool {
    LISTENERS.iter().any(|(l, _, _)| *l == id)
}

pub fn is_network(id: &str) -> bool {
    is_zigbee(id) || id == BLUETOOTH
}

/// How a device can be connected that is not on one of the networks the
/// simulation runs: the id, the kind, the title and what it runs on, both
/// empty where the kind's own name says it all (the home network, Wi-Fi or
/// cable). They are shown while a device is on them, and are not set up,
/// stopped or paired on.
const SHOWN: [(&str, &str, &str, &str); 4] = [
    (
        "zwave",
        connects::ZWAVE,
        "Simulated Z-Wave network",
        "Simulated Z-Wave stick (Silicon Labs EFR32ZG23)",
    ),
    (
        "thread",
        connects::THREAD,
        "Simulated Thread network",
        "Simulated SMHUB radio 2 (Silicon Labs EFR32MG24)",
    ),
    ("matter", connects::MATTER, "Simulated Matter devices", ""),
    ("lan", connects::LAN, "", ""),
];
/// Not a network: what an online service has or reaches.
pub const SERVICE: &str = "service";

/// Whether a device of the home file may name it as its network.
pub fn is_way(id: &str) -> bool {
    is_network(id) || id == SERVICE || SHOWN.iter().any(|(n, ..)| *n == id)
}

/// Whether a device on it is heard by radio, better or worse.
pub fn is_radio_way(id: &str) -> bool {
    is_network(id) || matches!(id, "zwave" | "thread" | "matter")
}

/// How well a device is heard by the one it speaks to, 0 to 255: made up
/// from its id, the same at every read. Most are heard well, a few badly.
pub fn heard(id: &str) -> u8 {
    let u = crate::types::spread(id);
    (62.0 + 186.0 * u.sqrt()) as u8
}

/// A device on a mesh network.
struct Member<'a> {
    id: &'a String,
    room: Option<&'a str>,
    /// It is always powered, and passes on what others say.
    routes: bool,
}

/// The links of a mesh as its radio and routers tell them. About half of
/// the routers speak with the radio, the others through one of those; each
/// also hears a few routers beside it, those of its room first. A device on
/// a battery is the child of the router in its room, or of one further
/// away, or of the radio.
fn mesh(radio: &str, on: &[Member]) -> Vec<MapLink> {
    let hub = || MapEnd::Radio(radio.to_owned());
    let end = |m: &Member| MapEnd::Device(m.id.clone());
    let pick = |a: &str, b: &str| crate::types::spread(&format!("{a} {b}"));
    let routers: Vec<&Member> = on.iter().filter(|m| m.routes).collect();
    let (near, far): (Vec<&Member>, Vec<&Member>) = routers.iter().partition(|m| pick(m.id, radio) < 0.55);
    // The one of `among` a device speaks to: in its room, else any.
    let through = |m: &Member, among: &[&Member]| {
        among
            .iter()
            .filter(|r| r.id != m.id)
            .min_by(|a, b| {
                let far = |r: &Member| {
                    let same = r.room.is_some() && r.room == m.room;
                    pick(m.id, r.id) + if same { 0.0 } else { 1.0 }
                };
                far(a).total_cmp(&far(b))
            })
            .map(|r| end(r))
    };
    let mut links = Vec::new();
    let mut both = |up: MapEnd, m: &Member| {
        let lqi = heard(m.id);
        links.push(
            MapLink::new(up.clone(), end(m))
                .lqi(lqi)
                .relation("child".to_owned()),
        );
        if m.routes {
            // The other way round it is never quite the same.
            let back = lqi
                .saturating_sub(18)
                .saturating_add((pick(m.id, "back") * 36.0) as u8);
            links.push(MapLink::new(end(m), up).lqi(back).relation("parent".to_owned()));
        }
    };
    for m in &near {
        both(hub(), m);
    }
    for m in &far {
        both(through(m, &near).unwrap_or_else(hub), m);
    }
    for m in on.iter().filter(|m| !m.routes) {
        let direct = pick(m.id, radio) < 0.2;
        both(through(m, &routers).filter(|_| !direct).unwrap_or_else(hub), m);
    }
    for m in &routers {
        let mut beside: Vec<&&Member> = routers.iter().filter(|r| r.id != m.id).collect();
        beside.sort_by(|a, b| pick(m.id, a.id).total_cmp(&pick(m.id, b.id)));
        // Those of its room in any case.
        beside.sort_by_key(|r| r.room.is_none() || r.room != m.room);
        for r in beside.into_iter().take(NEIGHBOURS) {
            let known = links.iter().any(|l| {
                l.from == end(m) && l.to == end(r)
                    || l.from == end(r) && l.to == end(m) && l.relation.as_deref() != Some("sibling")
            });
            if !known {
                let lqi = (24.0 + 200.0 * pick(m.id, r.id)) as u8;
                links.push(
                    MapLink::new(end(m), end(r))
                        .lqi(lqi)
                        .relation("sibling".to_owned()),
                );
            }
        }
    }
    links
}

/// Routers a router hears beside the one it speaks through, on the map.
const NEIGHBOURS: usize = 3;

/// Whether it is one of the simulated Zigbee networks.
pub fn is_zigbee(id: &str) -> bool {
    ZIGBEES.contains(&id)
}

/// A name without the word that it is simulated.
fn plain(title: &str) -> String {
    title
        .trim_start_matches("Simulated ")
        .replace(" (simulated)", "")
        .replace("(simulated ESPHome)", "(ESPHome)")
}

fn radio_title(id: &str) -> &'static str {
    RADIOS
        .iter()
        .find(|(r, _)| *r == id)
        .map_or("Simulated radio", |(_, t)| t)
}

fn choice(id: &str, title: &str, text: Option<String>) -> Choice {
    Choice::new(id, title).text(text)
}

/// The networks' conversations, as `hello` lists them.
pub fn flows() -> impl Iterator<Item = SetupFlow> {
    FLOWS
        .iter()
        .map(|(id, title, p, c)| SetupFlow::new(*id, *title).purpose(p).connects(c))
}

pub fn is_flow(id: &str) -> bool {
    FLOWS.iter().any(|(f, _, _, _)| *f == id)
}

/// A choice of the radios no other network runs on.
fn radio_step(text: Option<&str>, used: &[&str]) -> Step {
    Step::choice(
        "Choose the radio",
        Some(
            text.unwrap_or("The simulated network runs on the radio you choose.")
                .into(),
        ),
        RADIOS
            .iter()
            .filter(|(id, _)| !used.contains(id))
            .map(|(id, title)| choice(id, title, None))
            .collect(),
    )
}

fn channel_form() -> Value {
    json!({"type": "object", "required": ["channel"], "properties": {
        "channel": {"type": "integer", "title": "Channel", "minimum": 11, "maximum": 26, "default": 20}}})
}

impl Sim {
    /// The networks the simulation has now, for its health.
    pub fn networks(&self) -> Vec<Network> {
        let on = |net: &str| {
            let n = self
                .devices
                .values()
                .filter(|d| d.spec.network.as_deref() == Some(net))
                .count();
            u32::try_from(n).ok()
        };
        let mut out = Vec::new();
        for (id, z) in self.zigbees() {
            let state = self.net_state(id);
            let mut n = Network::new(id, state).kind(connects::ZIGBEE, "Simulated Zigbee network");
            n.radios = vec![Radio::new(z.radio.clone(), radio_title(&z.radio), state)];
            n.channel = Some(u32::from(z.channel));
            n.devices = on(id);
            n.pairing = true;
            n.backup = true;
            n.control = true;
            n.map = true;
            n.setup = vec!["zigbee".into(), "channel".into()];
            if self.pairing.as_ref().is_some_and(|p| p.network == id) {
                n.detail = Some("Open for new devices.".into());
            }
            out.push(n);
        }
        if !self.home.bluetooth.is_empty() {
            let state = self.net_state(BLUETOOTH);
            let mut n = Network::new(BLUETOOTH, state).kind(connects::BLUETOOTH, "Simulated Bluetooth");
            n.radios = LISTENERS
                .iter()
                .filter(|(id, _, _)| self.home.bluetooth.iter().any(|l| l == id))
                .map(|(id, title, _)| {
                    let r = Radio::new(*id, *title, state);
                    if state == NetworkState::Running {
                        r.detail("listening")
                    } else {
                        r
                    }
                })
                .collect();
            n.devices = on(BLUETOOTH);
            n.backup = true;
            n.control = true;
            n.setup = vec!["bluetooth".into(), "bluetooth_add".into()];
            out.push(n);
        }
        for (id, kind, title, radio) in SHOWN {
            let devices = on(id).filter(|n| *n > 0);
            if devices.is_none() {
                continue;
            }
            let state = NetworkState::Running;
            let mut n = Network::new(id, state);
            n.kind = Some(kind.into());
            n.title = (!title.is_empty()).then(|| title.to_owned());
            if !radio.is_empty() {
                n.radios = vec![Radio::new(format!("{id}_radio"), radio, state)];
            }
            n.devices = devices;
            out.push(n);
        }
        // A household is a home to look at: its networks have the names a
        // home's networks have.
        if self.home.house.is_some() {
            for n in &mut out {
                n.title = n.title.take().map(|t| plain(&t));
                for r in &mut n.radios {
                    r.title = plain(&r.title);
                }
            }
        }
        out
    }

    pub fn report_health(&self) {
        self.notifier.health(self.health());
    }

    /// The Zigbee networks that are set up, with their ids.
    pub(crate) fn zigbees(&self) -> impl Iterator<Item = (&'static str, &ZigbeeNet)> {
        [(ZIGBEE, &self.home.zigbee), (ZIGBEE_2, &self.home.zigbee2)]
            .into_iter()
            .filter_map(|(id, z)| z.as_ref().map(|z| (id, z)))
    }

    fn zigbee_slot(&mut self, id: &str) -> Option<&mut Option<ZigbeeNet>> {
        match id {
            ZIGBEE => Some(&mut self.home.zigbee),
            ZIGBEE_2 => Some(&mut self.home.zigbee2),
            _ => None,
        }
    }

    fn zigbee_mut(&mut self, id: &str) -> Option<&mut ZigbeeNet> {
        self.zigbee_slot(id).and_then(Option::as_mut)
    }

    /// The radios the Zigbee networks run on, but `except`'s.
    fn radios_used(&self, except: Option<&str>) -> Vec<&'static str> {
        self.zigbees()
            .filter(|(id, _)| Some(*id) != except)
            .filter_map(|(_, z)| RADIOS.iter().find(|(r, _)| *r == z.radio).map(|(r, _)| *r))
            .collect()
    }

    /// Starts one of the networks' conversations; the Zigbee network's for
    /// the network it names, or, naming none, setting a new one up.
    pub(crate) async fn net_start(&mut self, flow: &str, network: Option<&str>) -> SetupStep {
        let (state, step) = match flow {
            "zigbee" => match network {
                Some(id) => match self.zigbees().find(|(n, _)| *n == id) {
                    Some((_, z)) => (Some(NetState::ZigbeeMenu(id.to_owned())), zigbee_menu(z)),
                    None => (None, Step::error("There is no such Zigbee network", None)),
                },
                None if self.home.zigbee.is_some() && self.home.zigbee2.is_some() => (
                    None,
                    Step::done(
                        "Both simulated Zigbee networks are set up",
                        Some("The simulation has two Zigbee networks at most.".into()),
                    ),
                ),
                None if self.home.zigbee.is_some() || self.home.zigbee2.is_some() => (
                    Some(NetState::ZigbeeRadio),
                    radio_step(
                        Some("Another simulated network runs on a radio of its own."),
                        &self.radios_used(None),
                    ),
                ),
                None => (Some(NetState::ZigbeeRadio), radio_step(None, &[])),
            },
            "channel" => (None, self.best_channel(network)),
            "bluetooth" => (Some(NetState::Listeners), self.listeners_step(None)),
            "bluetooth_add" if self.is_down(BLUETOOTH) => (
                None,
                Step::error(
                    "Simulated Bluetooth is stopped",
                    Some("Start it on its page first.".into()),
                ),
            ),
            "bluetooth_add" if self.home.bluetooth.is_empty() => (
                None,
                Step::error(
                    "Nothing listens for Bluetooth yet",
                    Some("Choose what listens first: this machine's Bluetooth or a Bluetooth proxy.".into()),
                ),
            ),
            "bluetooth_add" => match self.heard_step() {
                Some(step) => (Some(NetState::Heard), step),
                None => (
                    None,
                    Step::done(
                        "Nothing new is heard nearby",
                        Some("Every device heard nearby is added.".into()),
                    ),
                ),
            },
            _ => (Some(NetState::Found), self.found_step()),
        };
        let flow_id = match state {
            Some(s) => self.open(State::Net(s)),
            None => format!("f_{}", homesm_base::ids::random(10)),
        };
        SetupStep::new(flow_id, step)
    }

    /// Finds the best channel of a running Zigbee network and moves it
    /// there at once: the first of 15, 20, 25 and 11, the channels Wi-Fi
    /// overlaps least, that no other simulated network uses.
    fn best_channel(&mut self, network: Option<&str>) -> Step {
        let Some(id) = network.filter(|n| self.zigbees().any(|(z, _)| z == *n)) else {
            return Step::error("There is no such Zigbee network", None);
        };
        if self.is_down(id) {
            return Step::error(
                "The network is stopped",
                Some("Start it on its page first.".into()),
            );
        }
        let used: Vec<u8> = self
            .zigbees()
            .filter(|(z, _)| *z != id)
            .map(|(_, z)| z.channel)
            .collect();
        let best = [15u8, 20, 25, 11]
            .into_iter()
            .find(|c| !used.contains(c))
            .unwrap_or(15);
        let Some(z) = self.zigbee_mut(id) else {
            return Step::error("There is no such Zigbee network", None);
        };
        if z.channel == best {
            return Step::done(
                format!("Channel {best} is the best already"),
                Some("The network stays where it is.".into()),
            );
        }
        z.channel = best;
        self.save_home();
        self.report_health();
        Step::done(
            format!("The network moved to channel {best}"),
            Some("It is the quietest channel here; its devices moved with it.".into()),
        )
    }

    /// Answers a step of one of the networks' conversations.
    pub(crate) async fn net_step(
        &mut self,
        flow_id: &str,
        state: NetState,
        input: &Map<String, Value>,
    ) -> Step {
        let pick = picked(input);
        match state {
            NetState::ZigbeeRadio => {
                let used = self.radios_used(None);
                let free = ZIGBEES
                    .into_iter()
                    .find(|id| self.zigbees().all(|(n, _)| n != *id));
                match (pick.filter(|p| is_radio(p) && !used.contains(&p.as_str())), free) {
                    (Some(radio), Some(id)) => {
                        let title = radio_title(&radio);
                        // The second network takes another channel, as a real one would.
                        let channel = if id == ZIGBEE { 20 } else { 25 };
                        if let Some(slot) = self.zigbee_slot(id) {
                            *slot = Some(ZigbeeNet { radio, channel });
                        }
                        self.save_home();
                        self.report_health();
                        Step::done(
                            "Your Zigbee network is ready",
                            Some(format!(
                                "The simulated network runs on channel {channel}, on the {title}."
                            )),
                        )
                    }
                    (_, None) => Step::done("Both simulated Zigbee networks are set up", None),
                    (None, Some(_)) => {
                        self.keep(flow_id, State::Net(NetState::ZigbeeRadio));
                        radio_step(Some("Pick one of the list."), &used)
                    }
                }
            }
            NetState::ZigbeeMenu(net) => match pick.as_deref() {
                Some("channel") => {
                    self.keep(flow_id, State::Net(NetState::ZigbeeChannel(net)));
                    Step::form(
                        "Change the channel",
                        Some("Devices move to the new channel with the network.".into()),
                        channel_form(),
                    )
                }
                Some("move") => {
                    let used = self.radios_used(Some(&net));
                    self.keep(flow_id, State::Net(NetState::ZigbeeMove(net)));
                    radio_step(
                        Some("The network moves to the radio you choose; its devices stay paired."),
                        &used,
                    )
                }
                Some("remove") => {
                    self.keep(flow_id, State::Net(NetState::ZigbeeRemove(net)));
                    Step::form(
                        "Remove the Zigbee network",
                        Some("Its devices are removed with it.".into()),
                        json!({"type": "object", "required": ["sure"], "properties": {
                            "sure": {"type": "boolean", "title": "Remove the network and its devices", "default": false}}}),
                    )
                }
                _ => Step::done("Nothing was changed", None),
            },
            NetState::ZigbeeChannel(net) => {
                let ch = input
                    .get("channel")
                    .and_then(Value::as_u64)
                    .filter(|c| (11..=26).contains(c));
                match (ch.and_then(|c| u8::try_from(c).ok()), self.zigbee_mut(&net)) {
                    (Some(c), Some(z)) => {
                        z.channel = c;
                        self.save_home();
                        self.report_health();
                        Step::done(
                            "The channel is changed",
                            Some(format!("The network now uses channel {c}.")),
                        )
                    }
                    (None, Some(_)) => {
                        self.keep(flow_id, State::Net(NetState::ZigbeeChannel(net)));
                        Step::form(
                            "Change the channel",
                            Some("A channel from 11 to 26.".into()),
                            channel_form(),
                        )
                    }
                    (_, None) => Step::error("There is no Zigbee network", None),
                }
            }
            NetState::ZigbeeMove(net) => {
                let used = self.radios_used(Some(&net));
                let pick = pick.filter(|p| is_radio(p) && !used.contains(&p.as_str()));
                match (pick, self.zigbee_mut(&net)) {
                    (Some(radio), Some(z)) => {
                        let title = radio_title(&radio);
                        z.radio = radio;
                        self.save_home();
                        self.report_health();
                        Step::done(
                            "The network moved",
                            Some(format!("It runs on the {title} now; its devices stay paired.")),
                        )
                    }
                    (None, Some(_)) => {
                        self.keep(flow_id, State::Net(NetState::ZigbeeMove(net)));
                        radio_step(Some("Pick one of the list."), &used)
                    }
                    (_, None) => Step::error("There is no Zigbee network", None),
                }
            }
            NetState::ZigbeeRemove(net) => {
                if input.get("sure").and_then(Value::as_bool) != Some(true) {
                    return Step::done("Nothing was changed", None);
                }
                if self.pairing.as_ref().is_some_and(|p| p.network == net) {
                    self.end_pairing(OpState::Cancelled, "The network was removed.");
                }
                let gone: Vec<String> = self
                    .devices
                    .values()
                    .filter(|d| d.spec.network.as_deref() == Some(net.as_str()))
                    .map(|d| d.id.clone())
                    .collect();
                for id in &gone {
                    let _ = self.remove(id);
                }
                if let Some(slot) = self.zigbee_slot(&net) {
                    *slot = None;
                }
                self.forget(&net);
                self.save_home();
                self.report_health();
                Step::done(
                    "The Zigbee network is removed",
                    Some(format!("{} devices were removed with it.", gone.len())),
                )
            }
            NetState::Listeners => match pick.filter(|p| is_listener(p)) {
                Some(l) => {
                    let title = LISTENERS
                        .iter()
                        .find(|(id, _, _)| *id == l)
                        .map_or("it", |(_, t, _)| t);
                    let was = self.home.bluetooth.contains(&l);
                    if was {
                        self.home.bluetooth.retain(|x| *x != l);
                    } else {
                        self.home.bluetooth.push(l);
                    }
                    // With nothing listening there is no Bluetooth to keep stopped.
                    if self.home.bluetooth.is_empty() {
                        self.forget(BLUETOOTH);
                    }
                    self.save_home();
                    self.report_health();
                    if was {
                        Step::done(
                            "Stopped listening",
                            Some(format!("Nothing is heard through {title} now.")),
                        )
                    } else {
                        Step::done(
                            "Listening",
                            Some(format!("Bluetooth devices nearby are heard through {title}.")),
                        )
                    }
                }
                None => {
                    self.keep(flow_id, State::Net(NetState::Listeners));
                    self.listeners_step(Some("Pick one of the list."))
                }
            },
            NetState::Heard => {
                let Some((id, label, ty, _)) = pick.and_then(|p| HEARD.iter().find(|h| h.0 == p)) else {
                    return match self.heard_step() {
                        Some(step) => {
                            self.keep(flow_id, State::Net(NetState::Heard));
                            step
                        }
                        None => Step::done("Nothing new is heard nearby", None),
                    };
                };
                if self.by_id.contains_key(*id) {
                    return Step::done(format!("“{label}” is already added"), None);
                }
                let mut spec = DeviceSpec::new(*ty, id, label, None);
                spec.network = Some(BLUETOOTH.into());
                match self.add_listed(vec![spec]).await {
                    Ok(_) => {
                        self.report_health();
                        Step::done(format!("Added “{label}”"), None)
                    }
                    Err(e) => Step::error("The device could not be added", Some(e)),
                }
            }
            NetState::Found => match pick.as_deref() {
                Some("address") => {
                    self.keep(flow_id, State::Net(NetState::Address));
                    Step::form(
                        "The device's address",
                        Some("Its IP address or name on the home network.".into()),
                        json!({"type": "object", "required": ["address"], "properties": {
                            "address": {"type": "string", "title": "Address", "minLength": 1, "maxLength": 100}}}),
                    )
                }
                // Too old: the module refuses it whatever the core showed.
                Some(p) if p == TOO_OLD.0 => Step::error(
                    "This device's firmware is too old",
                    Some(format!(
                        "HomeSM works with it from firmware {} on. Update its firmware, then add it again.",
                        too_old_firmware().version
                    )),
                )
                .firmware_required(too_old_firmware().name(TOO_OLD.1).model(TOO_OLD.2)),
                Some(p) => match FOUND.iter().find(|f| f.0 == p) {
                    Some((id, label, ty, _)) if !self.by_id.contains_key(*id) => {
                        match self.add_listed(vec![DeviceSpec::new(*ty, id, label, None)]).await {
                            Ok(_) => Step::done(format!("Added “{label}”"), None),
                            Err(e) => Step::error("The device could not be added", Some(e)),
                        }
                    }
                    Some((_, label, _, _)) => Step::done(format!("“{label}” is already added"), None),
                    None => {
                        self.keep(flow_id, State::Net(NetState::Found));
                        self.found_step()
                    }
                },
                None => {
                    self.keep(flow_id, State::Net(NetState::Found));
                    self.found_step()
                }
            },
            NetState::Address => {
                let address = input
                    .get("address")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|a| !a.is_empty() && a.chars().count() <= 100);
                match address {
                    Some(a) => {
                        let label = format!("Wi-Fi plug at {a}");
                        let label: String = label.chars().take(crate::home::MAX_LABEL).collect();
                        let id = unique_id("wifi_plug", &self.taken_ids());
                        match self
                            .add_listed(vec![DeviceSpec::new(DeviceType::Plug, &id, &label, None)])
                            .await
                        {
                            Ok(_) => Step::done(format!("Added “{label}”"), None),
                            Err(e) => Step::error("The device could not be added", Some(e)),
                        }
                    }
                    None => {
                        self.keep(flow_id, State::Net(NetState::Address));
                        Step::form(
                            "The device's address",
                            Some("An address is needed.".into()),
                            json!({"type": "object", "required": ["address"], "properties": {
                                "address": {"type": "string", "title": "Address", "minLength": 1, "maxLength": 100}}}),
                        )
                    }
                }
            }
        }
    }
}

fn zigbee_menu(z: &ZigbeeNet) -> Step {
    Step::choice(
        "The Zigbee network is set up",
        Some(format!(
            "The simulated network runs on channel {}, on the {}.",
            z.channel,
            radio_title(&z.radio)
        )),
        vec![
            choice("channel", "Change the channel", None),
            choice(
                "move",
                "Use another radio",
                Some("For a radio that was replaced; devices stay paired.".into()),
            ),
            choice("remove", "Remove the network", None),
            choice("keep", "Leave it as it is", None),
        ],
    )
}

impl Sim {
    fn listeners_step(&self, text: Option<&str>) -> Step {
        Step::choice(
            "What listens for Bluetooth?",
            Some(
                text.unwrap_or("Choose one to listen through it; one that listens already stops.")
                    .into(),
            ),
            LISTENERS
                .iter()
                .map(|(id, title, what)| {
                    let on = self.home.bluetooth.iter().any(|l| l == id);
                    choice(
                        id,
                        title,
                        Some(if on {
                            "Listening now.".into()
                        } else {
                            (*what).into()
                        }),
                    )
                })
                .collect(),
        )
    }

    /// What is heard nearby that is not added yet, or `None` when everything is.
    fn heard_step(&self) -> Option<Step> {
        let through = LISTENERS
            .iter()
            .find(|(id, _, _)| self.home.bluetooth.iter().any(|l| l == id))
            .map_or("a listener", |(_, t, _)| t);
        let choices: Vec<Choice> = HEARD
            .iter()
            .enumerate()
            .filter(|(_, (id, _, _, _))| !self.by_id.contains_key(*id))
            .map(|(i, (id, label, _, says))| {
                choice(
                    id,
                    label,
                    Some(format!("−{} dBm through {through}; {says}", 52 + 6 * i)),
                )
            })
            .collect();
        (!choices.is_empty()).then(|| {
            Step::choice(
                "Which device?",
                Some("Heard nearby, the strongest first.".into()),
                choices,
            )
        })
    }

    fn found_step(&self) -> Step {
        let mut choices: Vec<Choice> = FOUND
            .iter()
            .map(|(id, label, _, address)| {
                let here = if self.by_id.contains_key(*id) {
                    ", already added"
                } else {
                    ""
                };
                choice(id, label, Some(format!("{address}{here}")))
            })
            .collect();
        choices.push(
            choice(
                TOO_OLD.0,
                TOO_OLD.1,
                Some(format!("{}, {}", TOO_OLD.2, TOO_OLD.3)),
            )
            .firmware_required(too_old_firmware()),
        );
        choices.push(choice(
            "address",
            "Enter an address",
            Some("For a device that was not found".into()),
        ));
        Step::choice(
            "Which device?",
            Some(format!("{} simulated devices answered.", FOUND.len() + 1)),
            choices,
        )
    }

    // ------------------------------------------------------------ pairing

    /// Opens a pairing window on one of the simulated Zigbee networks: the
    /// one `options.network` names, or the only one.
    pub(crate) fn pair(&mut self, p: &OperationStartParams) -> Result<(), RpcError> {
        let nets: Vec<&'static str> = self.zigbees().map(|(id, _)| id).collect();
        let network = match (p.network_id(), nets.as_slice()) {
            (_, []) => {
                return Err(RpcError::new(
                    code::NOT_READY,
                    "set up the simulated Zigbee network first",
                ));
            }
            (Some(n), _) => nets
                .iter()
                .find(|x| **x == n)
                .copied()
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "no such network"))?,
            (None, [only]) => *only,
            (None, _) => {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    "name the network to open: zigbee or zigbee2",
                ));
            }
        };
        if self.is_down(network) {
            return Err(RpcError::new(
                code::NOT_READY,
                "the simulated Zigbee network is stopped; start it first",
            ));
        }
        self.end_pairing(OpState::Done, "Another pairing window was opened.");
        let secs = p
            .duration_s
            .unwrap_or(PAIRING_S)
            .min(homesm_protocol::MAX_PAIRING_S);
        let now = Instant::now();
        // A device that left the network joins it again in this window, as
        // a reset device put into pairing mode does; on the second network
        // one that is on it does too, as a paired one put into pairing mode.
        let on: Vec<&crate::sim::SimDevice> = self
            .devices
            .values()
            .filter(|d| d.spec.network.as_deref() == Some(network))
            .collect();
        let left = on
            .iter()
            .filter(|d| d.device.left_at.is_some())
            .map(|d| d.id.clone())
            .min();
        let known = on
            .iter()
            .map(|d| d.id.clone())
            .min()
            .filter(|_| network == ZIGBEE_2);
        let again = left.or(known);
        self.pairing = Some(Pairing {
            op: p.op.clone(),
            network: network.to_owned(),
            joined: 0,
            again,
            rejoined: false,
        });
        self.notifier.operation(
            Operation::new(&p.op, OpState::Running)
                .evidence("The simulated Zigbee network is open for new devices."),
        );
        self.pair_timers(
            &p.op,
            now + FIRST_JOIN,
            now + Duration::from_secs(u64::from(secs)),
        );
        self.report_health();
        Ok(())
    }

    /// Ends the open pairing window, if any.
    pub(crate) fn end_pairing(&mut self, state: OpState, evidence: &str) {
        if let Some(p) = self.pairing.take() {
            let joined = match p.joined {
                0 => "No device joined.".to_owned(),
                1 => "One device joined.".to_owned(),
                n => format!("{n} devices joined."),
            };
            self.notifier.operation(
                Operation::new(&p.op, state).evidence(format!("{evidence} {joined}").trim().to_owned()),
            );
            self.report_health();
        }
    }

    /// Whether `op` is the open pairing window.
    pub(crate) fn is_pairing(&self, op: &str) -> bool {
        self.pairing.as_ref().is_some_and(|p| p.op == op)
    }

    /// The next simulated device joins the open window `op`: on the second
    /// network, first a device already on it joins again (it is offline for
    /// [`REJOIN`]), then plugs of one model without a name of their own.
    pub(crate) async fn join(&mut self, op: &str) {
        let Some(p) = self.pairing.as_ref().filter(|p| p.op == op) else {
            return;
        };
        if p.joined + u32::from(p.rejoined) >= JOINS_PER_WINDOW {
            return;
        }
        let network = p.network.clone();
        if let Some(again) = self.pairing.as_mut().and_then(|p| {
            p.rejoined |= p.again.is_some();
            p.again.take()
        }) {
            if let Some(key) = self.by_id.get(&again).copied() {
                let left = self.devices.get(&key).is_some_and(|d| d.device.left_at.is_some());
                self.rejoin(key, if left { Duration::ZERO } else { REJOIN });
                tracing::info!("{again} joins the simulated Zigbee network again");
            }
            self.join_later(op, Instant::now() + NEXT_JOIN);
            return;
        }
        let on_network = self
            .home
            .devices
            .iter()
            .filter(|d| d.network.as_deref() == Some(network.as_str()))
            .count();
        let (label, ty) = if network == ZIGBEE {
            JOINING[on_network % JOINING.len()]
        } else {
            ("Zigbee plug", DeviceType::Plug)
        };
        let id = unique_id(label, &self.taken_ids());
        let mut spec = DeviceSpec::new(ty, &id, label, None);
        if network != ZIGBEE {
            spec.label = None;
        }
        spec.network = Some(network.clone());
        if let Err(e) = self.add_listed(vec![spec]).await {
            tracing::warn!("a simulated device could not join: {e}");
            return;
        }
        tracing::info!("{label} joined the simulated Zigbee network {network} as {id}");
        let shown = if network == ZIGBEE {
            label.to_owned()
        } else {
            DeviceType::Plug.model()
        };
        if let Some(p) = self.pairing.as_mut() {
            p.joined += 1;
            let left = p.joined + u32::from(p.rejoined) < JOINS_PER_WINDOW;
            let op = p.op.clone();
            self.notifier
                .operation(Operation::new(&op, OpState::Running).evidence(format!("“{shown}” joined.")));
            if left {
                self.join_later(&op, Instant::now() + NEXT_JOIN);
            }
        }
        self.report_health();
    }
}

// ------------------------------------------------------------ stopping and starting

impl Sim {
    /// Whether nothing on the network answers: it is stopped, or starting.
    pub(crate) fn is_down(&self, net: &str) -> bool {
        match self.net_changes.iter().find(|c| c.network == net) {
            Some(c) => c.up,
            None => self.home.stopped.iter().any(|n| n == net),
        }
    }

    /// Whether the device is on a network that is stopped or starting.
    pub(crate) fn network_down(&self, dev: &SimDevice) -> bool {
        dev.spec.network.as_deref().is_some_and(|n| self.is_down(n))
    }

    /// The network's state, as its health reports it: running while it is
    /// being stopped, until it is.
    fn net_state(&self, net: &str) -> NetworkState {
        match self.net_changes.iter().find(|c| c.network == net) {
            Some(c) if c.up => NetworkState::Starting,
            Some(_) => NetworkState::Running,
            None if self.home.stopped.iter().any(|n| n == net) => NetworkState::Stopped,
            None => NetworkState::Running,
        }
    }

    /// Whether the simulation has the network now.
    fn has_network(&self, net: &str) -> bool {
        match net {
            BLUETOOTH => !self.home.bluetooth.is_empty(),
            _ => self.zigbees().any(|(id, _)| id == net),
        }
    }

    /// The links of a simulated Zigbee network, if there is one.
    pub(crate) fn links(&self, net: &str) -> Option<Vec<MapLink>> {
        let (_, zigbee) = self.zigbees().find(|(id, _)| *id == net)?;
        let mut on: Vec<Member> = self
            .devices
            .values()
            .filter(|d| d.spec.network.as_deref() == Some(net) && d.online)
            .map(|d| {
                let has = |c: &str| {
                    d.device
                        .parts
                        .iter()
                        .any(|p| p.capabilities.iter().any(|x| x.capability == c))
                };
                Member {
                    id: &d.id,
                    room: d.spec.room.as_deref(),
                    routes: has("onoff") && !has("battery"),
                }
            })
            .collect();
        on.sort_by_key(|m| m.id);
        Some(mesh(&zigbee.radio, &on))
    }

    /// Who hears whom on a simulated Zigbee network, made up from its
    /// devices ([`mesh`]).
    pub(crate) fn network_map(&mut self, p: &OperationStartParams) -> Result<(), RpcError> {
        let net = p
            .network_id()
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "name the network: options.network"))?
            .to_owned();
        if !self.zigbees().any(|(id, _)| id == net) {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no Zigbee network {net}"),
            ));
        }
        if self.home.stopped.contains(&net) {
            return Err(RpcError::new(code::NOT_READY, "the simulated network is stopped"));
        }
        let mut links = self.links(&net).unwrap_or_default();
        links.truncate(homesm_protocol::MAX_MAP_LINKS);
        let routers = links
            .iter()
            .filter(|l| l.relation.as_deref() == Some("parent"))
            .count();
        let map = NetworkMap::new(crate::clock::now_ms(), links);
        self.notifier.operation(
            Operation::new(&p.op, OpState::Done)
                .evidence(format!(
                    "The simulated radio said whom it hears, and so did each router: {routers}."
                ))
                .map(map),
        );
        Ok(())
    }

    /// `operation.start` with the kind `network_stop`, `network_start` or
    /// `network_restart`: stopping takes [`STOPPING`], starting
    /// [`STARTING`]; a network already as asked is done at once. What was
    /// asked is kept in the home file at once, so that a module started
    /// again meanwhile keeps it.
    pub(crate) fn network_op(&mut self, p: &OperationStartParams) -> Result<(), RpcError> {
        let net = p
            .network_id()
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "name the network: options.network"))?
            .to_owned();
        if !self.has_network(&net) {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no network {net}")));
        }
        if self.net_changes.iter().any(|c| c.network == net) {
            return Err(RpcError::new(
                code::BUSY,
                "the network is being stopped or started",
            ));
        }
        let stopped = self.home.stopped.contains(&net);
        let up = match p.kind {
            OperationKind::NetworkStop if stopped => {
                return self.done_soon(&p.op, "The simulated network is stopped already.");
            }
            OperationKind::NetworkStart if !stopped => {
                return self.done_soon(&p.op, "The simulated network runs already.");
            }
            OperationKind::NetworkStop => false,
            _ => true,
        };
        if up {
            // A restart takes everything on it down first.
            if !stopped {
                self.take_down(&net);
            }
            self.home.stopped.retain(|n| *n != net);
        } else {
            self.home.stopped.push(net.clone());
        }
        self.save_home();
        self.net_changes.push(NetChange {
            op: p.op.clone(),
            network: net,
            up,
        });
        self.network_at(Instant::now() + if up { STARTING } else { STOPPING }, &p.op);
        let evidence = if up {
            "The simulated network is starting."
        } else {
            "The simulated network is stopping."
        };
        self.notifier
            .operation(Operation::new(&p.op, OpState::Running).evidence(evidence));
        self.report_health();
        Ok(())
    }

    /// The network `op` stops or starts is stopped, or runs: its devices go
    /// offline, or those that were on it come back with their values.
    pub(crate) fn network_done(&mut self, op: &str) {
        let Some(i) = self.net_changes.iter().position(|c| c.op == op) else {
            return;
        };
        let change = self.net_changes.remove(i);
        let evidence = if change.up {
            let back: Vec<u32> = self
                .devices
                .iter()
                .filter(|(_, d)| {
                    d.spec.network.as_deref() == Some(change.network.as_str())
                        && d.gone == Gone::No
                        && d.device.left_at.is_none()
                })
                .map(|(k, _)| *k)
                .collect();
            for k in back {
                self.set_online(k, true);
            }
            tracing::info!("the simulated network {} runs", change.network);
            "The simulated network runs; its devices are back."
        } else {
            self.take_down(&change.network);
            tracing::info!("the simulated network {} is stopped", change.network);
            "The simulated network is stopped; its radio is free."
        };
        // Its state first, so that the end finds the network as it left it.
        self.report_health();
        self.notifier
            .operation(Operation::new(op, OpState::Done).evidence(evidence));
    }

    /// A network that is gone: it is no longer kept stopped, and its
    /// stopping or starting ends.
    fn forget(&mut self, net: &str) {
        self.home.stopped.retain(|n| n != net);
        if let Some(i) = self.net_changes.iter().position(|c| c.network == net) {
            let change = self.net_changes.remove(i);
            self.notifier.operation(
                Operation::new(&change.op, OpState::Cancelled).evidence("The network was removed."),
            );
        }
    }

    /// Everything on the network stops answering: its pairing window
    /// closes, its devices go offline and their values cannot be had.
    fn take_down(&mut self, net: &str) {
        if self.pairing.as_ref().is_some_and(|p| p.network == net) {
            self.end_pairing(OpState::Cancelled, "The network was stopped.");
        }
        let on: Vec<u32> = self
            .devices
            .iter()
            .filter(|(_, d)| d.spec.network.as_deref() == Some(net))
            .map(|(k, _)| *k)
            .collect();
        for k in on {
            self.set_online(k, false);
        }
    }
}
