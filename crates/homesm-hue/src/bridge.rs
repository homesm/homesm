//! One task per bridge. It opens the event stream, reads the bridge's
//! resources, describes the devices, and from then on turns the stream's
//! updates into readings, button events and inventory changes. Commands
//! become requests, sent one at a time, and are confirmed by the updates
//! that follow. When the stream ends it connects again after an exact
//! back-off.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_base::Cause;
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use hyper::Method;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::http::{Client, Events, Fault, REQUEST, Target};
use crate::model::{Model, Res, TYPES, Want};
use crate::store::AppKey;
use crate::tls::{self, Expect, Trust};
use crate::{checks, sse};

/// Commands waiting for the bridge's report, at most.
pub const MAX_PENDING: usize = 64;
/// Requests waiting to be sent to one bridge, at most.
pub const QUEUE: usize = 32;
/// The least time between two requests that change something: the bridge
/// takes about ten commands a second; and between two to a room or zone
/// (a group command or a scene, sent to all its lights at once), which it
/// takes about once a second.
pub const SPACING: Duration = Duration::from_millis(100);
pub const GROUP_SPACING: Duration = Duration::from_secs(1);
/// The largest answer read for one resource type, and for a command.
pub const GET_LIMIT: usize = 2 * 1024 * 1024;
pub const PUT_LIMIT: usize = 64 * 1024;
/// Pauses before connecting again, in seconds, then every 60 s.
const BACKOFF: [u64; 5] = [1, 2, 5, 10, 30];
const BACKOFF_LAST: u64 = 60;
/// The pause after the bridge refused the key or its certificate was
/// refused.
const REFUSED_WAIT: u64 = 600;
/// The longest a command's deadline is taken.
const MAX_DEADLINE_MS: u64 = 600_000;
/// The time a removal has to be answered by the bridge.
const REMOVE_WITHIN: Duration = Duration::from_secs(4);

/// The pause before attempt `n + 1` after `n` failures in a row.
pub fn backoff(failures: u32) -> u64 {
    BACKOFF
        .get(failures.saturating_sub(1) as usize)
        .copied()
        .unwrap_or(BACKOFF_LAST)
}

pub enum ToBridge {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    Remove {
        device: String,
        reply: Reply<()>,
    },
    /// The bridge was found at a new address.
    Host(String),
    Stop,
}

/// How the bridge's connection stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Connecting,
    Connected {
        host: String,
    },
    Down {
        why: String,
        retry_s: u64,
    },
    /// The key or the certificate was refused: pair the bridge again.
    Refused {
        why: String,
    },
}

pub enum FromBridge {
    Link {
        bridge: String,
        link: Link,
    },
    /// Failures in a row reached 3, and every 20 more: look for the bridge.
    Lost {
        bridge: String,
    },
}

/// Which bridge serves which device, for the module to route commands.
pub type Routes = Arc<Mutex<HashMap<String, String>>>;

pub struct Bridge {
    pub id: String,
    pub host: String,
    pub key: AppKey,
    pub pin: Option<String>,
    pub trust: Trust,
    pub notifier: Notifier,
    pub up: mpsc::Sender<FromBridge>,
    pub routes: Routes,
}

struct Pending {
    op: String,
    rid: String,
    wants: Vec<Want>,
    cause: Cause,
    deadline: Instant,
    accepted: bool,
    /// Fields the bridge reported for `rid` since the command.
    touched: BTreeSet<&'static str>,
}

#[derive(Default)]
struct State {
    model: Model,
    /// The devices as last sent to the kit.
    announced: BTreeMap<String, Device>,
    /// At most [`MAX_PENDING`].
    pending: Vec<Pending>,
}

enum Job {
    Command {
        op: String,
        path: String,
        body: Value,
        deadline: Instant,
        group: bool,
    },
    Remove {
        path: String,
        reply: Reply<()>,
    },
}

struct Done {
    op: String,
    result: Result<Value, Fault>,
}

enum Waited<T> {
    Done(T),
    Retry,
    Stop,
}

enum Exit {
    Stop,
    Retry,
    Lost(Fault),
}

/// What a connection brings: the open stream, the request connection, and
/// the resources.
struct Connected {
    events: Events,
    client: Client,
    resources: Vec<Res>,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Vec<Res>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    data: Vec<Value>,
}

