//! The `add` conversation: a search of the network for `_ipp._tcp` and
//! `_ipps._tcp`, a list of the printers that answered with "Enter an
//! address", a form for an address (and an SNMP community), then a first
//! read of the printer over IPP and over SNMP; it ends with the printer
//! added or with what went wrong, in plain words.

use std::collections::BTreeMap;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer as MdnsAnswer};
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::api::{self, Profile};
use crate::client::{self, Target, Trust};
use crate::device::{INTERVAL, ToDevice};
use crate::mib;
use crate::store::Stored;
use crate::{MAX_DEVICES, Module};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 253;
const MAX_PATH: usize = 128;
const MAX_COMMUNITY: usize = 32;
const IPP: &str = "_ipp._tcp.local";
const IPPS: &str = "_ipps._tcp.local";
/// The resource paths tried for an address given without one.
const PATHS: &[&str] = &["ipp/print", "ipp", "ipp/printer"];

/// A printer that answered the search.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// `host:port`.
    pub host: String,
    /// Its resource path (`rp`).
    pub path: String,
    /// It answers only `_ipps._tcp`: over TLS.
    pub tls: bool,
    /// Its make and model (`ty`), else its instance name.
    pub title: String,
    /// Its UUID (`UUID`), when it says.
    pub uuid: Option<String>,
}

pub enum Event {
    Found {
        flow: String,
        printers: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Box<Result<Probed, String>>,
    },
}

/// A printer ready to be added.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub path: String,
    pub pin: Option<String>,
    /// The SNMP community, when it is not `public`.
    pub community: Option<String>,
    /// It answered SNMP.
    pub snmp: bool,
    pub profile: Profile,
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Connecting,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

/// A printer from one mDNS answer: `_ipp._tcp` preferred, `_ipps._tcp`
/// when it offers only that.
fn pick(from: IpAddr, a: &MdnsAnswer) -> Option<(String, Found)> {
    let (i, tls) = match a.first(IPP) {
        Some(i) => (i, false),
        None => (a.first(IPPS)?, true),
    };
    let ip = a.ipv4(from)?;
    let host = format!("{ip}:{}", i.port.unwrap_or(client::PORT));
    let txt = |k: &str| {
        i.txt
            .get(k)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let found = Found {
        host: host.clone(),
        path: txt("rp").unwrap_or_else(|| "ipp/print".into()),
        tls,
        title: txt("ty").unwrap_or_else(|| i.name.clone()),
        uuid: txt("uuid"),
    };
    Some((host, found))
}

/// Finds printers with one mDNS question. A printer that answers for both
/// services in two answers is listed once, over plain IPP.
pub async fn search(wait: Duration) -> Vec<Found> {
    let found = mdns::discover(&[IPP, IPPS], wait, pick)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        });
    let mut by_ip: BTreeMap<String, Found> = BTreeMap::new();
    for f in found {
        let ip = f
            .host
            .rsplit_once(':')
            .map_or(f.host.clone(), |(h, _)| h.to_owned());
        match by_ip.get(&ip) {
            Some(had) if !had.tls => {}
            _ => {
                by_ip.insert(ip, f);
            }
        }
    }
    by_ip.into_values().collect()
}

/// Reads a printer as it will be read later: over plain IPP, or over IPPS
/// with its certificate recorded.
async fn try_one(host: &str, path: &str, tls: bool) -> io::Result<(Option<String>, crate::ipp::Answer)> {
    let slot = Arc::new(Mutex::new(None));
    let t = Target {
        host: host.to_owned(),
        path: path.to_owned(),
        tls: tls.then(|| Trust::Learn(slot.clone())),
    };
    let a = client::attributes(&t, 1).await?;
    let pin = if tls {
        Some(
            slot.lock()
                .ok()
                .and_then(|s| s.clone())
                .ok_or_else(|| io::Error::other("the printer showed no certificate"))?,
        )
    } else {
        None
    };
    Ok((pin, a))
}

/// Tries the printer at `host` over plain IPP and then over IPPS, at the
/// path given or at the usual ones; then over SNMP, which it may not
/// answer.
pub async fn probe(
    host: String,
    path: Option<String>,
    tls_first: bool,
    community: Option<String>,
    snmp: mib::Options,
) -> Result<Probed, String> {
    let mut p = probe_ipp(host, path, tls_first).await?;
    let t = mib::Target::new(&p.host, community.as_deref(), snmp);
    match mib::read(&t, None).await {
        Ok((_, a)) => {
            (p.profile.pages, p.profile.units) = mib::describe(&p.profile.supplies, &a);
            p.snmp = true;
        }
        Err(e) => tracing::debug!("{} over SNMP: {e}", p.host),
    }
    p.community = community;
    Ok(p)
}

