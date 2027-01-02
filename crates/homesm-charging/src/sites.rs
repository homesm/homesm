//! The evccs added: a task each (`site.rs`), their devices' commands and
//! removal, and the conversation that adds one by its address.

use std::time::Duration;

use homesm_modkit::Reply;
use homesm_modkit::local::{self, Target};
use homesm_protocol::{CommandParams, Network, NetworkState, RpcError, SetupStep, Step, code};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::evcc::{self, State};
use crate::site::{self, FromSite, Site, ToSite};
use crate::{Module, setup, store};

/// evccs added, at most.
pub const MAX_SITES: usize = 4;
/// Messages queued for one evcc's task, at most.
const SITE_QUEUE: usize = 16;

pub struct SiteHandle {
    pub tx: mpsc::Sender<ToSite>,
    pub task: JoinHandle<()>,
}

/// What asking an address for evcc's state gave.
pub struct Probed {
    pub flow: String,
    pub host: String,
    pub port: u16,
    pub result: Result<State, String>,
    pub reply: Reply<SetupStep>,
}

pub fn address_step(text: Option<String>) -> Step {
    Step::form(
        "evcc's address",
        Some(text.unwrap_or_else(|| {
            "The address of the machine evcc runs on, with its port when it is not 7070.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": 259,
                    "description": "Such as 192.168.1.20 or evcc.local:7070"
                }
            }
        }),
    )
}

