//! The set-up conversation "Add a solar inverter or battery" (`add`): the
//! maker; the way in, where a maker has two (Huawei's dongle or the
//! inverter's own network, Sungrow's WiNet-S or its LAN port); the address,
//! with the Modbus unit id for SunSpec, Huawei and Sungrow and the customer
//! password for a Powerwall. The source is then read once, in a task of its
//! own, and added with what it gave, or the form comes again with what went
//! wrong in plain words: nothing answered, something else answered, the
//! password was refused. A Powerwall 3, which has no local API, is said so.

use std::time::Duration;

use homesm_modkit::local::parse_host;
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::Module;
use crate::device::Seen;
use crate::modbus::Client;
use crate::model::{Kind, Thing};
use crate::source::{Failure, Maker, Reader, Timing, Way};
use crate::store::Entry;

/// Open conversations at most, and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Sources at most.
pub const MAX_SOURCES: usize = 16;
const MAX_ADDRESS: usize = 260;
const MAX_PASSWORD: usize = 128;

pub enum Event {
    Probed {
        flow: String,
        maker: Maker,
        way: Way,
        typed: (String, Option<u8>),
        result: Result<(Entry, Vec<Thing>), Failure>,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Maker,
    Way(Maker),
    Form(Maker, Way),
    Probing,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

fn picked(input: &Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(str::to_owned)
}

/// A unit id, typed as a number or as text.
fn unit(input: &Map<String, Value>) -> Option<Option<u8>> {
    match input.get("unit") {
        None | Some(Value::Null) => Some(None),
        Some(Value::Number(n)) => n.as_u64().filter(|u| *u <= 247).map(|u| Some(u as u8)),
        Some(Value::String(s)) if s.trim().is_empty() => Some(None),
        Some(Value::String(s)) => s.trim().parse::<u8>().ok().filter(|u| *u <= 247).map(Some),
        _ => None,
    }
}

pub fn maker_step(text: Option<&str>) -> Step {
    Step::choice(
        "Which inverter or battery is it?",
        Some(
            text.unwrap_or("HomeSM reads it on the home network, with no cloud service.")
                .to_owned(),
        ),
        vec![
            Choice::new("sunspec", "A SunSpec inverter, meter or battery").text(
                "SMA, SolarEdge, KOSTAL, a Fronius over Modbus and others that offer SunSpec over Modbus TCP"
                    .to_owned(),
            ),
            Choice::new("fronius", "Fronius")
                .text("A Symo, Primo or GEN24 with its meter and battery, over its Solar API".to_owned()),
            Choice::new("tesla", "Tesla Powerwall 2 or Powerwall+")
                .text("Through its Backup Gateway, with the customer password".to_owned()),
            Choice::new("powerwall3", "Tesla Powerwall 3")
                .text("It has no local API on the home network".to_owned()),
            Choice::new("huawei", "Huawei SUN2000")
                .text("With its power meter and LUNA2000 battery, over Modbus TCP".to_owned()),
            Choice::new("sungrow", "Sungrow hybrid inverter (SH)")
                .text("With its battery, over Modbus TCP".to_owned()),
        ],
    )
}

fn way_step(maker: Maker, text: Option<&str>) -> Step {
    let choices = match maker {
        Maker::Huawei => vec![
            Choice::new("dongle", "Through its SDongle")
                .text("The dongle on the home network: port 502, Modbus unit 1".to_owned()),
            Choice::new("inverter", "The inverter's own network").text(
                "Its Wi-Fi access point SUN2000-… at 192.168.200.1, or its LAN port: port 6607, Modbus unit 0"
                    .to_owned(),
            ),
        ],
        _ => vec![
            Choice::new("winet", "Through its WiNet-S dongle")
                .text("Port 502, Modbus unit 1, with the dongle's Modbus TCP port turned on".to_owned()),
            Choice::new("lan", "The inverter's LAN port").text("Port 502, Modbus unit 1".to_owned()),
        ],
    };
    Step::choice(
        "How is it reached?",
        Some(text.unwrap_or("Pick the way in.").to_owned()),
        choices,
    )
}

/// What a maker's form says before anything went wrong.
fn form_text(maker: Maker, way: Way) -> &'static str {
    match (maker, way) {
        (Maker::Sunspec, _) => {
            "Its address on the home network, and its Modbus unit id. Several inverters behind one address are each added with their own unit id."
        }
        (Maker::Fronius, _) => {
            "Its address on the home network. The Solar API answers without a password; a GEN24 answers once it is turned on in the inverter's own web page."
        }
        (Maker::Tesla, _) => {
            "The Backup Gateway's address on the home network, and the customer password set in its own page (often the last five characters of the password on the gateway's sticker). It is kept only in this module's private file, in no backup, and never logged."
        }
        (Maker::Huawei, Way::Inverter) => {
            "The inverter's address: 192.168.200.1 on its own Wi-Fi access point. Modbus TCP must be turned on in the inverter, with the installer's account in the FusionSolar or SUN2000 app."
        }
        (Maker::Huawei, _) => {
            "The SDongle's address on the home network. Modbus TCP must be turned on in the inverter, with the installer's account in the FusionSolar app: Settings › Communication configuration › Dongle parameter settings › Modbus TCP, unrestricted."
        }
        (Maker::Sungrow, Way::Winet) => {
            "The WiNet-S dongle's address on the home network. Its Modbus TCP port 502 must be turned on in the iSolarCloud app, and the dongle's firmware be recent."
        }
        (Maker::Sungrow, _) => "The inverter's address on the home network, at its LAN port.",
    }
}

pub fn form(maker: Maker, way: Way, text: Option<String>, typed: Option<&(String, Option<u8>)>) -> Step {
    let title = match maker {
        Maker::Sunspec => "The SunSpec device",
        Maker::Fronius => "The Fronius inverter",
        Maker::Tesla => "The Powerwall's gateway",
        Maker::Huawei => "The Huawei inverter",
        Maker::Sungrow => "The Sungrow inverter",
    };
    let port = maker.port(way);
    let mut props = Map::new();
    let mut address = json!({
        "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
        "description": format!("Such as 192.168.1.50, with :port where it is not {port}"),
    });
    if let (Some((a, _)), Some(o)) = (typed, address.as_object_mut()) {
        o.insert("default".into(), Value::String(a.clone()));
    }
    props.insert("address".into(), address);
    let mut required = vec!["address"];
    if maker.modbus() {
        let u = typed.and_then(|t| t.1).unwrap_or_else(|| maker.unit(way));
        props.insert(
            "unit".into(),
            json!({"type": "integer", "title": "Modbus unit id", "minimum": 0, "maximum": 247, "default": u}),
        );
    }
    if maker == Maker::Tesla {
        props.insert(
            "password".into(),
            json!({"type": "string", "title": "Customer password", "format": "password",
                   "minLength": 1, "maxLength": MAX_PASSWORD}),
        );
        required.push("password");
    }
    Step::form(
        title,
        Some(text.unwrap_or_else(|| form_text(maker, way).to_owned())),
        json!({"type": "object", "required": required, "properties": props}),
    )
}

/// Words in a list: "a", "a and b", "a, b and c".
fn listed(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// How many strings, in words.
fn strings(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 string".into()),
        n => Some(format!("{n} strings")),
    }
}

/// One device in words: "its inverter with 2 strings", "its hybrid
/// inverter with its panels, its battery, its grid meter and 2 strings",
/// "its Powerwall with its grid meter, its panels and its battery".
fn device_words(key: &str, s: &Seen) -> String {
    if !s.streams() {
        return match strings(s.strings.len()) {
            Some(n) => format!("{} with {n}", s.kind.words()),
            None => s.kind.words().to_owned(),
        };
    }
    let mut inner: Vec<String> = s
        .parts
        .iter()
        .map(|p| match p.kind {
            Kind::Inverter => "its panels".to_owned(),
            k => k.words().to_owned(),
        })
        .collect();
    inner.extend(strings(s.strings.len()));
    let what = if key == crate::tesla::KEY {
        "its Powerwall"
    } else {
        "its hybrid inverter"
    };
    format!("{what} with {}", listed(&inner))
}

/// What was added, in words.
fn summary(e: &Entry) -> String {
    let mut parts = Vec::new();
    for kind in [Kind::Grid, Kind::Meter, Kind::Inverter, Kind::Battery] {
        for (key, s) in e.seen.iter().filter(|(_, s)| s.kind == kind) {
            parts.push(device_words(key, s));
        }
    }
    let list = listed(&parts);
    // Named by its inverter where it names its model, else by its maker.
    let inverter = e
        .seen
        .values()
        .find(|s| s.kind == Kind::Inverter && !s.model.is_empty() && !s.maker.is_empty());
    let name = match inverter {
        Some(s) => format!("{} {}", s.maker, s.model),
        None => e.maker.name().to_owned(),
    };
    let every = e.maker.every(e.way).as_secs();
    format!(
        "{name}, {}: {list}. Its power is read every {every} seconds and its totals every minute.",
        e.shown()
    )
}

/// Reads a source once, with a connection of its own.
async fn probe(mut e: Entry, timing: Timing) -> Result<(Entry, Vec<Thing>), Failure> {
    let mut reader = e.reader();
    let mut client = e
        .maker
        .modbus()
        .then(|| Client::new(e.host.clone(), e.port, timing.pace(e.maker.pace(e.way))));
    let things = reader.read(client.as_mut(), true).await?;
    if things.is_empty() {
        return Err(Failure::NotThis(format!(
            "{} answers, but gives nothing this module reads",
            e.address()
        )));
    }
    if let Reader::Tesla(t) = &reader {
        // A Powerwall added again keeps the certificate it was added with.
        if let Some(c) = t.certificate() {
            e.certificate = c;
        }
    }
    Ok((e, things))
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

impl Module {
    fn open_flow(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn set_state(&mut self, flow: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of sources cannot be read", Some(why.clone())),
            ));
        }
        let flow = self.open_flow(FlowState::Maker);
        Ok(SetupStep::new(flow, maker_step(None)))
    }