async fn probe_ipp(host: String, path: Option<String>, tls_first: bool) -> Result<Probed, String> {
    let paths: Vec<String> = match &path {
        Some(p) => vec![p.trim_start_matches('/').to_owned()],
        None => PATHS.iter().map(|p| (*p).to_owned()).collect(),
    };
    let order = if tls_first { [true, false] } else { [false, true] };
    let mut last: Option<io::Error> = None;
    for tls in order {
        for p in &paths {
            match try_one(&host, p, tls).await {
                Ok((pin, a)) => {
                    return Ok(Probed {
                        host,
                        path: p.clone(),
                        pin,
                        community: None,
                        snmp: false,
                        profile: Profile::build(&a),
                    });
                }
                // Another path may be the printer's.
                Err(e) if e.kind() == io::ErrorKind::NotFound => last = Some(e),
                Err(e) => {
                    last = Some(e);
                    break;
                }
            }
        }
    }
    let why = last.map_or_else(|| "it did not answer".to_owned(), |e| e.to_string());
    Err(format!("No printer answered IPP at {host}: {why}."))
}

fn failed(text: String) -> Step {
    Step::error("The printer was not added", Some(text))
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The printer's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or host name, as its own screen, its web page or your router shows it.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.30, with :port when it is not 631"
                },
                "path": {
                    "type": "string", "title": "Path", "maxLength": MAX_PATH,
                    "description": "Only when the printer's IPP is not at ipp/print, such as printers/office for a print server"
                },
                "community": {
                    "type": "string", "title": "SNMP community", "maxLength": MAX_COMMUNITY,
                    "description": "For its page count and its drum over SNMP; public when left empty"
                }
            }
        }),
    )
}

fn picked(input: &Map<String, Value>) -> Option<String> {
    for k in ["choice", "id", "value"] {
        if let Some(s) = input.get(k).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    None
}

fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max && !a.contains(char::is_whitespace))
        .map(str::to_owned)
}

