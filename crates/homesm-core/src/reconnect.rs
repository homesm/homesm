//! Bringing back a device that does not answer, the same way for every kind
//! of device: its module's set-up conversation with the purpose
//! `reconnect`, started for the device (docs/contracts/api.md,
//! "Reconnecting a device"; module protocol, "Reconnecting a device").
//!
//! - [`start`]: `POST /devices/{id}/reconnect` finds the conversation that
//!   applies to the device and starts it with the device's id within its
//!   module; the person needs `configure` for the device, for it and for
//!   every step of the conversation ([`device_of`]).
//! - [`step`]: each step of such a conversation, as the person's answer
//!   or as the module sends it, is looked at; the `done` step that names
//!   the device itself, which did not answer when it started, is recorded
//!   as `reconnected`.

use std::collections::VecDeque;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::post;
use homesm_base::{Cause, CauseBy};
use homesm_protocol::{self as proto, method};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, R, St, ok, visible_device};
use crate::core::{Core, lock};
use crate::model::Right;

/// Reconnect conversations the core follows at most: as many as it keeps
/// set-up conversations; the oldest is dropped beyond it.
pub const MAX: usize = crate::host::FLOWS;

/// Ways of connecting over a radio: a module that connects one of them
/// alone has networks of that kind, named or not.
const RADIO: [&str; 5] = ["zigbee", "bluetooth", "thread", "matter", "zwave"];

/// The modules whose devices are the core's own, with no hardware to bring
/// back.
const OWN: [&str; 5] = [
    crate::helpers::MODULE,
    crate::lists::MODULE,
    crate::machine::MODULE,
    crate::radar::MODULE,
    crate::energy::device::MODULE,
];

/// A reconnect conversation in progress.
#[derive(Debug, Clone)]
pub struct Rec {
    pub flow: String,
    /// The device it brings back, by its id in the home.
    pub device: String,
    /// The person who started it, the cause of what it records.
    pub person: String,
    /// Whether the device did not answer when it started: only then is
    /// its answering at the end its being reconnected.
    pub was_down: bool,
    /// Whether its end was taken already.
    pub ended: bool,
}

/// The reconnect conversations in progress, newest last, at most [`MAX`].
#[derive(Debug, Default)]
pub struct Recs(std::sync::Mutex<VecDeque<Rec>>);

impl Recs {
    fn add(&self, rec: Rec) {
        let mut r = lock(&self.0);
        r.retain(|x| x.flow != rec.flow);
        if r.len() >= MAX {
            r.pop_front();
        }
        r.push_back(rec);
    }
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/devices/{id}/reconnect", post(start))
}

/// The device a set-up conversation brings back, when it is a reconnect
/// conversation.
pub fn device_of(core: &Core, flow: &str) -> Option<String> {
    lock(&core.host.reconnects.0)
        .iter()
        .find(|r| r.flow == flow)
        .map(|r| r.device.clone())
}

/// The id of the module's reconnect conversation that applies to a device on
/// `network`: one whose networks hold it, or that names none.
pub fn flow_for(flows: &[proto::SetupFlow], network: Option<&str>) -> Option<String> {
    flows
        .iter()
        .filter(|f| f.purpose.as_deref() == Some(proto::purpose::RECONNECT))
        .find(|f| f.networks.is_empty() || network.is_some_and(|n| f.networks.iter().any(|x| x == n)))
        .map(|f| f.id.clone())
}

/// The network a device is on: the one it names, or its module's only
/// network devices are on (module protocol, "Devices, parts,
/// capabilities").
fn network_of(core: &Core, module: &str, named: Option<String>) -> Option<String> {
    named.or_else(|| {
        let mods = lock(&core.host.mods);
        let m = mods.get(module)?;
        let radio = m.connects.len() == 1 && RADIO.contains(&m.connects[0].as_str());
        let mut on = m.networks.iter().filter(|n| n.kind.is_some() || radio);
        match (on.next(), on.next()) {
            (Some(n), None) => Some(n.id.clone()),
            _ => None,
        }
    })
}

