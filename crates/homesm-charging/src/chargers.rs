//! The OCPP charge points: what each one sends and how it is answered,
//! the devices they are, and the commands HomeSM sends them with their
//! outcomes.
//!
//! OCPP-J lets each side have one call open at a time, so each charge point
//! has a short queue of requests: the next goes out when the one before is
//! answered or has waited [`CALL_TIMEOUT`]. A command's outcome rests on
//! what the charge point reports after it accepted: a session that starts
//! or ends, the status a connector goes to, a boot after a reset.

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::Reply;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, Reading,
    RpcError, Versions, code,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::ocpp::{self, Frame};
use crate::server::FromConn;
use crate::store::{Charger, Session};
use crate::{MAX_WAITING, Module, checks};

/// The start of a charge point's device id: `ocpp_<charge point id>`.
pub const PREFIX: &str = "ocpp_";
/// Connectors of one charge point, at most.
pub const MAX_CONNECTORS: u32 = 4;
/// Requests queued for one charge point, at most.
const OUTBOX: usize = 8;
/// Commands waiting for what a charge point reports, at most.
const AWAITS: usize = 16;
/// How long a request may wait for its answer.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest deadline a command is held to.
const MAX_DEADLINE: Duration = Duration::from_secs(600);

pub fn device_id(charger: &str) -> String {
    format!("{PREFIX}{charger}")
}

/// A connector's part: `main` for the first, `connector_<n>` for others.
pub fn part_of(connector: u32) -> String {
    if connector <= 1 {
        "main".into()
    } else {
        format!("connector_{connector}")
    }
}

fn connector_of(part: &str) -> Option<u32> {
    if part == "main" {
        return Some(1);
    }
    part.strip_prefix("connector_")?
        .parse()
        .ok()
        .filter(|n| (2..=MAX_CONNECTORS).contains(n))
}

/// How a charge point is described while it cannot be asked.
pub fn describe(c: &Charger, availability: Availability) -> Device {
    let n = c.connectors.clamp(1, MAX_CONNECTORS);
    let parts = (1..=n)
        .map(|i| {
            let mut caps = vec![
                PartCapability::new("ev_charger")
                    .with_features(&["current_limit", "availability"])
                    .with_values(&["plugged", "power", "session_energy", "energy", "current_limit"]),
            ];
            if i == 1 {
                caps.push(PartCapability::new("restart"));
            }
            Part::new(part_of(i), caps).label((n > 1).then(|| format!("Connector {i}")))
        })
        .collect();
    let mut ids = vec![Identifier::new("vendor", format!("ocpp:{}", c.id))];
    if let Some(s) = &c.serial {
        ids.push(Identifier::new("serial", s.clone()));
    }
    let model = if c.model.is_empty() {
        "OCPP charger".to_owned()
    } else {
        c.model.clone()
    };
    Device::new(device_id(&c.id), ids, availability, parts)
        .maker((!c.vendor.is_empty()).then(|| c.vendor.clone()))
        .model(model)
        .versions(c.firmware.clone().map(|f| Versions::new().software(f)))
        .kind("ev_charger")
}

/// An open connection.
pub struct Conn {
    pub session: u64,
    pub tx: mpsc::Sender<String>,
}

/// What a command asked a charge point.
#[derive(Debug, Clone)]
enum What {
    Start(u32),
    Stop(i64),
    Limit(u32, f64),
    Availability(u32, bool),
    Reset,
}

/// Why a request went out.
enum Purpose {
    Command {
        op: String,
        cause: Cause,
        deadline: Instant,
        what: What,
    },
    /// The password HomeSM made, for the conversation that added it.
    Password { flow: String, password: String },
    /// Asking for what the charge point did not tell by itself.
    Read,
}

struct Out {
    action: &'static str,
    payload: Value,
    purpose: Purpose,
}

struct InFlight {
    id: String,
    action: &'static str,
    /// None once its command's outcome was reported.
    purpose: Option<Purpose>,
    until: Instant,
}

/// What an accepted command waits for.
#[derive(Debug, Clone, PartialEq)]
enum Awaited {
    Start(u32),
    Stop(i64),
    /// The connector going to `Unavailable` (true) or out of it (false).
    Status(u32, bool),
    Boot,
}

struct Await {
    op: String,
    deadline: Instant,
    what: Awaited,
}

#[derive(Debug, Clone, Default)]
struct Connector {
    status: Option<String>,
    power: Option<f64>,
}

/// An added charge point's state while the module runs.
#[derive(Default)]
pub struct Live {
    pub conn: Option<Conn>,
    connectors: BTreeMap<u32, Connector>,
    outbox: VecDeque<Out>,
    in_flight: Option<InFlight>,
    awaits: Vec<Await>,
    availability: Option<Availability>,
}