    fn end(&mut self, flow: &str, step: Step) -> Step {
        self.set_state(flow, FlowState::Ended(Box::new(step.clone())));
        step
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow = p.flow_id.clone();
        let Some(f) = self.flows.get(&flow) else {
            return SetupStep::new(
                flow,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from \"Add a device\".".into()),
                ),
            );
        };
        let state = f.state.clone();
        let choice = picked(&p.input);
        let step = match state {
            FlowState::Maker => {
                let maker = match choice.as_deref() {
                    Some("sunspec") => Some(Maker::Sunspec),
                    Some("fronius") => Some(Maker::Fronius),
                    Some("tesla") => Some(Maker::Tesla),
                    Some("huawei") => Some(Maker::Huawei),
                    Some("sungrow") => Some(Maker::Sungrow),
                    _ => None,
                };
                match (choice.as_deref(), maker) {
                    (Some("powerwall3"), _) => self.end(
                        &flow,
                        Step::error(
                            "A Powerwall 3 cannot be added",
                            Some(
                                "A Powerwall 3 has no local API on the home network, so HomeSM cannot read it there. A Powerwall 2 or Powerwall+ is read through its Backup Gateway."
                                    .into(),
                            ),
                        ),
                    ),
                    (_, Some(m)) if !m.ways().is_empty() => {
                        self.set_state(&flow, FlowState::Way(m));
                        way_step(m, None)
                    }
                    (_, Some(m)) => {
                        self.set_state(&flow, FlowState::Form(m, Way::Direct));
                        form(m, Way::Direct, None, None)
                    }
                    _ => maker_step(Some("Pick one of the list.")),
                }
            }
            FlowState::Way(m) => {
                let way = match choice.as_deref() {
                    Some("dongle") => Some(Way::Dongle),
                    Some("inverter") => Some(Way::Inverter),
                    Some("winet") => Some(Way::Winet),
                    Some("lan") => Some(Way::Lan),
                    _ => None,
                }
                .filter(|w| m.ways().contains(w));
                match way {
                    Some(w) => {
                        self.set_state(&flow, FlowState::Form(m, w));
                        form(m, w, None, None)
                    }
                    None => way_step(m, Some("Pick one of the two.")),
                }
            }
            FlowState::Form(m, w) => self.form_step(&flow, m, w, &p.input),
            FlowState::Probing => {
                Step::progress("Reading it", Some("Still waiting for its answer.".into()), 0.0)
            }
            FlowState::Ended(step) => *step,
        };
        SetupStep::new(flow, step)
    }

    fn form_step(&mut self, flow: &str, m: Maker, w: Way, input: &Map<String, Value>) -> Step {
        let typed_address = field(input, "address", MAX_ADDRESS);
        let typed_unit = unit(input);
        let typed = (typed_address.clone().unwrap_or_default(), typed_unit.flatten());
        let Some((host, port)) = typed_address.as_deref().and_then(|a| parse_host(a, m.port(w))) else {
            return form(
                m,
                w,
                Some("An address such as 192.168.1.50 is needed.".into()),
                Some(&typed),
            );
        };
        if m.modbus() && typed_unit.is_none() {
            return form(
                m,
                w,
                Some("A Modbus unit id is a number from 0 to 247.".into()),
                Some(&typed),
            );
        }
        let password = if m == Maker::Tesla {
            match field(input, "password", MAX_PASSWORD) {
                Some(p) => p,
                None => {
                    return form(
                        m,
                        w,
                        Some("The customer password is needed.".into()),
                        Some(&typed),
                    );
                }
            }
        } else {
            String::new()
        };
        let mut candidate = Entry {
            id: String::new(),
            maker: m,
            way: w,
            host,
            port,
            unit: m.modbus().then(|| typed.1.unwrap_or_else(|| m.unit(w))),
            password,
            certificate: String::new(),
            seen: Default::default(),
            removed: Vec::new(),
            absorbed: Vec::new(),
        };
        let have = self.store.sources.iter().find(|e| e.same(&candidate)).cloned();
        match &have {
            // A Powerwall added again takes the password given now, its
            // gateway known by the certificate it was added with.
            Some(h) if m == Maker::Tesla => candidate.certificate.clone_from(&h.certificate),
            Some(h) => {
                return self.end(
                    flow,
                    Step::done(
                        "This source is already here",
                        Some(format!("{} is read already.", capital(&h.shown()))),
                    ),
                );
            }
            None => {}
        }
        if have.is_none() && self.store.sources.len() >= MAX_SOURCES {
            return self.end(
                flow,
                Step::error(
                    "No more sources",
                    Some(format!(
                        "This module reads at most {MAX_SOURCES} sources; remove one first."
                    )),
                ),
            );
        }
        self.set_state(flow, FlowState::Probing);
        let text = format!("Asking {}.", candidate.shown());
        // One connection per address: the address's own task waits while
        // the source is read here.
        let address = candidate.address();
        self.pause_address(&address);
        let tx = self.events_tx.clone();
        let timing = self.timing;
        let flow = flow.to_owned();
        tokio::spawn(async move {
            let result = probe(candidate, timing).await;
            let _ = tx
                .send(Event::Probed {
                    flow,
                    maker: m,
                    way: w,
                    typed,
                    result,
                })
                .await;
        });
        Step::progress("Reading it", Some(text), 0.0)
    }

    pub(crate) fn event(&mut self, e: Event) {
        let Event::Probed {
            flow,
            maker,
            way,
            typed,
            result,
        } = e;
        let (state, step) = match result {
            Ok((entry, things)) => {
                let address = entry.address();
                let step = self.added(entry, things);
                self.start_address(&address);
                (FlowState::Ended(Box::new(step.clone())), step)
            }
            Err(why) => {
                let address = parse_host(&typed.0, maker.port(way))
                    .map(|(h, p)| homesm_modkit::local::Target::plain(h, p).authority());
                if let Some(a) = address {
                    self.start_address(&a);
                }
                let text = match &why {
                    // What the health adds after "; " (when it is tried
                    // again, how to set it) is not the form's.
                    Failure::Refused(_) | Failure::Locked(..) => {
                        format!("{}.", capital(why.words().split("; ").next().unwrap_or_default()))
                    }
                    _ => format!("{}. Check the address and try again.", capital(why.words())),
                };
                (
                    FlowState::Form(maker, way),
                    form(maker, way, Some(text), Some(&typed)),
                )
            }
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// A source read: added, with what it gave as its first read.
    fn added(&mut self, mut entry: Entry, things: Vec<Thing>) -> Step {
        if let Some(i) = self.store.sources.iter().position(|e| e.same(&entry))
            && entry.maker == Maker::Tesla
        {
            self.store.sources[i].password = entry.password;
            // Restored without its private folder: the certificate shown now
            // is kept.
            if self.store.sources[i].certificate.is_empty() {
                self.store.sources[i].certificate = entry.certificate;
            }
            self.save();
            tracing::info!("{}: its password set again", self.store.sources[i].id);
            return Step::done(
                "The Powerwall's password is set again",
                Some(format!(
                    "{} is read with it from now on.",
                    capital(&self.store.sources[i].shown())
                )),
            );
        }
        if let Some(have) = self.store.sources.iter().find(|e| e.same(&entry)) {
            return Step::done(
                "This source is already here",
                Some(format!("{} is read already.", capital(&have.shown()))),
            );
        }
        if self.store.sources.len() >= MAX_SOURCES {
            return Step::error(
                "No more sources",
                Some(format!(
                    "This module reads at most {MAX_SOURCES} sources; remove one first."
                )),
            );
        }
        let mut id = homesm_base::ids::random(8);
        while self.store.sources.iter().any(|e| e.id == id) {
            id = homesm_base::ids::random(8);
        }
        entry.id = id.clone();
        for t in &things {
            entry
                .seen
                .entry(t.key.clone())
                .or_insert_with(|| crate::device::Seen::new(t.kind))
                .take(t);
        }
        let text = summary(&entry);
        tracing::info!("added {id}: {}", entry.shown());
        self.store.sources.push(entry.clone());
        self.save();
        self.begin_source(&entry);
        // The read heard is the devices' first.
        self.on_link(crate::source::FromLink::Read {
            id,
            things,
            totals: true,
        });
        Step::done("Added the source", Some(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_added_is_said() {
        let mut e = Entry {
            id: "x".into(),
            maker: Maker::Fronius,
            way: Way::Direct,
            host: "192.168.1.50".into(),
            port: 80,
            unit: None,
            password: String::new(),
            certificate: String::new(),
            seen: Default::default(),
            removed: Vec::new(),
            absorbed: Vec::new(),
        };
        let mut inv = Seen::new(Kind::Inverter);
        inv.maker = "Fronius".into();
        inv.model = "Symo GEN24 10.0".into();
        inv.strings = vec![String::new(), String::new()];
        e.seen.insert("inverter_1".into(), inv);
        e.seen.insert("meter".into(), Seen::new(Kind::Grid));
        e.seen.insert("battery".into(), Seen::new(Kind::Battery));
        assert_eq!(
            summary(&e),
            "Fronius Symo GEN24 10.0, the Fronius at 192.168.1.50: its grid meter, its inverter with 2 strings and its battery. Its power is read every 5 seconds and its totals every minute."
        );
        // A hybrid inverter is one device, its streams in its words.
        let mut hybrid = e.clone();
        hybrid.seen.clear();
        let mut inv = Seen::new(Kind::Inverter);
        inv.maker = "Fronius".into();
        inv.model = "Symo GEN24 10.0".into();
        inv.strings = vec![String::new(), String::new()];
        for (part, kind) in [
            ("solar", Kind::Inverter),
            ("battery", Kind::Battery),
            ("grid", Kind::Grid),
        ] {
            inv.parts.push(crate::device::PartSeen {
                part: part.into(),
                kind,
                ..Default::default()
            });
        }
        hybrid.seen.insert("inverter_1".into(), inv);
        assert_eq!(
            summary(&hybrid),
            "Fronius Symo GEN24 10.0, the Fronius at 192.168.1.50: its hybrid inverter with its panels, its battery, its grid meter and 2 strings. Its power is read every 5 seconds and its totals every minute."
        );
        let mut i = Map::new();
        i.insert("unit".into(), json!("3"));
        assert_eq!(unit(&i), Some(Some(3)));
        i.insert("unit".into(), json!(300));
        assert_eq!(unit(&i), None);
        let f = form(Maker::Tesla, Way::Direct, None, None);
        let s = serde_json::to_string(&f).unwrap_or_default();
        assert!(s.contains("\"format\":\"password\""), "{s}");
        assert!(!s.contains("\"unit\""), "{s}");
        let f = serde_json::to_string(&form(Maker::Huawei, Way::Inverter, None, None)).unwrap_or_default();
        assert!(f.contains("\"default\":0"), "{f}");
    }
}