async fn connect(target: Result<Target, Fault>, key: AppKey) -> Result<Connected, Fault> {
    let target = target?;
    // The stream first, so that nothing that changes while the resources
    // are read is missed: its updates wait in the connection meanwhile.
    let events = Events::open(&target, &key).await?;
    let mut client = Client::new(target, Some(key));
    let mut resources = Vec::new();
    for t in TYPES {
        let path = format!("/clip/v2/resource/{t}");
        match client
            .call_bytes(Method::GET, &path, None, GET_LIMIT, REQUEST)
            .await
        {
            Ok(bytes) => {
                let env: Envelope =
                    serde_json::from_slice(&bytes).map_err(|e| Fault::Data(format!("{t}: {e}")))?;
                resources.extend(env.data);
            }
            // A type this bridge's software does not know.
            Err(Fault::Status(400 | 404, _)) => {}
            Err(f) => return Err(f),
        }
    }
    Ok(Connected {
        events,
        client,
        resources,
    })
}

async fn send_jobs(mut client: Client, mut jobs: mpsc::Receiver<Job>, done: mpsc::Sender<Done>) {
    let mut last: Option<Instant> = None;
    let mut last_group: Option<Instant> = None;
    while let Some(job) = jobs.recv().await {
        if let Some(t) = last {
            tokio::time::sleep_until(t + SPACING).await;
        }
        match job {
            Job::Command {
                op,
                path,
                body,
                deadline,
                group,
            } => {
                if group && let Some(t) = last_group {
                    tokio::time::sleep_until((t + GROUP_SPACING).min(deadline)).await;
                }
                let now = Instant::now();
                let result = if now >= deadline {
                    Err(Fault::Late)
                } else {
                    last = Some(now);
                    if group {
                        last_group = Some(now);
                    }
                    let within = (deadline - now).min(REQUEST);
                    client
                        .call(Method::PUT, &path, Some(&body), PUT_LIMIT, within)
                        .await
                };
                if done.send(Done { op, result }).await.is_err() {
                    return;
                }
            }
            Job::Remove { path, reply } => {
                last = Some(Instant::now());
                let r = client
                    .call(Method::DELETE, &path, None, PUT_LIMIT, REMOVE_WITHIN)
                    .await;
                let _ = reply.send(
                    r.map(|_| ())
                        .map_err(|f| RpcError::new(code::INTERNAL, f.to_string())),
                );
            }
        }
    }
}

fn operation(op: &str, state: OpState, evidence: String) -> Operation {
    Operation::new(op, state).evidence(evidence)
}

impl Bridge {
    fn target(&self) -> Result<Target, Fault> {
        let tls = tls::client_config(
            &self.trust,
            Expect::Bridge {
                id: self.id.clone(),
                pin: self.pin.clone(),
            },
        )
        .map_err(|e| Fault::Certificate(e.to_string()))?;
        Ok(Target {
            host: self.host.clone(),
            name: tls::server_name(Some(&self.id), &self.host),
            tls,
        })
    }

    fn link(&self, link: Link) {
        let _ = self.up.try_send(FromBridge::Link {
            bridge: self.id.clone(),
            link,
        });
    }