impl Live {
    pub fn next_timer(&self) -> Option<Instant> {
        let flight = self.in_flight.iter().flat_map(|f| {
            let op = match &f.purpose {
                Some(Purpose::Command { deadline, .. }) => Some(*deadline),
                _ => None,
            };
            [Some(f.until), op]
        });
        let queued = self.outbox.iter().filter_map(|o| match &o.purpose {
            Purpose::Command { deadline, .. } => Some(*deadline),
            _ => None,
        });
        let awaits = self.awaits.iter().map(|a| a.deadline);
        flight.flatten().chain(queued).chain(awaits).min()
    }
}

/// A charge point that connected and is not added.
pub struct Waiting {
    pub session: u64,
    pub tx: mpsc::Sender<String>,
    pub peer: IpAddr,
    pub boot: Option<ocpp::BootNotification>,
}

impl Waiting {
    /// Its name in a list: vendor and model when it booted.
    pub fn title(&self, id: &str) -> String {
        match &self.boot {
            Some(b) => format!("{} {}", b.charge_point_vendor.trim(), b.charge_point_model.trim())
                .trim()
                .to_owned(),
            None => format!("Charge point {id}"),
        }
    }
}

fn now() -> i64 {
    homesm_base::time::now_ms()
}

impl Module {
    fn charger(&self, id: &str) -> Option<&Charger> {
        self.store.chargers.iter().find(|c| c.id == id)
    }

    fn charger_mut(&mut self, id: &str) -> Option<&mut Charger> {
        self.store.chargers.iter_mut().find(|c| c.id == id)
    }

    fn reading(&self, charger: &str, connector: u32, value: &str, data: Data, cause: Option<Cause>) {
        self.notifier.reading(
            Reading::new(device_id(charger), part_of(connector), "ev_charger", value, data).cause(cause),
        );
    }

    fn set_availability(&mut self, id: &str, a: Availability) {
        let Some(l) = self.live.get_mut(id) else { return };
        if l.availability != Some(a) {
            l.availability = Some(a);
            self.notifier.availability(&device_id(id), a);
        }
    }