async fn start(State(core): St, Auth(p): Auth, headers: HeaderMap, Path(id): Path<String>) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    let (module, mdev, network, was_down) = {
        let m = lock(&core.model);
        let d = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
        if d.waiting.is_some() {
            return Err(ApiError::invalid(
                "",
                "this device waits for its hardware: pair it again or put a new one in its place",
            ));
        }
        let down = d.info.availability != proto::Availability::Online || d.info.left_at.is_some();
        (
            d.module.clone(),
            d.module_device.clone(),
            d.info.network.clone(),
            down,
        )
    };
    if OWN.contains(&module.as_str()) {
        return Err(ApiError::invalid(
            "",
            "a device of the core's own has no hardware to reconnect",
        ));
    }
    if module == crate::homes::MODULE {
        return Err(ApiError::invalid(
            "",
            "a device of another home is reconnected there",
        ));
    }
    if !core.host.is_running(&module) {
        return Err(ApiError::module(proto::RpcError::new(
            proto::code::NOT_READY,
            format!("the module {module} does not run"),
        )));
    }
    let network = network_of(&core, &module, network);
    let flow = lock(&core.host.mods)
        .get(&module)
        .and_then(|m| flow_for(&m.setup, network.as_deref()))
        .ok_or_else(|| ApiError::unsupported("its module offers no way to reconnect it"))?;
    let mut params = json!({ "flow": flow, "device": mdev });
    if let Some(l) = crate::api::language(&core, &p, &headers) {
        params["language"] = json!(l);
    }
    let answer = core
        .host
        .setup_call(&module, method::SETUP_START, params)
        .await
        .map_err(|e| match e.code {
            // A device its module no longer knows: nothing to reconnect there.
            proto::code::UNKNOWN_DEVICE => ApiError::unsupported("its module no longer knows it"),
            _ => ApiError::module(e),
        })?;
    if let Some(f) = answer.get("flow_id").and_then(Json::as_str) {
        core.host.remember_flow(f, &module, Some(&p.person));
        core.host.reconnects.add(Rec {
            flow: f.to_owned(),
            device: id,
            person: p.person.clone(),
            was_down,
            ended: false,
        });
        step(&core, &answer);
        // A step the module sent before this answer was taken in.
        let pushed = lock(&core.host.flow_steps).get(f).cloned();
        if let Some(s) = pushed {
            step(&core, &s);
        }
    }
    ok(answer)
}

/// Looks at a step of a set-up conversation (`{flow_id, step}`): the end of
/// a reconnect conversation that names the device it brings back is the
/// device being back, recorded once in the activity log.
pub fn step(core: &Core, answer: &Json) {
    if answer["step"]["kind"] != "done" {
        return;
    }
    let Some(flow) = answer["flow_id"].as_str() else {
        return;
    };
    let rec = {
        let mut r = lock(&core.host.reconnects.0);
        let Some(rec) = r.iter_mut().find(|x| x.flow == flow && !x.ended) else {
            return;
        };
        rec.ended = true;
        rec.clone()
    };
    let Some(answered) = answer["step"]["device"].as_str() else {
        return;
    };
    let mdev = lock(&core.model)
        .devices
        .get(&rec.device)
        .map(|d| d.module_device.clone());
    if mdev.as_deref() != Some(answered) {
        tracing::info!(
            "reconnecting {}: another device answered ({answered})",
            rec.device
        );
        return;
    }
    if !rec.was_down {
        return;
    }
    core.activity(
        "reconnected",
        Some(&rec.device),
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&Cause {
            by: CauseBy::Person,
            id: Some(rec.person),
            parent: None,
        }),
        Some("reconnected".into()),
    );
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_conversation_for_a_device_is_found_by_its_network() {
        let flows = vec![
            proto::SetupFlow::new("add", "Add").purpose(proto::purpose::ADD),
            proto::SetupFlow::new("zb", "Zigbee")
                .purpose(proto::purpose::RECONNECT)
                .networks(&["n1"]),
            proto::SetupFlow::new("other", "Other"),
        ];
        assert_eq!(flow_for(&flows, Some("n1")).as_deref(), Some("zb"));
        assert_eq!(flow_for(&flows, Some("n2")), None);
        assert_eq!(flow_for(&flows, None), None);
        let all = vec![proto::SetupFlow::new("any", "Any").purpose(proto::purpose::RECONNECT)];
        assert_eq!(flow_for(&all, None).as_deref(), Some("any"));
        assert_eq!(flow_for(&all, Some("n2")).as_deref(), Some("any"));
    }
}
