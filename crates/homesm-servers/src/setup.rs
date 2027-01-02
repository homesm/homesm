//! The set-up conversations, one per kind of server:
//!
//! - `synology`: a form for the NAS's address and an account, then a first
//!   read;
//! - `nut`: a search of the network for `_nut._tcp`, a list of the servers
//!   that answered with "Enter an address", a form for an address (and an
//!   account where the server asks for one), then a first read of each UPS
//!   it serves, all of which are added;
//! - `adguard`: a form for AdGuard Home's address and its account, then a
//!   first read.
//!
//! Each ends with what was added or with what went wrong, in plain words.

use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::local::parse_host;
use homesm_modkit::mdns::{self, Answer as MdnsAnswer};
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::store::{Kind, Login, Server, Ups};
use crate::util::{device_id, field, new_id, picked, secret};
use crate::{MAX_SERVERS, Module, adguard, nut, synology};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 260;
const MAX_USER: usize = 64;
const MAX_PASSWORD: usize = 128;
const NUT_SERVICE: &str = "_nut._tcp.local";

/// A NUT server that answered the search.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub host: String,
    pub port: u16,
    pub title: String,
}

pub enum Probe {
    Synology(Result<synology::Probed, String>, Login),
    Nut(Result<nut::Probed, nut::Failure>, Option<Login>, (String, u16)),
    Adguard(Result<adguard::Probed, String>, Option<Login>),
}

pub enum Event {
    Found { flow: String, servers: Vec<Found> },
    Probed { flow: String, probe: Box<Probe> },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    /// The form, with an address to show in it.
    Form(Option<String>),
    Connecting,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    kind: Kind,
    state: FlowState,
}

fn nut_found(from: IpAddr, a: &MdnsAnswer) -> Option<(String, Found)> {
    let i = a.first(NUT_SERVICE)?;
    let ip = a.ipv4(from)?;
    let port = i.port.unwrap_or(nut::PORT);
    let f = Found {
        host: ip.to_string(),
        port,
        title: i.name.clone(),
    };
    Some((format!("{ip}:{port}"), f))
}

/// Finds NUT servers with one mDNS question.
pub async fn search(wait: Duration) -> Vec<Found> {
    mdns::discover(&[NUT_SERVICE], wait, nut_found)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        })
}

fn failed(kind: Kind, text: String) -> Step {
    let title = match kind {
        Kind::Synology => "The NAS was not added",
        Kind::Nut => "The UPS was not added",
        Kind::Adguard => "AdGuard Home was not added",
    };
    Step::error(title, Some(text))
}