    /// Charge points that did not connect while the module started.
    pub(crate) fn offline_after_start(&mut self) {
        let ids: Vec<String> = self
            .live
            .iter()
            .filter(|(_, l)| l.conn.is_none())
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            self.set_availability(&id, Availability::Offline);
        }
    }

    // ------------------------------------------------------------ connections

    pub(crate) fn on_conn(&mut self, c: FromConn) {
        match c {
            FromConn::Opened {
                charger,
                session,
                peer,
                signed_in,
                tx,
            } => self.opened(charger, session, peer, signed_in, tx),
            FromConn::Text {
                charger,
                session,
                text,
            } => {
                if self
                    .live
                    .get(&charger)
                    .and_then(|l| l.conn.as_ref())
                    .map(|c| c.session)
                    == Some(session)
                {
                    self.known_frame(&charger, &text);
                } else if self.waiting.get(&charger).map(|w| w.session) == Some(session) {
                    self.waiting_frame(&charger, &text);
                }
            }
            FromConn::Closed {
                charger,
                session,
                why,
            } => {
                if self
                    .live
                    .get(&charger)
                    .and_then(|l| l.conn.as_ref())
                    .map(|c| c.session)
                    == Some(session)
                {
                    tracing::info!("{charger}: {why}");
                    self.gone(&charger, &why, true);
                } else if self.waiting.get(&charger).map(|w| w.session) == Some(session) {
                    tracing::info!("{charger}, not added: {why}");
                    self.waiting.remove(&charger);
                    self.waiting_changed();
                }
            }
        }
    }

    fn opened(
        &mut self,
        charger: String,
        session: u64,
        peer: IpAddr,
        signed_in: bool,
        tx: mpsc::Sender<String>,
    ) {
        if self.live.contains_key(&charger) {
            if !signed_in {
                // Added while it connected without its password: it signs in next time.
                tracing::info!("{charger} at {peer}: closed, it signs in with its password");
                return;
            }
            if self.live.get(&charger).is_some_and(|l| l.conn.is_some()) {
                tracing::info!("{charger}: a new connection replaces the open one");
                self.gone(&charger, "a new connection replaced it", false);
            }
            tracing::info!("{charger} connected from {peer}");
            if let Some(l) = self.live.get_mut(&charger) {
                l.conn = Some(Conn { session, tx });
            }
            self.accepted(&charger);
            return;
        }
        if !self.waiting.contains_key(&charger) && self.waiting.len() >= MAX_WAITING {
            tracing::warn!(
                "{charger} at {peer}: closed, {MAX_WAITING} charge points wait to be added already"
            );
            return;
        }
        tracing::info!("{charger} connected from {peer}; it waits to be added");
        let boot = self.waiting.remove(&charger).and_then(|w| w.boot);
        self.waiting.insert(
            charger,
            Waiting {
                session,
                tx,
                peer,
                boot,
            },
        );
        self.waiting_changed();
    }

    /// A session HomeSM takes: the charge point is online, and asked for
    /// its connectors' status.
    fn accepted(&mut self, charger: &str) {
        self.set_availability(charger, Availability::Online);
        self.queue(
            charger,
            Out {
                action: "TriggerMessage",
                payload: json!({"requestedMessage": "StatusNotification"}),
                purpose: Purpose::Read,
            },
        );
        self.pump(charger);
        self.health();
    }

    /// The connection went: offline, and requests that wait for an answer
    /// end.
    fn gone(&mut self, charger: &str, why: &str, offline: bool) {
        let Some(l) = self.live.get_mut(charger) else {
            return;
        };
        l.conn = None;
        let flight = l.in_flight.take();
        let queued: Vec<Out> = l.outbox.drain(..).collect();
        for c in l.connectors.values_mut() {
            c.power = None;
        }
        if let Some(f) = flight
            && let Some(p) = f.purpose
        {
            self.ended(
                p,
                Err(format!("The charger went away before it answered ({why}).")),
            );
        }
        for o in queued {
            match o.purpose {
                Purpose::Command { op, .. } => self.notifier.operation(
                    Operation::new(&op, OpState::Failed)
                        .error(format!("The charger cannot be reached ({why}).")),
                ),
                p @ Purpose::Password { .. } => self.ended(p, Err(why.to_owned())),
                Purpose::Read => {}
            }
        }
        if offline {
            self.set_availability(charger, Availability::Offline);
        }
        self.health();
    }

    fn send(&mut self, charger: &str, text: String) {
        let stuck = match self.live.get(charger).and_then(|l| l.conn.as_ref()) {
            Some(c) => c.tx.try_send(text).is_err(),
            None => return,
        };
        if stuck {
            tracing::warn!("{charger}: the connection does not keep up; closed");
            self.gone(charger, "it did not keep up", true);
        }
    }

    fn send_waiting(&mut self, charger: &str, text: String) {
        let stuck = self
            .waiting
            .get(charger)
            .is_some_and(|w| w.tx.try_send(text).is_err());
        if stuck {
            self.waiting.remove(charger);
            self.waiting_changed();
        }
    }

    // ------------------------------------------------------------ frames

    fn waiting_frame(&mut self, charger: &str, text: &str) {
        let (id, action, payload) = match ocpp::parse(text) {
            Ok(Frame::Call { id, action, payload }) => (id, action, payload),
            Ok(_) | Err(None) => return,
            Err(Some(id)) => {
                let e = ocpp::error(&id, ocpp::error::FORMATION, "This frame cannot be read.");
                self.send_waiting(charger, e);
                return;
            }
        };
        let answer = match action.as_str() {
            "BootNotification" => match ocpp::payload::<ocpp::BootNotification>(&payload) {
                Ok(b) => {
                    // It boots again every few seconds while it waits: lists
                    // change only when what it says does.
                    let new = self.waiting.get_mut(charger).is_some_and(|w| {
                        let new = w.boot.as_ref() != Some(&b);
                        w.boot = Some(b.clone());
                        new
                    });
                    if new {
                        tracing::info!(
                            "{charger}, not added: {} {}",
                            b.charge_point_vendor,
                            b.charge_point_model
                        );
                        self.waiting_changed();
                    }
                    ocpp::result(&id, &ocpp::boot_conf(false, now()))
                }
                Err(e) => ocpp::error(&id, ocpp::error::FORMATION, &e),
            },
            "Heartbeat" => ocpp::result(&id, &ocpp::heartbeat_conf(now())),
            "StatusNotification" => ocpp::result(&id, &json!({})),
            _ => ocpp::error(
                &id,
                ocpp::error::SECURITY,
                "This charge point is not added in HomeSM yet.",
            ),
        };
        self.send_waiting(charger, answer);
    }

    fn known_frame(&mut self, charger: &str, text: &str) {
        match ocpp::parse(text) {
            Ok(Frame::Call { id, action, payload }) => {
                let answer = match self.call(charger, &action, &payload) {
                    Ok(v) => ocpp::result(&id, &v),
                    Err((code, why)) => ocpp::error(&id, code, &why),
                };
                self.send(charger, answer);
            }
            Ok(Frame::Result { id, payload }) => self.answered(charger, &id, Ok(payload)),
            Ok(Frame::Error {
                id,
                code,
                description,
            }) => {
                self.answered(charger, &id, Err(format!("{code}: {description}")));
            }
            Err(Some(id)) => {
                let e = ocpp::error(&id, ocpp::error::FORMATION, "This frame cannot be read.");
                self.send(charger, e);
            }
            Err(None) => tracing::debug!("{charger}: a frame that is not OCPP-J"),
        }
    }

    /// Answers a charge point's call.
    fn call(
        &mut self,
        charger: &str,
        action: &str,
        payload: &Value,
    ) -> Result<Value, (&'static str, String)> {
        let bad = |e: String| (ocpp::error::FORMATION, e);
        match action {
            "BootNotification" => {
                let b: ocpp::BootNotification = ocpp::payload(payload).map_err(bad)?;
                self.booted(charger, &b);
                Ok(ocpp::boot_conf(true, now()))
            }
            "Heartbeat" => Ok(ocpp::heartbeat_conf(now())),
            "StatusNotification" => {
                let s: ocpp::StatusNotification = ocpp::payload(payload).map_err(bad)?;
                self.status(charger, &s);
                Ok(json!({}))
            }
            "MeterValues" => {
                let m: ocpp::MeterValues = ocpp::payload(payload).map_err(bad)?;
                self.meter_values(charger, m.connector_id, &m.meter_value);
                Ok(json!({}))
            }
            "StartTransaction" => {
                let s: ocpp::StartTransaction = ocpp::payload(payload).map_err(bad)?;
                Ok(ocpp::start_conf(self.session_started(charger, &s)))
            }
            "StopTransaction" => {
                let s: ocpp::StopTransaction = ocpp::payload(payload).map_err(bad)?;
                self.session_stopped(charger, &s);
                Ok(json!({"idTagInfo": ocpp::accepted_tag()}))
            }
            // Who may charge is the charger's own matter: its cards, its lock.
            "Authorize" => Ok(json!({"idTagInfo": ocpp::accepted_tag()})),
            "DataTransfer" => Ok(ocpp::data_transfer_conf()),
            "DiagnosticsStatusNotification" | "FirmwareStatusNotification" => Ok(json!({})),
            _ => Err((
                ocpp::error::NOT_IMPLEMENTED,
                format!("{} is not known here", ocpp::cut(action, 64)),
            )),
        }
    }

    fn booted(&mut self, charger: &str, b: &ocpp::BootNotification) {
        let serial = b.serial();
        let firmware = b
            .firmware_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| ocpp::cut(s, 50));
        let vendor = ocpp::cut(b.charge_point_vendor.trim(), 20);
        let model = ocpp::cut(b.charge_point_model.trim(), 20);
        let mut changed = None;
        if let Some(c) = self.charger_mut(charger)
            && (c.vendor != vendor || c.model != model || c.serial != serial || c.firmware != firmware)
        {
            c.vendor = vendor;
            c.model = model;
            c.serial = serial;
            c.firmware = firmware;
            changed = Some(c.clone());
        }
        if let Some(c) = changed {
            self.save();
            self.notifier.device(describe(&c, Availability::Online));
        }
        tracing::info!("{charger} booted");
        self.resolve(charger, |w| *w == Awaited::Boot, "The charger started again.");
    }

    fn status(&mut self, charger: &str, s: &ocpp::StatusNotification) {
        let n = s.connector_id;
        if n == 0 {
            if s.status != "Available" {
                tracing::info!("{charger}: the charge point is {} ({})", s.status, s.error_code);
            }
            return;
        }
        if n > MAX_CONNECTORS {
            tracing::debug!("{charger}: connector {n} is beyond the {MAX_CONNECTORS} this module serves");
            return;
        }
        if s.error_code != "NoError" {
            tracing::warn!(
                "{charger} connector {n}: {} ({}{})",
                s.status,
                s.error_code,
                s.vendor_error_code
                    .as_deref()
                    .map(|v| format!(", {v}"))
                    .unwrap_or_default()
            );
        }
        self.grow(charger, n);
        let Some(state) = ocpp::state(&s.status) else {
            return;
        };
        self.reading(charger, n, "state", Data::Text(state.into()), None);
        if let Some(p) = ocpp::plugged(&s.status) {
            self.reading(charger, n, "plugged", Data::Bool(p), None);
        }
        // A connector that does not charge takes no power, whatever the
        // last meter value said.
        let drop_power = state != "charging"
            && self
                .live
                .get_mut(charger)
                .and_then(|l| l.connectors.get_mut(&n))
                .and_then(|c| c.power.take())
                .is_some_and(|p| p > 0.0);
        if drop_power {
            self.reading(charger, n, "power", Data::Number(0.0), None);
        }
        if let Some(l) = self.live.get_mut(charger) {
            l.connectors.entry(n).or_default().status = Some(s.status.clone());
        }
        let unavailable = s.status == "Unavailable";
        let words = if unavailable {
            "The charger reports the connector out of service."
        } else {
            "The charger reports the connector in service."
        };
        self.resolve(charger, |w| *w == Awaited::Status(n, unavailable), words);
    }

    /// A connector reported beyond those the device has: a part more.
    fn grow(&mut self, charger: &str, n: u32) {
        let mut grown = None;
        if let Some(c) = self.charger_mut(charger)
            && n > c.connectors
        {
            c.connectors = n;
            grown = Some(c.clone());
        }
        if let Some(c) = grown {
            self.save();
            let a = self
                .live
                .get(charger)
                .and_then(|l| l.availability)
                .unwrap_or(Availability::Unknown);
            self.notifier.device(describe(&c, a));
        }
    }

    fn meter_values(&mut self, charger: &str, n: u32, values: &[ocpp::MeterValue]) {
        if n == 0 || n > MAX_CONNECTORS {
            return;
        }
        let m = ocpp::meter(values);
        if let Some(p) = m.power {
            if let Some(l) = self.live.get_mut(charger) {
                l.connectors.entry(n).or_default().power = Some(p);
            }
            self.reading(charger, n, "power", Data::Number(p.round()), None);
        }
        if let Some(e) = m.energy {
            self.reading(charger, n, "energy", Data::Number(e.round()), None);
            let start = self
                .charger(charger)
                .and_then(|c| c.sessions.iter().find(|s| s.connector == n))
                .map(|s| s.meter_start);
            if let Some(start) = start {
                let used = (e - start as f64).max(0.0);
                self.reading(charger, n, "session_energy", Data::Number(used.round()), None);
            }
        }
    }

    fn session_started(&mut self, charger: &str, s: &ocpp::StartTransaction) -> i64 {
        let id = self.store.next_session;
        self.store.next_session = if id >= i64::from(i32::MAX) { 1 } else { id + 1 };
        let n = s.connector_id.clamp(1, MAX_CONNECTORS);
        if let Some(c) = self.charger_mut(charger) {
            c.sessions.retain(|x| x.connector != n);
            c.sessions.push(Session {
                connector: n,
                id,
                meter_start: s.meter_start,
                started_at: now(),
            });
        }
        self.save();
        tracing::info!("{charger} connector {n}: session {id} started");
        self.reading(charger, n, "session_energy", Data::Number(0.0), None);
        self.reading(
            charger,
            n,
            "energy",
            Data::Number(s.meter_start.max(0) as f64),
            None,
        );
        self.resolve(
            charger,
            |w| *w == Awaited::Start(n),
            &format!("The charger started session {id}."),
        );
        id
    }

    fn session_stopped(&mut self, charger: &str, s: &ocpp::StopTransaction) {
        let mut ended = None;
        if let Some(c) = self.charger_mut(charger)
            && let Some(i) = c.sessions.iter().position(|x| x.id == s.transaction_id)
        {
            ended = Some(c.sessions.remove(i));
        }
        if let Some(e) = &ended {
            self.save();
            let used = s.meter_stop.saturating_sub(e.meter_start).max(0) as f64;
            self.reading(charger, e.connector, "session_energy", Data::Number(used), None);
            self.reading(
                charger,
                e.connector,
                "energy",
                Data::Number(s.meter_stop.max(0) as f64),
                None,
            );
            let had_power = self
                .live
                .get_mut(charger)
                .and_then(|l| l.connectors.get_mut(&e.connector))
                .and_then(|c| c.power.take())
                .is_some_and(|p| p > 0.0);
            if had_power {
                self.reading(charger, e.connector, "power", Data::Number(0.0), None);
            }
        }
        tracing::info!(
            "{charger}: session {} ended ({})",
            s.transaction_id,
            s.reason.as_deref().unwrap_or("Local")
        );
        let tx = s.transaction_id;
        self.resolve(
            charger,
            |w| *w == Awaited::Stop(tx),
            &format!("The charger ended session {tx}."),
        );
    }

    /// Commands that waited for what was just reported are confirmed.
    fn resolve(&mut self, charger: &str, matches: impl Fn(&Awaited) -> bool, evidence: &str) {
        let Some(l) = self.live.get_mut(charger) else {
            return;
        };
        let (done, keep): (Vec<Await>, Vec<Await>) = l.awaits.drain(..).partition(|a| matches(&a.what));
        l.awaits = keep;
        for a in done {
            self.notifier
                .operation(Operation::new(&a.op, OpState::Confirmed).evidence(evidence.to_owned()));
        }
    }

    // ------------------------------------------------------------ requests to a charge point

    fn queue(&mut self, charger: &str, out: Out) -> bool {
        let Some(l) = self.live.get_mut(charger) else {
            return false;
        };
        if l.outbox.len() >= OUTBOX {
            return false;
        }
        l.outbox.push_back(out);
        true
    }

    /// Sends the next request when none is open.
    fn pump(&mut self, charger: &str) {
        let now = Instant::now();
        loop {
            let Some(l) = self.live.get_mut(charger) else {
                return;
            };
            if l.in_flight.is_some() || l.conn.is_none() {
                return;
            }
            let Some(out) = l.outbox.pop_front() else { return };
            if let Purpose::Command { op, deadline, .. } = &out.purpose
                && *deadline <= now
            {
                self.notifier.operation(
                    Operation::new(op, OpState::Failed)
                        .error("Not sent: the charger was busy with other requests until the deadline."),
                );
                continue;
            }
            let id = self.next_call.to_string();
            self.next_call += 1;
            let text = ocpp::call(&id, out.action, &out.payload);
            l.in_flight = Some(InFlight {
                id,
                action: out.action,
                purpose: Some(out.purpose),
                until: now + CALL_TIMEOUT,
            });
            tracing::debug!("{charger} <- {text}");
            self.send(charger, text);
            return;
        }
    }

    fn answered(&mut self, charger: &str, id: &str, result: Result<Value, String>) {
        let Some(l) = self.live.get_mut(charger) else {
            return;
        };
        if l.in_flight.as_ref().map(|f| f.id.as_str()) != Some(id) {
            tracing::debug!("{charger}: an answer to {id}, which waits for none");
            return;
        }
        let Some(f) = l.in_flight.take() else { return };
        if let Err(e) = &result {
            tracing::info!("{charger}: {} answered {e}", f.action);
        }
        if let Some(p) = f.purpose {
            let r = result.map(|v| ocpp::status_of(&v).to_owned());
            self.on_answer(charger, p, r);
        }
        self.pump(charger);
    }

    /// What a request's answer means for the command or conversation that
    /// sent it.
    fn on_answer(&mut self, charger: &str, p: Purpose, status: Result<String, String>) {
        let Purpose::Command {
            op,
            cause,
            deadline,
            what,
        } = p
        else {
            self.ended(p, status);
            return;
        };
        let status = match status {
            Ok(s) => s,
            Err(e) => {
                self.notifier.operation(
                    Operation::new(&op, OpState::Failed).error(format!("The charger refused it ({e}).")),
                );
                return;
            }
        };
        let accepted = status == "Accepted";
        let wait = |what: Awaited| Await {
            op: op.clone(),
            deadline,
            what,
        };
        let awaited = match (&what, accepted) {
            (What::Limit(n, a), true) => {
                if let Some(c) = self.charger_mut(charger) {
                    c.limits.insert(*n, *a);
                }
                self.save();
                self.reading(charger, *n, "current_limit", Data::Number(*a), Some(cause));
                self.notifier.operation(
                    Operation::new(&op, OpState::Confirmed)
                        .evidence(format!("The charger took a limit of {a} A.")),
                );
                return;
            }
            (What::Availability(_, _), false) if status == "Scheduled" => {
                self.notifier.operation(
                    Operation::new(&op, OpState::Sent)
                        .evidence("The charger takes it once its session ends."),
                );
                return;
            }
            (What::Start(n), true) => wait(Awaited::Start(*n)),
            (What::Stop(tx), true) => wait(Awaited::Stop(*tx)),
            (What::Availability(n, operative), true) => {
                let now_unavailable = self
                    .live
                    .get(charger)
                    .and_then(|l| l.connectors.get(n))
                    .and_then(|c| c.status.as_deref())
                    .map(|s| s == "Unavailable");
                if now_unavailable == Some(!operative) {
                    self.notifier.operation(
                        Operation::new(&op, OpState::Confirmed)
                            .evidence("The charger accepted; it was so already."),
                    );
                    return;
                }
                wait(Awaited::Status(*n, !operative))
            }
            (What::Reset, true) => wait(Awaited::Boot),
            (_, false) => {
                let why = match (&what, status.as_str()) {
                    (What::Start(_), _) => {
                        "The charger refused to start (is a car plugged in, and the connector in service?)"
                    }
                    (What::Limit(..), "NotSupported") => "The charger takes no charging profiles.",
                    _ => "The charger refused it.",
                };
                self.notifier
                    .operation(Operation::new(&op, OpState::Failed).error(format!("{why} ({status})")));
                return;
            }
        };
        let Some(l) = self.live.get_mut(charger) else {
            return;
        };
        if l.awaits.len() >= AWAITS {
            l.awaits.remove(0);
        }
        l.awaits.push(awaited);
    }

    pub(crate) fn charger_timers(&mut self, now: Instant) {
        let ids: Vec<String> = self.live.keys().cloned().collect();
        for id in ids {
            let mut ended = Vec::new();
            let mut timed_out = None;
            let Some(l) = self.live.get_mut(&id) else { continue };
            if let Some(f) = &mut l.in_flight {
                if f.until <= now {
                    timed_out = l.in_flight.take();
                } else if let Some(Purpose::Command { deadline, .. }) = &f.purpose
                    && *deadline <= now
                    && let Some(Purpose::Command { op, .. }) = f.purpose.take()
                {
                    ended.push(
                        Operation::new(&op, OpState::Unknown)
                            .evidence("The charger did not answer before the deadline."),
                    );
                }
            }
            let (late, keep): (Vec<Await>, Vec<Await>) = l.awaits.drain(..).partition(|a| a.deadline <= now);
            l.awaits = keep;
            for a in late {
                let words = match a.what {
                    Awaited::Start(_) => {
                        "The charger accepted; no session started before the deadline (is a car plugged in?)."
                    }
                    Awaited::Stop(_) => "The charger accepted; the session had not ended by the deadline.",
                    Awaited::Status(..) => {
                        "The charger accepted; it reported no new status before the deadline."
                    }
                    Awaited::Boot => "The charger accepted; it had not started again by the deadline.",
                };
                ended.push(Operation::new(&a.op, OpState::Sent).evidence(words));
            }
            let mut queued_late = Vec::new();
            l.outbox.retain(|o| match &o.purpose {
                Purpose::Command { op, deadline, .. } if *deadline <= now => {
                    queued_late.push(op.clone());
                    false
                }
                _ => true,
            });
            for op in queued_late {
                ended.push(
                    Operation::new(&op, OpState::Failed)
                        .error("Not sent: the charger was busy with other requests until the deadline."),
                );
            }
            for o in ended {
                self.notifier.operation(o);
            }
            if let Some(f) = timed_out {
                tracing::info!(
                    "{id}: no answer to {} within {} s",
                    f.action,
                    CALL_TIMEOUT.as_secs()
                );
                if let Some(p) = f.purpose {
                    match p {
                        Purpose::Command { op, .. } => self.notifier.operation(
                            Operation::new(&op, OpState::Unknown).evidence("The charger did not answer."),
                        ),
                        other => self.ended(other, Err("no answer".into())),
                    }
                }
                self.pump(&id);
            }
        }
    }

    // ------------------------------------------------------------ commands

    pub(crate) fn command(&mut self, p: CommandParams, reply: Reply<()>) {
        let id = p.device.strip_prefix(PREFIX).unwrap_or_default().to_owned();
        let Some(c) = self.charger(&id).cloned() else {
            let _ = reply.send(Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no charger {}", p.device),
            )));
            return;
        };
        let parts = describe(&c, Availability::Online).parts;
        if let Err(e) = checks::check(&parts, &p) {
            let _ = reply.send(Err(e));
            return;
        }
        if p.deadline_ms == 0 {
            let _ = reply.send(Err(RpcError::new(
                code::DEADLINE_PASSED,
                "the deadline has passed",
            )));
            return;
        }
        let n = connector_of(&p.part).unwrap_or(1);
        let session = c.sessions.iter().find(|s| s.connector == n).map(|s| s.id);
        let what = match (p.capability.as_str(), p.command.as_str()) {
            ("restart", "restart") => What::Reset,
            ("ev_charger", "start") => What::Start(n),
            ("ev_charger", "stop") => match session {
                Some(tx) => What::Stop(tx),
                None => {
                    let _ = reply.send(Ok(()));
                    self.notifier.operation(
                        Operation::new(&p.op, OpState::Confirmed)
                            .evidence("No session was open on the connector."),
                    );
                    return;
                }
            },
            ("ev_charger", "set_current_limit") => {
                let a = p.args.get("current_limit").and_then(Data::as_f64).unwrap_or(0.0);
                What::Limit(n, a)
            }
            ("ev_charger", "disable") => What::Availability(n, false),
            ("ev_charger", "enable") => What::Availability(n, true),
            _ => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!("a charge point has no {}.{}", p.capability, p.command),
                )));
                return;
            }
        };
        if matches!(what, What::Start(_)) && session.is_some() {
            let _ = reply.send(Ok(()));
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence("A session is open on the connector already."),
            );
            return;
        }
        let connected = self.live.get(&id).is_some_and(|l| l.conn.is_some());
        if !connected {
            let _ = reply.send(Ok(()));
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed).error("The charger is not connected to HomeSM."),
            );
            return;
        }
        let (action, payload) = match &what {
            What::Start(n) => ("RemoteStartTransaction", ocpp::remote_start(*n)),
            What::Stop(tx) => ("RemoteStopTransaction", ocpp::remote_stop(*tx)),
            What::Limit(n, a) => ("SetChargingProfile", ocpp::current_limit(*n, *a)),
            What::Availability(n, operative) => {
                ("ChangeAvailability", ocpp::change_availability(*n, *operative))
            }
            What::Reset => ("Reset", ocpp::reset()),
        };
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_DEADLINE);
        let out = Out {
            action,
            payload,
            purpose: Purpose::Command {
                op: p.op,
                cause: p.cause,
                deadline,
                what,
            },
        };
        if !self.queue(&id, out) {
            let _ = reply.send(Err(RpcError::new(
                code::BUSY,
                "the charger has too many requests waiting",
            )));
            return;
        }
        let _ = reply.send(Ok(()));
        self.pump(&id);
    }

    // ------------------------------------------------------------ adding and removing

    /// Adds a charge point that waits: HomeSM makes its password, takes its
    /// open connection, and gives it the password over it. Returns whether
    /// the password went out, or why not.
    pub(crate) fn add_charger(&mut self, id: &str, flow: &str) -> Result<String, String> {
        let w = self.waiting.remove(id).ok_or("It is no longer connected.")?;
        let boot = w.boot.clone().unwrap_or_default();
        let c = Charger {
            id: id.to_owned(),
            vendor: ocpp::cut(boot.charge_point_vendor.trim(), 20),
            model: ocpp::cut(boot.charge_point_model.trim(), 20),
            serial: boot.serial(),
            firmware: boot.firmware_version.clone().filter(|f| !f.trim().is_empty()),
            connectors: 1,
            ..Default::default()
        };
        let password = new_password();
        self.passwords.chargers.insert(id.to_owned(), password.clone());
        self.save_passwords();
        self.store.chargers.push(c.clone());
        self.save();
        self.live.insert(
            id.to_owned(),
            Live {
                conn: Some(Conn {
                    session: w.session,
                    tx: w.tx,
                }),
                ..Default::default()
            },
        );
        self.notifier.device(describe(&c, Availability::Unknown));
        tracing::info!("added {id}");
        self.queue(
            id,
            Out {
                action: "ChangeConfiguration",
                payload: ocpp::change_configuration("AuthorizationKey", &password),
                purpose: Purpose::Password {
                    flow: flow.to_owned(),
                    password: password.clone(),
                },
            },
        );
        self.accepted(id);
        self.waiting_changed();
        Ok(password)
    }

    pub(crate) fn remove_charger(&mut self, id: &str) -> Result<(), RpcError> {
        if self.live.remove(id).is_none() {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no charger {PREFIX}{id}"),
            ));
        }
        // Its connection closes as its sender goes with it.
        self.store.chargers.retain(|c| c.id != id);
        self.passwords.chargers.remove(id);
        self.save();
        self.save_passwords();
        self.notifier.removed(&device_id(id));
        tracing::info!("removed {id}");
        self.health();
        Ok(())
    }

    /// The end of a request a conversation sent, or of one that only read.
    fn ended(&mut self, p: Purpose, status: Result<String, String>) {
        match p {
            Purpose::Password { flow, password } => self.password_answered(&flow, &password, status),
            Purpose::Command { op, .. } => {
                let e = status.err().unwrap_or_default();
                self.notifier
                    .operation(Operation::new(&op, OpState::Unknown).evidence(e));
            }
            Purpose::Read => {}
        }
    }
}