    /// Runs until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToBridge>) {
        let mut st = State::default();
        let mut failures = 0u32;
        loop {
            self.link(Link::Connecting);
            let attempt = connect(self.target(), self.key.clone());
            let fault = match self.wait(&mut rx, &mut st, attempt).await {
                Waited::Stop => return,
                Waited::Retry => continue,
                Waited::Done(Err(f)) => f,
                Waited::Done(Ok(c)) => {
                    failures = 0;
                    let exit = self.live(&mut rx, &mut st, c).await;
                    self.offline(&mut st);
                    match exit {
                        Exit::Stop => return,
                        Exit::Retry => continue,
                        Exit::Lost(f) => f,
                    }
                }
            };
            failures = failures.saturating_add(1);
            let refused = matches!(fault, Fault::Key | Fault::Certificate(_));
            let wait = if refused { REFUSED_WAIT } else { backoff(failures) };
            tracing::info!("bridge {}: {fault} Next try in {wait} s.", self.id);
            if !refused && (failures == 3 || (failures > 3 && (failures - 3).is_multiple_of(20))) {
                let _ = self.up.try_send(FromBridge::Lost {
                    bridge: self.id.clone(),
                });
            }
            self.link(if refused {
                Link::Refused {
                    why: fault.to_string(),
                }
            } else {
                Link::Down {
                    why: fault.to_string(),
                    retry_s: wait,
                }
            });
            let pause = tokio::time::sleep(Duration::from_secs(wait));
            match self.wait(&mut rx, &mut st, pause).await {
                Waited::Stop => return,
                Waited::Retry | Waited::Done(()) => {}
            }
        }
    }

    /// Waits for `fut` while the bridge is not connected, answering what
    /// comes meanwhile.
    async fn wait<F: Future>(
        &mut self,
        rx: &mut mpsc::Receiver<ToBridge>,
        st: &mut State,
        fut: F,
    ) -> Waited<F::Output> {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                out = &mut fut => return Waited::Done(out),
                msg = rx.recv() => match msg {
                    None | Some(ToBridge::Stop) => return Waited::Stop,
                    Some(ToBridge::Host(h)) => {
                        if h != self.host {
                            self.host = h;
                            return Waited::Retry;
                        }
                    }
                    Some(ToBridge::Command { params, reply }) => {
                        if let Err(e) = Self::precheck(st, &params) {
                            let _ = reply.send(Err(e));
                            continue;
                        }
                        let _ = reply.send(Ok(()));
                        self.notifier.operation(
                            Operation::new(&params.op, OpState::Failed)
                                .error("the Hue Bridge cannot be reached")
                                .evidence("The Hue Bridge cannot be reached, so nothing was sent."),
                        );
                    }
                    Some(ToBridge::Remove { reply, .. }) => {
                        let _ = reply.send(Err(RpcError::new(code::NOT_READY, "the Hue Bridge cannot be reached")));
                    }
                },
            }
        }
    }

    /// The checks every command passes before anything else.
    fn precheck(st: &State, p: &CommandParams) -> Result<(), RpcError> {
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let dev = st
            .announced
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        checks::check(&dev.parts, p)
    }

    async fn live(&mut self, rx: &mut mpsc::Receiver<ToBridge>, st: &mut State, c: Connected) -> Exit {
        let Connected {
            mut events,
            client,
            resources,
        } = c;
        st.model.load(resources);
        if st.model.dropped > 0 {
            tracing::warn!(
                "bridge {}: {} resources left out (at most {})",
                self.id,
                st.model.dropped,
                crate::model::MAX_RESOURCES
            );
        }
        self.announce(st);
        let mut rids: Vec<String> = st.model.binds.keys().cloned().collect();
        rids.sort();
        for rid in &rids {
            self.send_readings(st, rid, None);
        }
        tracing::info!(
            "bridge {} connected at {}: {} devices",
            self.id,
            self.host,
            st.announced.len()
        );
        self.link(Link::Connected {
            host: self.host.clone(),
        });
        let (job_tx, job_rx) = mpsc::channel(QUEUE);
        let (done_tx, mut done_rx) = mpsc::channel(QUEUE);
        let sender = tokio::spawn(send_jobs(client, job_rx, done_tx));
        let mut reader = sse::Reader::default();
        let exit = loop {
            let next = st.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                chunk = events.next() => match chunk {
                    None => break Exit::Lost(Fault::Unreachable("it closed its event stream".into())),
                    Some(Err(f)) => break Exit::Lost(f),
                    Some(Ok(bytes)) => {
                        let mut messages = Vec::new();
                        if let Err(e) = reader.push(&bytes, &mut messages) {
                            break Exit::Lost(Fault::Data(e));
                        }
                        for m in messages {
                            self.on_message(st, &m);
                        }
                    }
                },
                msg = rx.recv() => match msg {
                    None | Some(ToBridge::Stop) => break Exit::Stop,
                    Some(ToBridge::Host(h)) => {
                        if h != self.host {
                            self.host = h;
                            break Exit::Retry;
                        }
                    }
                    Some(ToBridge::Command { params, reply }) => self.command(st, &job_tx, params, reply),
                    Some(ToBridge::Remove { device, reply }) => Self::remove(st, &job_tx, &device, reply),
                },
                Some(done) = done_rx.recv() => self.done(st, done),
                _ = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => self.expire(st),
            }
        };
        sender.abort();
        exit
    }

    /// Sends what changed in the devices' descriptions.
    fn announce(&mut self, st: &mut State) {
        for (id, d) in &st.model.devices {
            if st.announced.get(id) != Some(d) {
                self.notifier.device(d.clone());
            }
        }
        for id in st.announced.keys() {
            if !st.model.devices.contains_key(id) {
                self.notifier.removed(id);
            }
        }
        st.announced = st.model.devices.clone();
        if let Ok(mut routes) = self.routes.lock() {
            routes.retain(|_, b| *b != self.id);
            for id in st.announced.keys() {
                routes.insert(id.clone(), self.id.clone());
            }
        }
    }

    /// Every device offline, every command waiting given its outcome.
    fn offline(&mut self, st: &mut State) {
        for (id, d) in st.announced.iter_mut() {
            if d.availability != Availability::Offline {
                d.availability = Availability::Offline;
                self.notifier.availability(id, Availability::Offline);
            }
        }
        for p in st.pending.drain(..) {
            self.notifier.operation(if p.accepted {
                operation(
                    &p.op,
                    OpState::Sent,
                    "The bridge took the command, then its connection was lost before it reported.".into(),
                )
            } else {
                operation(
                    &p.op,
                    OpState::Unknown,
                    "The connection to the bridge was lost before it answered.".into(),
                )
            });
        }
    }

    fn send_readings(&self, st: &State, rid: &str, only: Option<&BTreeSet<&'static str>>) {
        let now = homesm_base::time::now_ms();
        let cause = st.pending.iter().find(|p| p.rid == rid).map(|p| p.cause.clone());
        for o in st.model.readings(rid, only) {
            self.notifier.reading(
                Reading::new(o.device, o.part, o.capability, o.value, o.data)
                    .at(if only.is_some() { now } else { o.at.unwrap_or(now) })
                    .cause(cause.clone()),
            );
        }
    }

    fn on_message(&mut self, st: &mut State, bytes: &[u8]) {
        let messages: Vec<Message> = match serde_json::from_slice(bytes) {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!("bridge {}: an event that cannot be read: {e}", self.id);
                return;
            }
        };
        for m in messages {
            for item in m.data {
                let Ok(r) = serde_json::from_value::<Res>(item) else {
                    continue;
                };
                match m.kind.as_str() {
                    "update" => self.on_update(st, r),
                    "add" => {
                        if TYPES.contains(&r.rtype.as_str()) {
                            let rid = r.id.clone();
                            if st.model.insert(r) {
                                st.model.rebuild();
                                self.announce(st);
                                for rid in Self::related(st, &rid) {
                                    self.send_readings(st, &rid, None);
                                }
                            }
                        }
                    }
                    "delete" => {
                        if st.model.res.remove(&r.id).is_some() {
                            st.model.rebuild();
                            self.announce(st);
                        }
                    }
                    other => tracing::debug!("bridge {}: an event of type {other}", self.id),
                }
            }
        }
    }

    /// The resources of the devices a new resource belongs to: their
    /// readings are sent whole.
    fn related(st: &State, rid: &str) -> Vec<String> {
        let devices = st.model.devices_of(rid);
        let mut out: Vec<String> = st
            .model
            .binds
            .iter()
            .filter(|(_, b)| b.iter().any(|b| devices.contains(&b.device)))
            .map(|(r, _)| r.clone())
            .collect();
        out.sort();
        out
    }

    fn on_update(&mut self, st: &mut State, patch: Res) {
        let rid = patch.id.clone();
        let keys = patch.keys();
        let structural = patch.structural();
        let presses = st.model.presses(&patch);
        let Some(r) = st.model.res.get_mut(&rid) else {
            return;
        };
        r.merge(patch);
        if structural {
            st.model.rebuild();
            self.announce(st);
        }
        self.send_readings(st, &rid, Some(&keys));
        if keys.contains("status")
            && let Some((dev, a)) = st.model.availability(&rid)
            && let Some(d) = st.announced.get_mut(&dev)
            && d.availability != a
        {
            d.availability = a;
            self.notifier.availability(&dev, a);
            if a == Availability::Online {
                for rid in Self::related(st, &rid) {
                    self.send_readings(st, &rid, None);
                }
            }
        }
        for p in presses {
            let data = p
                .count
                .map(|c| BTreeMap::from([("count".to_owned(), homesm_base::Data::Number(c as f64))]));
            self.notifier.event(&p.device, &p.part, "button", p.event, data);
        }
        // Commands waiting for this resource.
        let mut i = 0;
        while i < st.pending.len() {
            if st.pending[i].rid != rid {
                i += 1;
                continue;
            }
            st.pending[i].touched.extend(keys.iter().copied());
            let p = &st.pending[i];
            if p.accepted && st.model.met(&p.rid, &p.wants, &p.touched) {
                let p = st.pending.remove(i);
                let words = st.model.report(&p.rid, &p.wants);
                self.notifier.operation(operation(
                    &p.op,
                    OpState::Confirmed,
                    format!("The bridge reported {words}."),
                ));
                continue;
            }
            i += 1;
        }
    }

    fn command(&mut self, st: &mut State, jobs: &mpsc::Sender<Job>, params: CommandParams, reply: Reply<()>) {
        if let Err(e) = Self::precheck(st, &params) {
            let _ = reply.send(Err(e));
            return;
        }
        let plan = match st.model.plan(&params) {
            Ok(p) => p,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if st.pending.len() >= MAX_PENDING {
            let _ = reply.send(Err(RpcError::new(
                code::BUSY,
                "the bridge has too many commands waiting",
            )));
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(params.deadline_ms.min(MAX_DEADLINE_MS));
        let group = plan.path.contains("/grouped_light/") || plan.path.contains("/scene/");
        let job = Job::Command {
            op: params.op.clone(),
            path: plan.path,
            body: plan.body,
            deadline,
            group,
        };
        if jobs.try_send(job).is_err() {
            let _ = reply.send(Err(RpcError::new(code::BUSY, "the bridge is busy")));
            return;
        }
        let _ = reply.send(Ok(()));
        st.pending.push(Pending {
            op: params.op,
            rid: plan.rid,
            wants: plan.wants,
            cause: params.cause,
            deadline,
            accepted: false,
            touched: BTreeSet::new(),
        });
    }

    fn remove(st: &State, jobs: &mpsc::Sender<Job>, device: &str, reply: Reply<()>) {
        let rid = device.strip_prefix("hue_").unwrap_or_default();
        match st.model.res.get(rid) {
            Some(r) if r.rtype == "device" && st.announced.contains_key(device) => {
                let job = Job::Remove {
                    path: format!("/clip/v2/resource/device/{rid}"),
                    reply,
                };
                if let Err(e) = jobs.try_send(job)
                    && let Job::Remove { reply, .. } = e.into_inner()
                {
                    let _ = reply.send(Err(RpcError::new(code::BUSY, "the bridge is busy")));
                }
            }
            Some(_) if st.announced.contains_key(device) => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "Hue rooms and zones are changed in the Hue app",
                )));
            }
            _ => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNKNOWN_DEVICE,
                    format!("no device {device}"),
                )));
            }
        }
    }

    fn done(&mut self, st: &mut State, d: Done) {
        let Some(i) = st.pending.iter().position(|p| p.op == d.op) else {
            return;
        };
        let refused = match &d.result {
            Err(f) => Some(f.to_string()),
            // Accepted when the bridge names the resource; refused when it
            // names none and gives an error.
            Ok(v) if v["data"].as_array().is_some_and(Vec::is_empty) => {
                crate::http::first_error(v).map(|e| format!("The bridge refused the command: {e}."))
            }
            Ok(_) => None,
        };
        if let Some(why) = refused {
            let p = st.pending.remove(i);
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(why.trim_end_matches('.').to_owned())
                    .evidence(why),
            );
            return;
        }
        st.pending[i].accepted = true;
        let p = &st.pending[i];
        if p.wants.is_empty() {
            let p = st.pending.remove(i);
            self.notifier.operation(operation(
                &p.op,
                OpState::Sent,
                "The bridge took the command; it reports nothing back for it.".into(),
            ));
        } else if st.model.met(&p.rid, &p.wants, &p.touched) {
            let p = st.pending.remove(i);
            let words = st.model.report(&p.rid, &p.wants);
            self.notifier.operation(operation(
                &p.op,
                OpState::Confirmed,
                format!("The bridge reported {words}."),
            ));
        }
    }

    fn expire(&mut self, st: &mut State) {
        let now = Instant::now();
        let mut i = 0;
        while i < st.pending.len() {
            if st.pending[i].deadline > now {
                i += 1;
                continue;
            }
            let p = st.pending.remove(i);
            self.notifier.operation(if p.accepted {
                operation(
                    &p.op,
                    OpState::Sent,
                    "The bridge took the command but reported no new state before the deadline.".into(),
                )
            } else {
                operation(
                    &p.op,
                    OpState::Unknown,
                    "The bridge did not answer before the deadline.".into(),
                )
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_back_off_is_exact() {
        let waits: Vec<u64> = (1..=8).map(backoff).collect();
        assert_eq!(waits, vec![1, 2, 5, 10, 30, 60, 60, 60]);
    }
}