fn form(kind: Kind, text: Option<String>, address: Option<&str>) -> Step {
    let mut address_field = json!({
        "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
    });
    let user = json!({ "type": "string", "title": "User name", "maxLength": MAX_USER });
    let password =
        json!({ "type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD });
    let (title, about, hint, required): (&str, &str, &str, Vec<&str>) = match kind {
        Kind::Synology => (
            "The NAS and an account",
            "Its address, and an account of the NAS for HomeSM without 2-step verification: in the administrators group to restart and shut it down, or a plain one to read it only.",
            "Such as 192.168.1.20 or nas.local; :5000 for plain HTTP, else HTTPS at 5001",
            vec!["address", "user", "password"],
        ),
        Kind::Nut => (
            "The NUT server",
            "The address of the machine that runs Network UPS Tools (upsd). A user and password of its upsd.users only where it asks for one.",
            "Such as 192.168.1.5, with :port when it is not 3493",
            vec!["address"],
        ),
        Kind::Adguard => (
            "AdGuard Home and its account",
            "The address of AdGuard Home's web interface, and the user name and password it asks for there.",
            "Such as 192.168.1.2:3000; https:// in front when it answers over HTTPS",
            vec!["address"],
        ),
    };
    if let Some(o) = address_field.as_object_mut() {
        o.insert("description".into(), Value::String(hint.into()));
        if let Some(a) = address {
            o.insert("default".into(), Value::String(a.into()));
        }
    }
    Step::form(
        title,
        Some(text.unwrap_or_else(|| about.into())),
        json!({
            "type": "object",
            "required": required,
            "order": ["address", "user", "password"],
            "properties": { "address": address_field, "user": user, "password": password }
        }),
    )
}

/// Where a server answers, from what the person typed: host, port, TLS.
pub fn address(kind: Kind, typed: &str) -> Option<(String, u16, bool)> {
    let t = typed.trim();
    let lower = t.to_ascii_lowercase();
    let scheme = if lower.starts_with("https://") {
        Some(true)
    } else if lower.starts_with("http://") {
        Some(false)
    } else {
        None
    };
    match kind {
        Kind::Synology => {
            let default = if scheme == Some(false) {
                synology::PORT_PLAIN
            } else {
                synology::PORT_TLS
            };
            let (host, port) = parse_host(t, default)?;
            let tls = scheme.unwrap_or(port != synology::PORT_PLAIN);
            Some((host, port, tls))
        }
        Kind::Adguard => {
            let default = if scheme == Some(true) {
                adguard::PORT_TLS
            } else {
                adguard::PORT_PLAIN
            };
            let (host, port) = parse_host(t, default)?;
            let tls = scheme.unwrap_or(port == adguard::PORT_TLS);
            Some((host, port, tls))
        }
        Kind::Nut => {
            if scheme.is_some() {
                return None;
            }
            let (host, port) = parse_host(t, nut::PORT)?;
            Some((host, port, false))
        }
    }
}

fn login(input: &Map<String, Value>) -> Option<Login> {
    let user = field(input, "user", MAX_USER)?;
    Some(Login {
        user,
        password: secret(input, "password", MAX_PASSWORD).unwrap_or_default(),
    })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl Module {
    pub(crate) fn event(&mut self, e: Event) {
        let (flow, state, step) = match e {
            Event::Found { flow, servers } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = self.pick_step(&servers, None);
                (flow, FlowState::Pick(servers), step)
            }
            Event::Probed { flow, probe } => {
                let (state, step) = self.added(*probe);
                (flow, state, step)
            }
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// What a first read brought: the servers added, or what went wrong.
    fn added(&mut self, probe: Probe) -> (FlowState, Step) {
        let step = match probe {
            Probe::Synology(Ok(p), login) => self.add_nas(p, login),
            Probe::Synology(Err(why), _) => failed(Kind::Synology, why),
            Probe::Adguard(Ok(p), login) => self.add_adguard(p, login),
            Probe::Adguard(Err(why), _) => failed(Kind::Adguard, why),
            Probe::Nut(Ok(p), login, _) => self.add_nut(p, login),
            Probe::Nut(Err(e), login, (host, port)) if e.refused() && login.is_none() => {
                let text = format!("{} Enter one below.", nut::refused_words(&e));
                let at = homesm_modkit::local::Target::plain(host, port).authority();
                return (
                    FlowState::Form(Some(at.clone())),
                    form(Kind::Nut, Some(text), Some(&at)),
                );
            }
            Probe::Nut(Err(e), _, (host, port)) => {
                let at = homesm_modkit::local::Target::plain(host, port).authority();
                let why = match &e {
                    nut::Failure::Io(io) => format!("Nothing answered NUT at {at} ({io})."),
                    e if e.refused() => nut::refused_words(e),
                    other => format!("The server at {at} did not answer as NUT does: {other}."),
                };
                failed(Kind::Nut, why)
            }
        };
        (FlowState::Ended(Box::new(step.clone())), step)
    }

    fn room_for(&self, kind: Kind) -> Option<Step> {
        (self.store.servers.len() >= MAX_SERVERS).then(|| {
            failed(
                kind,
                format!("This module serves at most {MAX_SERVERS} servers; remove one first."),
            )
        })
    }

    fn keep_login(&mut self, id: &str, login: Option<Login>) {
        match login {
            Some(l) => {
                self.secrets.logins.insert(id.to_owned(), l);
            }
            None => {
                self.secrets.logins.remove(id);
            }
        }
        self.save_secrets();
    }

    /// Starts a server's task again with what is kept of it now.
    fn restart(&mut self, id: &str) {
        self.stop(id);
        self.problems.remove(id);
        if let Some(s) = self.store.servers.iter().find(|s| s.id == id).cloned() {
            self.spawn(&s);
        }
        self.report_health();
    }

    fn add_nas(&mut self, p: synology::Probed, login: Login) -> Step {
        let name = if p.seen.model.is_empty() {
            "The NAS".to_owned()
        } else {
            format!("Synology {}", p.seen.model)
        };
        let by_serial = device_id("nas_", &p.seen.serial);
        let at = self.store.servers.iter().position(|s| {
            s.kind == Kind::Synology
                && (Some(&s.id) == by_serial.as_ref() || (s.host == p.host && s.port == p.port))
        });
        let shown = homesm_modkit::local::Target::plain(p.host.clone(), p.port).authority();
        let how = if p.pin.is_some() { "HTTPS" } else { "HTTP" };
        let mut text = format!(
            "Reached at {shown} over {how}; its use, volumes and disks are read every {} seconds.",
            self.intervals.of(Kind::Synology).as_secs().max(1)
        );
        if p.storage_refused {
            text.push_str(
                " This account may not read the volumes and disks: an account in the administrators group reads them, and restarts and shuts down the NAS.",
            );
        }
        if let Some(i) = at {
            let s = &mut self.store.servers[i];
            s.host = p.host;
            s.port = p.port;
            s.pin = p.pin;
            s.seen = p.seen;
            let id = s.id.clone();
            self.save();
            self.keep_login(&id, Some(login));
            self.restart(&id);
            return Step::done(
                format!("{name} is already here"),
                Some(format!("{shown} is its address now.")),
            );
        }
        if let Some(full) = self.room_for(Kind::Synology) {
            return full;
        }
        let id = by_serial.unwrap_or_else(|| new_id("nas_"));
        let s = Server {
            id: id.clone(),
            kind: Kind::Synology,
            host: p.host,
            port: p.port,
            pin: p.pin,
            ups: Vec::new(),
            seen: p.seen,
        };
        self.store.servers.push(s.clone());
        self.save();
        self.keep_login(&id, Some(login));
        self.spawn(&s);
        tracing::info!("added {id} at {shown}");
        Step::done(format!("Added {name}"), Some(text))
    }

    fn add_adguard(&mut self, p: adguard::Probed, login: Option<Login>) -> Step {
        let shown = homesm_modkit::local::Target::plain(p.host.clone(), p.port).authority();
        let at = self
            .store
            .servers
            .iter()
            .position(|s| s.kind == Kind::Adguard && s.host == p.host && s.port == p.port);
        if let Some(i) = at {
            let s = &mut self.store.servers[i];
            s.pin = p.pin;
            s.seen = p.seen;
            let id = s.id.clone();
            self.save();
            self.keep_login(&id, login);
            self.restart(&id);
            return Step::done(
                "AdGuard Home is already here",
                Some(format!("Its account and certificate at {shown} are taken anew.")),
            );
        }
        if let Some(full) = self.room_for(Kind::Adguard) {
            return full;
        }
        let id = new_id("adguard_");
        let how = if p.pin.is_some() { "HTTPS" } else { "HTTP" };
        let s = Server {
            id: id.clone(),
            kind: Kind::Adguard,
            host: p.host,
            port: p.port,
            pin: p.pin,
            ups: Vec::new(),
            seen: p.seen,
        };
        self.store.servers.push(s.clone());
        self.save();
        self.keep_login(&id, login);
        self.spawn(&s);
        tracing::info!("added {id} at {shown}");
        Step::done(
            "Added AdGuard Home",
            Some(format!(
                "Reached at {shown} over {how}; its figures and switches are read every {} seconds.",
                self.intervals.of(Kind::Adguard).as_secs().max(1)
            )),
        )
    }

    fn add_nut(&mut self, p: nut::Probed, login: Option<Login>) -> Step {
        let shown = homesm_modkit::local::Target::plain(p.host.clone(), p.port).authority();
        if p.ups.is_empty() {
            return failed(Kind::Nut, format!("The NUT server at {shown} serves no UPS."));
        }
        let taken: Vec<String> = self.store.servers.iter().flat_map(Server::devices).collect();
        let at = self
            .store
            .servers
            .iter()
            .position(|s| s.kind == Kind::Nut && s.host == p.host && s.port == p.port);
        let have: Vec<String> = at
            .map(|i| self.store.servers[i].ups.iter().map(|u| u.name.clone()).collect())
            .unwrap_or_default();
        let mut new = Vec::new();
        for (name, description, vars) in p.ups {
            if have.contains(&name) || have.len() + new.len() >= nut::MAX_UPS {
                continue;
            }
            let seen = nut::seen(&vars);
            let device = device_id("ups_", &seen.serial)
                .filter(|d| !taken.contains(d) && !new.iter().any(|u: &Ups| &u.device == d))
                .unwrap_or_else(|| new_id("ups_"));
            new.push(Ups {
                name,
                device,
                description,
                seen,
            });
        }
        let names: Vec<String> = new.iter().map(|u| u.name.clone()).collect();
        let every = self.intervals.of(Kind::Nut).as_secs().max(1);
        match at {
            Some(i) => {
                let s = &mut self.store.servers[i];
                s.ups.extend(new);
                let id = s.id.clone();
                self.save();
                self.keep_login(&id, login);
                self.restart(&id);
                if names.is_empty() {
                    Step::done(
                        "These UPSes are already here",
                        Some(format!("Every UPS of {shown} is followed already.")),
                    )
                } else {
                    Step::done(
                        format!("Added {}", plural(names.len(), "UPS", "UPSes")),
                        Some(format!(
                            "{} of {shown}, read every {every} seconds.",
                            names.join(", ")
                        )),
                    )
                }
            }
            None => {
                if let Some(full) = self.room_for(Kind::Nut) {
                    return full;
                }
                let id = new_id("nut_");
                let s = Server {
                    id: id.clone(),
                    kind: Kind::Nut,
                    host: p.host,
                    port: p.port,
                    pin: None,
                    ups: new,
                    seen: Default::default(),
                };
                self.store.servers.push(s.clone());
                self.save();
                self.keep_login(&id, login);
                self.spawn(&s);
                tracing::info!("added {id} at {shown}");
                Step::done(
                    format!("Added {}", plural(names.len(), "UPS", "UPSes")),
                    Some(format!(
                        "{} of {shown}, read every {every} seconds; going on battery, the power coming back and a low battery are events for rules.",
                        names.join(", ")
                    )),
                )
            }
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let at = homesm_modkit::local::Target::plain(f.host.clone(), f.port).authority();
                let added = self
                    .store
                    .servers
                    .iter()
                    .any(|s| s.kind == Kind::Nut && s.host == f.host && s.port == f.port);
                let note = if added { format!("{at}, already added") } else { at };
                Choice::new(format!("s{i}"), f.title.clone()).text(note)
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a server that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No NUT server answered on this network.".to_owned(),
                1 => "One NUT server answered.".to_owned(),
                n => format!("{n} NUT servers answered."),
            })
        });
        Step::choice("Which NUT server?", text, choices)
    }

    fn open(&mut self, kind: Kind, state: FlowState) -> String {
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
                kind,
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
        let kind = match p.flow.as_str() {
            "synology" => Kind::Synology,
            "nut" => Kind::Nut,
            "adguard" => Kind::Adguard,
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up flow {other}: synology, nut, adguard"),
                ));
            }
        };
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of servers cannot be read", Some(why.clone())),
            ));
        }
        if kind != Kind::Nut {
            let flow_id = self.open(kind, FlowState::Form(None));
            return Ok(SetupStep::new(flow_id, form(kind, None, None)));
        }
        let flow_id = self.open(kind, FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let servers = search(wait).await;
            let _ = tx.send(Event::Found { flow, servers }).await;
        });
        Ok(SetupStep::new(
            flow_id,
            Step::progress(
                "Looking for NUT servers",
                Some("Asking the network for a few seconds.".into()),
                0.0,
            ),
        ))
    }

    fn connect(
        &mut self,
        flow_id: &str,
        kind: Kind,
        host: String,
        port: u16,
        tls: bool,
        login: Option<Login>,
    ) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let at = homesm_modkit::local::Target::plain(host.clone(), port).authority();
        let step = Step::progress("Connecting", Some(format!("Asking {at}.")), 0.0);
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        tokio::spawn(async move {
            let probe = match kind {
                Kind::Synology => {
                    let l = login.unwrap_or_default();
                    Probe::Synology(synology::probe(host, port, tls, l.clone()).await, l)
                }
                Kind::Adguard => Probe::Adguard(adguard::probe(host, port, tls, login.clone()).await, login),
                Kind::Nut => {
                    let r = nut::probe(host.clone(), port, login.clone()).await;
                    Probe::Nut(r, login, (host, port))
                }
            };
            let _ = tx
                .send(Event::Probed {
                    flow,
                    probe: Box::new(probe),
                })
                .await;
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
        let kind = flow.kind;
        let step = match flow.state.clone() {
            FlowState::Searching => {
                Step::progress("Looking for NUT servers", Some("Still looking.".into()), 0.0)
            }
            FlowState::Connecting => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Ended(step) => *step,
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Form(None));
                    form(kind, None, None)
                }
                Some(c) => match c
                    .strip_prefix('s')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                {
                    Some(f) => self.connect(&flow_id, kind, f.host.clone(), f.port, false, None),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Form(shown) => {
                let typed = field(&p.input, "address", MAX_ADDRESS);
                let login = login(&p.input);
                match typed.as_deref().and_then(|t| address(kind, t)) {
                    None => form(
                        kind,
                        Some("An address such as 192.168.1.20 is needed.".into()),
                        shown.as_deref(),
                    ),
                    Some(_)
                        if kind == Kind::Synology && login.as_ref().is_none_or(|l| l.password.is_empty()) =>
                    {
                        form(
                            kind,
                            Some("The NAS needs a user name and a password.".into()),
                            typed.as_deref(),
                        )
                    }
                    Some(_)
                        if kind == Kind::Nut
                            && login.as_ref().is_some_and(|l| {
                                l.user.len() > nut::MAX_LOGIN || l.password.len() > nut::MAX_LOGIN
                            }) =>
                    {
                        form(
                            kind,
                            Some(format!(
                                "NUT takes user names and passwords of at most {} characters.",
                                nut::MAX_LOGIN
                            )),
                            typed.as_deref(),
                        )
                    }
                    Some((host, port, tls)) => self.connect(&flow_id, kind, host, port, tls, login),
                }
            }
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn addresses_choose_their_ports_and_tls() {
        assert_eq!(
            address(Kind::Synology, "nas.local"),
            Some(("nas.local".into(), 5001, true))
        );
        assert_eq!(
            address(Kind::Synology, "192.168.1.20:5000"),
            Some(("192.168.1.20".into(), 5000, false))
        );
        assert_eq!(
            address(Kind::Synology, "http://nas.local"),
            Some(("nas.local".into(), 5000, false))
        );
        assert_eq!(
            address(Kind::Synology, "https://nas.local:8443"),
            Some(("nas.local".into(), 8443, true))
        );
        assert_eq!(
            address(Kind::Adguard, "192.168.1.2:3000"),
            Some(("192.168.1.2".into(), 3000, false))
        );
        assert_eq!(
            address(Kind::Adguard, "https://dns.home"),
            Some(("dns.home".into(), 443, true))
        );
        assert_eq!(
            address(Kind::Nut, "192.168.1.5"),
            Some(("192.168.1.5".into(), 3493, false))
        );
        assert_eq!(address(Kind::Nut, "http://x"), None);
        assert_eq!(address(Kind::Nut, "bad host"), None);
    }

    #[test]
    fn nut_servers_are_found() {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 5));
        let p = mdns::build::answer(NUT_SERVICE, "upsd on pi", 3493, &[], [192, 168, 1, 5]);
        let a = mdns::parse(&p, &[NUT_SERVICE]).unwrap();
        let (key, f) = nut_found(from, &a).unwrap();
        assert_eq!(key, "192.168.1.5:3493");
        assert_eq!(f.title, "upsd on pi");
    }
}