/// A password for a charge point: 20 random bytes as 40 hexadecimal digits,
/// the longest `AuthorizationKey` OCPP's security profile 1 allows.
pub fn new_password() -> String {
    let mut b = [0u8; 20];
    if homesm_base::ids::fill(&mut b).is_err() {
        return homesm_base::ids::random(40);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_and_connectors() {
        assert_eq!(part_of(1), "main");
        assert_eq!(part_of(3), "connector_3");
        assert_eq!(connector_of("main"), Some(1));
        assert_eq!(connector_of("connector_2"), Some(2));
        assert_eq!(connector_of("connector_9"), None);
        let c = Charger {
            id: "CP1".into(),
            connectors: 2,
            serial: Some("S1".into()),
            ..Default::default()
        };
        let d = describe(&c, Availability::Online);
        assert_eq!(d.device, "ocpp_CP1");
        assert_eq!(d.model.as_deref(), Some("OCPP charger"));
        assert_eq!(d.parts.len(), 2);
        assert_eq!(d.parts[1].label.as_deref(), Some("Connector 2"));
        assert!(d.parts[0].capabilities.iter().any(|c| c.capability == "restart"));
        assert_eq!(d.identifiers.len(), 2);
    }

    #[test]
    fn passwords_are_forty_hexadecimal_digits() {
        let p = new_password();
        assert_eq!(p.len(), 40);
        assert!(p.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(p, new_password());
    }
}