impl Module {
    pub(crate) fn event(&mut self, e: Event) {
        let (flow, state, step) = match e {
            Event::Found { flow, printers } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = self.pick_step(&printers, None);
                (flow, FlowState::Pick(printers), step)
            }
            Event::Probed { flow, result } => {
                let step = match *result {
                    Ok(p) => self.add(p),
                    Err(why) => failed(why),
                };
                (flow, FlowState::Ended(Box::new(step.clone())), step)
            }
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// Adds a printer, or gives one already here its new address.
    fn add(&mut self, p: Probed) -> Step {
        let name = p
            .profile
            .name
            .clone()
            .or_else(|| (!p.profile.make_and_model.is_empty()).then(|| p.profile.make_and_model.clone()))
            .unwrap_or_else(|| format!("The printer at {}", p.host));
        // A printer is the same one by its UUID; without one, by its
        // address and path.
        let by_uuid = api::device_id(&p.profile.uuid);
        let at = match &by_uuid {
            Some(id) => self.store.devices.iter().position(|d| &d.id == id),
            None => self
                .store
                .devices
                .iter()
                .position(|d| d.profile.uuid.is_empty() && d.host == p.host && d.path == p.path),
        };
        let id = match (at, by_uuid) {
            (Some(i), _) => self.store.devices[i].id.clone(),
            (None, Some(id)) => id,
            (None, None) => format!("printer_{}", homesm_base::ids::random(12)),
        };
        if let Some(i) = at {
            let s = &mut self.store.devices[i];
            s.host = p.host.clone();
            s.path = p.path.clone();
            s.pin = p.pin.clone();
            s.community = p.community.clone();
            s.profile = p.profile;
            self.save();
            if let Some(h) = self.devices.get(&id) {
                let _ = h.tx.try_send(ToDevice::Target {
                    host: p.host.clone(),
                    path: p.path,
                    pin: p.pin,
                    community: p.community,
                });
            }
            return Step::done(
                format!("{name} is already here"),
                Some(format!("Its address is {} now.", p.host)),
            );
        }
        if self.devices.len() >= MAX_DEVICES {
            return failed(format!("This module serves at most {MAX_DEVICES} printers."));
        }
        let how = if p.pin.is_some() { "IPP over TLS" } else { "IPP" };
        let how = if p.snmp {
            format!("{how} and SNMP")
        } else {
            how.to_owned()
        };
        let what = if p.profile.pages {
            "its state, supplies and page count are"
        } else {
            "its state and supplies are"
        };
        let s = Stored {
            id: id.clone(),
            host: p.host.clone(),
            path: p.path,
            pin: p.pin,
            community: p.community,
            profile: p.profile,
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn(&s);
        tracing::info!("added {id} at {}", s.host);
        Step::done(
            format!("Added {name}"),
            Some(format!(
                "Reached at {} over {how}; {what} read every {} seconds.",
                s.host,
                INTERVAL.as_secs()
            )),
        )
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let mut notes = vec![f.host.clone()];
                if f.tls {
                    notes.push("over TLS".into());
                }
                let added = f
                    .uuid
                    .as_deref()
                    .and_then(api::device_id)
                    .is_some_and(|id| self.devices.contains_key(&id));
                if added {
                    notes.push("already added".into());
                }
                Choice::new(format!("p{i}"), f.title.clone()).text(notes.join(", "))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a printer that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No printer answered on this network.".to_owned(),
                1 => "One printer answered.".to_owned(),
                n => format!("{n} printers answered."),
            })
        });
        Step::choice("Which printer?", text, choices)
    }

    fn open(&mut self, state: FlowState) -> String {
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

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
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
                Step::error("The list of printers cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let printers = search(wait).await;
            let _ = tx.send(Event::Found { flow, printers }).await;
        });
        Ok(SetupStep::new(
            flow_id,
            Step::progress(
                "Looking for printers",
                Some("Asking the network for a few seconds.".into()),
                0.0,
            ),
        ))
    }

    fn connect(
        &mut self,
        flow_id: &str,
        host: String,
        path: Option<String>,
        tls: bool,
        community: Option<String>,
    ) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let step = Step::progress("Connecting", Some(format!("Asking the printer at {host}.")), 0.0);
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let snmp = self.snmp;
        tokio::spawn(async move {
            let result = Box::new(probe(host, path, tls, community, snmp).await);
            let _ = tx.send(Event::Probed { flow, result }).await;
        });
        step
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let step = match flow.state.clone() {
            FlowState::Searching => {
                Step::progress("Looking for printers", Some("Still looking.".into()), 0.0)
            }
            FlowState::Connecting => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Ended(step) => *step,
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match c
                    .strip_prefix('p')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                {
                    Some(f) => self.connect(&flow_id, f.host.clone(), Some(f.path.clone()), f.tls, None),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => match field(&p.input, "address", MAX_ADDRESS) {
                None => address_step(Some("An address such as 192.168.1.30 is needed.".into())),
                Some(host) => {
                    let path = field(&p.input, "path", MAX_PATH);
                    let community = field(&p.input, "community", MAX_COMMUNITY);
                    self.connect(&flow_id, host, path, false, community)
                }
            },
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printers_are_found_by_both_services() {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 30));
        let p = mdns::build::answer(
            IPP,
            "HP OfficeJet Pro 9010 series [8A1B2C]",
            631,
            &[
                "rp=ipp/print",
                "ty=HP OfficeJet Pro 9010 series",
                "UUID=4509a320-7ab2-4c5c-8f8a-6c2b8e7d1f30",
            ],
            [192, 168, 1, 30],
        );
        let a = mdns::parse(&p, &[IPP, IPPS]).unwrap();
        let (_, f) = pick(from, &a).unwrap();
        assert_eq!(f.host, "192.168.1.30:631");
        assert_eq!(f.path, "ipp/print");
        assert!(!f.tls);
        assert_eq!(f.title, "HP OfficeJet Pro 9010 series");
        assert_eq!(f.uuid.as_deref(), Some("4509a320-7ab2-4c5c-8f8a-6c2b8e7d1f30"));
        let p = mdns::build::answer(IPPS, "Brother HL-L2350DW", 631, &[], [192, 168, 1, 31]);
        let a = mdns::parse(&p, &[IPP, IPPS]).unwrap();
        let (_, f) = pick(from, &a).unwrap();
        assert!(f.tls);
        assert_eq!(f.path, "ipp/print");
        assert_eq!(f.title, "Brother HL-L2350DW");
    }
}