/// The site's meters and batteries in words: "the grid meter, 1 solar
/// meter, 1 home battery and the home's use".
pub fn site_words(p: &store::SiteProfile) -> Option<String> {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let words: Vec<String> = p
        .grid
        .as_ref()
        .map(|_| "the grid meter".to_owned())
        .into_iter()
        .chain(count(p.pv.len(), "solar meter", "solar meters"))
        .chain(count(p.battery.len(), "home battery", "home batteries"))
        .chain(p.home.as_ref().map(|_| "the home's use".to_owned()))
        .collect();
    match words.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

impl Module {
    pub(crate) fn start_sites(&mut self) {
        for e in self.store.evcc.clone() {
            self.spawn_site(e);
        }
    }

    fn spawn_site(&mut self, e: store::Evcc) {
        let (tx, rx) = mpsc::channel(SITE_QUEUE);
        let id = e.id.clone();
        let site = Site::new(e, self.notifier.clone(), self.site_tx.clone());
        let task = tokio::spawn(site.run(rx));
        self.sites.insert(id, SiteHandle { tx, task });
    }

    pub(crate) async fn stop_sites(&mut self) {
        for h in self.sites.values() {
            let _ = h.tx.try_send(ToSite::Stop);
        }
        for (_, h) in std::mem::take(&mut self.sites) {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
    }

    pub(crate) fn site_networks(&self) -> Vec<Network> {
        self.store
            .evcc
            .iter()
            .map(|e| {
                let (state, detail) = self
                    .site_health
                    .get(&e.id)
                    .cloned()
                    .unwrap_or((NetworkState::Starting, None));
                let title = if e.title.is_empty() {
                    format!("evcc at {}", Target::plain(e.host.clone(), e.port).authority())
                } else {
                    format!("evcc, {}", e.title)
                };
                Network::new(format!("evcc_{}", e.id), state)
                    .title(title)
                    .detail(detail)
            })
            .collect()
    }

    pub(crate) fn on_site(&mut self, m: FromSite) {
        match m {
            FromSite::Profile { site, mut profile } => {
                if let Some(e) = self.store.evcc.iter_mut().find(|e| e.id == site) {
                    for r in &e.removed {
                        if !profile.removed.contains(r) {
                            profile.removed.push(r.clone());
                        }
                    }
                    *e = *profile;
                    self.save();
                    self.health();
                }
            }
            FromSite::Health { site, state, detail } => {
                if self.site_health.get(&site) != Some(&(state, detail.clone())) {
                    self.site_health.insert(site, (state, detail));
                    self.health();
                }
            }
        }
    }

    pub(crate) fn site_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let Some(h) = site::site_of(&p.device).and_then(|s| self.sites.get(s)) else {
            let _ = reply.send(Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            )));
            return;
        };
        if let Err(e) = h.tx.try_send(ToSite::Command { params: p, reply })
            && let ToSite::Command { reply, .. } = e.into_inner()
        {
            let _ = reply.send(Err(RpcError::new(code::BUSY, "evcc is busy")));
        }
    }

    /// Removes one of an evcc's devices; the evcc goes too once none of its
    /// devices is left.
    pub(crate) fn remove_site_device(&mut self, device: &str) -> Result<(), RpcError> {
        let unknown = || RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}"));
        let site_id = site::site_of(device).ok_or_else(unknown)?.to_owned();
        let e = self
            .store
            .evcc
            .iter_mut()
            .find(|e| e.id == site_id)
            .ok_or_else(unknown)?;
        let ids: Vec<String> = (0..e.loadpoints.len())
            .map(|i| site::loadpoint_id(&site_id, i))
            .chain(e.vehicles.iter().map(|v| v.id.clone()))
            .chain(site::site_ids(&site_id, &e.site))
            .collect();
        if !ids.iter().any(|i| i == device) || e.removed.iter().any(|r| r == device) {
            return Err(unknown());
        }
        e.removed.push(device.to_owned());
        let all_gone = ids.iter().all(|i| e.removed.contains(i));
        if let Some(h) = self.sites.get(&site_id) {
            let _ = h.tx.try_send(ToSite::Forget(device.to_owned()));
        }
        self.notifier.removed(device);
        if all_gone {
            if let Some(h) = self.sites.remove(&site_id) {
                let _ = h.tx.try_send(ToSite::Stop);
            }
            self.store.evcc.retain(|e| e.id != site_id);
            self.site_health.remove(&site_id);
            tracing::info!("removed evcc {site_id}: none of its devices is left");
        }
        self.save();
        self.health();
        Ok(())
    }

    /// Reads the address a person gave; asks it for evcc's state.
    pub(crate) fn evcc_address(&mut self, flow: &str, input: &Map<String, Value>, reply: Reply<SetupStep>) {
        let parsed = input
            .get("address")
            .and_then(Value::as_str)
            .and_then(|a| local::parse_host(a, evcc::DEFAULT_PORT));
        let Some((host, port)) = parsed else {
            let step = address_step(Some("An address such as 192.168.1.20 is needed.".into()));
            let _ = reply.send(Ok(SetupStep::new(flow, step)));
            return;
        };
        self.set_state(flow, setup::State::EvccProbing);
        let tx = self.probe_tx.clone();
        let flow = flow.to_owned();
        tokio::spawn(async move {
            let target = Target::plain(host.clone(), port);
            let result = site::read_state(&target)
                .await
                .map_err(|e| format!("No evcc answered at {}: {e}.", target.authority()));
            let _ = tx
                .send(Probed {
                    flow,
                    host,
                    port,
                    result,
                    reply,
                })
                .await;
        });
    }

    pub(crate) fn on_probed(&mut self, p: Probed) {
        let step = match p.result {
            Ok(state) => {
                self.flows.remove(&p.flow);
                self.add_site(p.host, p.port, &state)
            }
            Err(e) => {
                self.set_state(&p.flow, setup::State::EvccAddress);
                address_step(Some(e))
            }
        };
        let _ = p.reply.send(Ok(SetupStep::new(p.flow, step)));
    }

    fn add_site(&mut self, host: String, port: u16, state: &State) -> Step {
        let at = Target::plain(host.clone(), port).authority();
        if self.store.evcc.iter().any(|e| e.host == host && e.port == port) {
            return Step::done(
                "evcc is here already",
                Some(format!("evcc at {at} is added already.")),
            );
        }
        if self.store.evcc.len() >= MAX_SITES {
            return Step::error(
                "No more evccs",
                Some(format!("This module serves at most {MAX_SITES} evccs.")),
            );
        }
        let mut id = homesm_base::ids::random(6);
        while self.store.evcc.iter().any(|e| e.id == id) {
            id = homesm_base::ids::random(6);
        }
        let e = store::Evcc {
            id: id.clone(),
            host,
            port,
            title: state.title.clone(),
            version: state.version.clone(),
            loadpoints: state
                .loadpoints
                .iter()
                .map(|lp| store::Loadpoint {
                    title: lp["title"].as_str().unwrap_or_default().to_owned(),
                })
                .collect(),
            vehicles: Vec::new(),
            site: site::site_profile(&state.site_values(), &store::SiteProfile::default()),
            removed: Vec::new(),
        };
        let site = site_words(&e.site).map(|w| format!("; {w}")).unwrap_or_default();
        self.store.evcc.push(e.clone());
        self.save();
        self.spawn_site(e);
        self.health();
        tracing::info!("added evcc {id} at {at}");
        let name = if state.title.is_empty() {
            "evcc".to_owned()
        } else {
            format!("evcc “{}”", state.title)
        };
        Step::done(
            format!("Added {name}"),
            Some(format!(
                "{} loadpoints and {} vehicles at {at}{site}.",
                state.loadpoints.len(),
                state.vehicles.len()
            )),
        )
    }
}
