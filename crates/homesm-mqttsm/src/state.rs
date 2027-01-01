//! The broker's state and every rule that changes it: sessions, subscriptions,
//! retained messages, routing, queues, acknowledgements and wills. It lives on
//! the broker's one thread and nothing here awaits, so connections change it
//! in turn, between their reads and writes.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use homesm_mqtt::{
    self as mqtt, Ack, Connect, Packet, Properties, Publish, PublishOut, QoS, Subscribe, Unsubscribe,
    Version, encode_forwardable, reason, topic,
};
use tokio::sync::Notify;
use tokio::time::{Duration, Instant};

use crate::auth::{Accounts, Grant};
use crate::config::{Limits, Rules, is_command};
use crate::message::{Message, Retained};
use crate::store::{self, Record, StoredSession, StoredSub};
use crate::tree::{Entry, Tree};

/// The topic HomeSM's own modules ask the broker for accounts on, and the
/// prefix of the topics it answers on (`docs/modules/mqttsm.md#accounts-for-devices`).
pub(crate) const CONTROL: &str = homesm_mqtt::control::TOPIC;

/// Topic aliases mqttsm uses towards one client, at most.
const ALIASES_OUT: u16 = 16;
/// A refused login is logged at most this often for one account, and as often
/// for all clients without an account together.
const REFUSAL_LOGGED_EVERY: Duration = Duration::from_secs(60);
/// The room an empty queue keeps, in entries; more is given back.
const IDLE_QUEUE: usize = 64;

/// A session's index in the broker's table.
pub(crate) type SessionId = u32;

/// A message waiting to be written to one client.
pub(crate) struct Queued {
    pub msg: Rc<Message>,
    pub qos: QoS,
    pub retain: bool,
    /// MQTT 5 subscription identifiers; an empty box allocates nothing.
    pub ids: Box<[u32]>,
}

/// The retained messages one subscription matched: a pointer each (8 bytes),
/// made into a queue entry only as it is written. A hundred clients reading
/// 2,000 retained messages hold 1.6 MB of pointers, not 200,000 entries.
struct RetainedBatch {
    msgs: VecDeque<Rc<Message>>,
    /// The subscription's QoS and identifier.
    qos: QoS,
    id: u32,
}

impl RetainedBatch {
    fn next_qos(&self) -> Option<QoS> {
        self.msgs.front().map(|m| m.qos.min(self.qos))
    }

    fn take(&mut self) -> Option<Queued> {
        let msg = self.msgs.pop_front()?;
        let ids: Box<[u32]> = if self.id == 0 {
            Box::new([])
        } else {
            Box::new([self.id])
        };
        Some(Queued {
            qos: msg.qos.min(self.qos),
            msg,
            retain: true,
            ids,
        })
    }
}

struct Inflight {
    pid: u16,
    q: Queued,
    /// QoS 2: PUBREC came and PUBREL was sent.
    released: bool,
}

/// A session's live connection, as the broker reaches it.
pub(crate) struct Link {
    pub serial: u64,
    pub notify: Rc<Notify>,
    /// Set when the broker ends the connection: the reason code it writes.
    pub kick: Rc<Cell<Option<u8>>>,
}

pub(crate) struct Sub {
    pub filter: Box<str>,
    pub group: Option<Box<str>>,
    pub options: mqtt::SubOptions,
    pub id: u32,
}

struct Will {
    msg: Rc<Message>,
    delay: u32,
    /// MQTT 5's message expiry of the will, counted from when it is published.
    expiry: Option<u32>,
}

pub(crate) struct Session {
    pub client_id: Rc<str>,
    pub version: Version,
    pub grant: Grant,
    pub link: Option<Link>,
    pub subs: Vec<Sub>,
    /// Retained messages new subscriptions asked for, written before the queue.
    retained_out: VecDeque<RetainedBatch>,
    queue: VecDeque<Queued>,
    queue_bytes: usize,
    inflight: VecDeque<Inflight>,
    /// QoS 2 messages from the client waiting for its PUBREL.
    incoming: Vec<u16>,
    next_pid: u16,
    /// Seconds the session outlives its connection.
    pub expiry: u32,
    gone_at: Option<Instant>,
    will: Option<Will>,
    will_at: Option<Instant>,
    /// The client's receive maximum and maximum packet size.
    receive_max: u16,
    max_packet: u32,
    /// MQTT 5: the topic aliases this connection may use towards the client
    /// (its Topic Alias Maximum, at most [`ALIASES_OUT`]), and the topics given
    /// one, alias `i + 1` for `aliases_out[i]`.
    alias_max: u16,
    aliases_out: Vec<Box<str>>,
    pub dropped: u64,
}

impl Session {
    fn next_pid(&mut self) -> u16 {
        loop {
            self.next_pid = self.next_pid.wrapping_add(1);
            if self.next_pid != 0 && !self.inflight.iter().any(|i| i.pid == self.next_pid) {
                return self.next_pid;
            }
        }
    }

    fn inflight_room(&self, limits: &Limits) -> bool {
        self.inflight.len() < usize::from(self.receive_max.min(limits.inflight))
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Stats {
    pub received: u64,
    pub sent: u64,
    pub dropped: u64,
    pub refused: u64,
}

pub(crate) struct State {
    pub limits: Limits,
    pub rules: Rules,
    pub accounts: Accounts,
    sessions: Vec<Option<Session>>,
    free: Vec<SessionId>,
    by_client: HashMap<Rc<str>, SessionId>,
    tree: Tree,
    retained: HashSet<Retained>,
    retained_bytes: usize,
    pub connected: usize,
    next_serial: u64,
    scratch: Vec<Entry>,
    pub stats: Stats,
    /// When a refused login without an account was last logged.
    refusal_logged: Cell<Option<Instant>>,
    /// What changed since the store was last written: persistent sessions by
    /// client id, retained messages by topic. Kept only when there is a store.
    journaling: bool,
    /// Where requests on the control topic go: the module role, when it runs.
    pub control: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    dirty_sessions: HashSet<Rc<str>>,
    dirty_topics: HashSet<Box<str>>,
}

/// What a CONNECT led to.
pub(crate) enum Connected {
    Accepted {
        sid: SessionId,
        session_present: bool,
        serial: u64,
        notify: Rc<Notify>,
        kick: Rc<Cell<Option<u8>>>,
        /// The CONNACK, already encoded.
        connack: Vec<u8>,
        keep_alive: u16,
    },
    /// The CONNACK that refuses it, already encoded.
    Refused(Vec<u8>),
}

/// The CONNACK return code or reason for a refusal, by version.
pub(crate) fn refusal(version: Version, v5: u8) -> u8 {
    if version == Version::V5 {
        return v5;
    }
    match v5 {
        reason::UNSUPPORTED_PROTOCOL_VERSION => reason::v311::UNACCEPTABLE_PROTOCOL_VERSION,
        reason::CLIENT_IDENTIFIER_NOT_VALID => reason::v311::IDENTIFIER_REJECTED,
        reason::BAD_USER_NAME_OR_PASSWORD => reason::v311::BAD_USER_NAME_OR_PASSWORD,
        reason::NOT_AUTHORIZED | reason::BAD_AUTHENTICATION_METHOD => reason::v311::NOT_AUTHORIZED,
        _ => reason::v311::SERVER_UNAVAILABLE,
    }
}

pub(crate) fn connack(
    version: Version,
    session_present: bool,
    code: u8,
    properties: Properties<'_>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    let _ = mqtt::encode(
        &Packet::ConnAck(mqtt::ConnAck {
            session_present,
            code,
            properties,
        }),
        version,
        &mut out,
    );
    out
}

fn topic_fits(t: &str, limits: &Limits) -> bool {
    t.len() <= limits.topic_len && t.split('/').count() <= limits.topic_levels
}

/// Deadline of a message's expiry, from MQTT 5's property.
fn expiry_of(p: &Properties<'_>, now: Instant) -> Option<Instant> {
    p.message_expiry_interval
        .map(|s| now + Duration::from_secs(u64::from(s)))
}

impl State {
    pub(crate) fn new(limits: Limits, rules: Rules, accounts: Accounts) -> State {
        State {
            limits,
            rules,
            accounts,
            sessions: Vec::new(),
            free: Vec::new(),
            by_client: HashMap::new(),
            tree: Tree::default(),
            retained: HashSet::new(),
            retained_bytes: 0,
            connected: 0,
            next_serial: 0,
            scratch: Vec::new(),
            stats: Stats::default(),
            refusal_logged: Cell::new(None),
            journaling: false,
            control: None,
            dirty_sessions: HashSet::new(),
            dirty_topics: HashSet::new(),
        }
    }

    fn session(&mut self, sid: SessionId) -> Option<&mut Session> {
        self.sessions.get_mut(sid as usize).and_then(Option::as_mut)
    }

    pub(crate) fn session_ref(&self, sid: SessionId) -> Option<&Session> {
        self.sessions.get(sid as usize).and_then(Option::as_ref)
    }

    pub(crate) fn sessions(&self) -> usize {
        self.by_client.len()
    }

    pub(crate) fn subscriptions(&self) -> usize {
        self.tree.len()
    }

    pub(crate) fn retained_count(&self) -> (usize, usize) {
        (self.retained.len(), self.retained_bytes)
    }

    /// Counts a login that was refused, and names the client in the log.
    pub(crate) fn login_refused(&mut self, user: Option<&str>, client_id: &str, now: Instant) {
        self.stats.refused += 1;
        let account = user.and_then(|u| self.accounts.get(u));
        let logged = account
            .as_ref()
            .map_or(&self.refusal_logged, |a| &a.refusal_logged);
        if logged
            .get()
            .is_some_and(|at| now.saturating_duration_since(at) < REFUSAL_LOGGED_EVERY)
        {
            return;
        }
        logged.set(Some(now));
        // Both come from the network: cut short, and shown escaped.
        let short = |s: &str| s.chars().take(self.limits.client_id_len).collect::<String>();
        let client = short(client_id);
        match (user, account) {
            (Some(u), Some(_)) => {
                tracing::warn!(client = ?client, user = ?u, "a login was refused: the password is wrong");
            }
            (Some(u), None) => {
                tracing::warn!(client = ?client, user = ?short(u), "a login was refused: no such account");
            }
            (None, _) => tracing::warn!(client = ?client, "a client without a login was refused"),
        }
    }

    /// Takes a CONNECT whose login has been checked (`grant`).
    pub(crate) fn connect(&mut self, c: &Connect<'_>, grant: Grant, now: Instant) -> Connected {
        let v = c.version;
        let refuse =
            |code: u8| Connected::Refused(connack(v, false, refusal(v, code), Properties::default()));
        if c.properties.authentication_method.is_some() {
            return refuse(reason::BAD_AUTHENTICATION_METHOD);
        }
        if c.client_id.len() > self.limits.client_id_len {
            return refuse(reason::CLIENT_IDENTIFIER_NOT_VALID);
        }
        // An empty client id: MQTT 5 gets one assigned; 3.1.1 only with a clean session.
        let mut assigned = None;
        let client_id: Rc<str> = if c.client_id.is_empty() {
            if v == Version::V311 && !c.clean_start {
                return refuse(reason::CLIENT_IDENTIFIER_NOT_VALID);
            }
            let id: Rc<str> = format!("auto-{}", homesm_base::ids::secret(16)).into();
            assigned = Some(id.clone());
            id
        } else {
            c.client_id.into()
        };
        let existing = self.by_client.get(&*client_id).copied();
        let taking_over = existing
            .and_then(|sid| self.session_ref(sid))
            .is_some_and(|s| s.link.is_some());
        if self.connected >= self.limits.clients && !taking_over {
            return refuse(reason::SERVER_BUSY);
        }
        // The will, checked before anything changes.
        let will = match &c.will {
            None => None,
            Some(w) => {
                if w.properties.response_topic.is_some_and(|t| !topic::valid_name(t)) {
                    return refuse(reason::PROTOCOL_ERROR);
                }
                if !topic::valid_name(w.topic)
                    || !topic_fits(w.topic, &self.limits)
                    || w.topic.starts_with('$')
                {
                    return refuse(reason::NOT_AUTHORIZED);
                }
                if !grant.may_publish(w.topic) {
                    return refuse(reason::NOT_AUTHORIZED);
                }
                let mut forwarded = Vec::new();
                if v == Version::V5 && encode_forwardable(&w.properties, &mut forwarded).is_err() {
                    return refuse(reason::MALFORMED_PACKET);
                }
                let retain = w.retain && !(self.rules.refuse_retained_commands && is_command(w.topic));
                let Some(msg) = Message::new(w.topic, &forwarded, w.payload, w.qos, retain, None, None)
                else {
                    return refuse(reason::MALFORMED_PACKET);
                };
                Some((
                    msg,
                    w.properties.message_expiry_interval,
                    w.properties.will_delay_interval.unwrap_or(0),
                ))
            }
        };
        // Takeover: the connection that holds the session is told and closed.
        if let Some(sid) = existing {
            let old = self.session(sid).and_then(|s| s.link.take());
            if let Some(link) = old {
                link.kick.set(Some(reason::SESSION_TAKEN_OVER));
                link.notify.notify_one();
                self.connected = self.connected.saturating_sub(1);
                self.connection_lost(sid, false, now);
            }
        }
        let mut session_present = false;
        let sid = match self.by_client.get(&*client_id).copied() {
            Some(sid) if !c.clean_start => {
                session_present = true;
                sid
            }
            Some(sid) => {
                self.end_session(sid, now);
                self.new_session(client_id.clone(), v, now)
            }
            None => {
                self.make_room(now);
                self.new_session(client_id.clone(), v, now)
            }
        };
        let limits = self.limits.clone();
        let (expiry, capped) = match (v, c.properties.session_expiry_interval) {
            (Version::V5, e) => {
                let e = e.unwrap_or(0);
                (e.min(limits.session_expiry_max), e > limits.session_expiry_max)
            }
            // 3.1.1: a persistent session lasts as long as the broker allows.
            (Version::V311, _) if c.clean_start => (0, false),
            (Version::V311, _) => (limits.session_expiry_max, false),
        };
        // A keep alive above the broker's is lowered (MQTT 5 says so in
        // CONNACK); 0, no keep alive, is honoured, and TCP keep-alive on the
        // socket still finds a client that vanished.
        let keep_alive_fixed = v == Version::V5 && c.keep_alive > limits.keep_alive_max;
        let keep_alive = if keep_alive_fixed {
            limits.keep_alive_max
        } else {
            c.keep_alive.min(limits.keep_alive_max)
        };
        self.next_serial += 1;
        let serial = self.next_serial;
        let notify = Rc::new(Notify::new());
        let kick = Rc::new(Cell::new(None));
        let max_packet_in = grant.max_packet;
        let Some(s) = self.session(sid) else {
            return refuse(reason::SERVER_UNAVAILABLE);
        };
        s.version = v;
        s.grant = grant;
        s.expiry = expiry;
        s.gone_at = None;
        s.will_at = None;
        s.receive_max = c.properties.receive_maximum.unwrap_or(u16::MAX);
        s.max_packet = c.properties.maximum_packet_size.unwrap_or(u32::MAX);
        // Aliases belong to one connection (MQTT-3.3.2-7).
        s.alias_max = c.properties.topic_alias_maximum.unwrap_or(0).min(ALIASES_OUT);
        s.aliases_out.clear();
        s.will = will.map(|(msg, expiry, delay)| Will {
            msg: Rc::new(msg),
            delay,
            expiry,
        });
        s.link = Some(Link {
            serial,
            notify: notify.clone(),
            kick: kick.clone(),
        });
        self.connected += 1;
        if expiry > 0 {
            self.touch_session(&client_id);
        }
        let mut props = Properties::default();
        if v == Version::V5 {
            props.receive_maximum = Some(limits.receive_maximum);
            props.topic_alias_maximum = Some(limits.topic_aliases);
            props.maximum_packet_size = Some(max_packet_in);
            props.assigned_client_identifier = assigned.as_deref();
            if keep_alive_fixed {
                props.server_keep_alive = Some(keep_alive);
            }
            if capped {
                props.session_expiry_interval = Some(expiry);
            }
        }
        let connack = connack(v, session_present, 0, props);
        Connected::Accepted {
            sid,
            session_present,
            serial,
            notify,
            kick,
            connack,
            keep_alive,
        }
    }

    /// Ends the sessions offline longest until one more fits. With only
    /// connected ones there is nothing to end: their own limit holds them.
    fn make_room(&mut self, now: Instant) {
        while self.by_client.len() >= self.limits.sessions {
            let oldest = self
                .by_client
                .values()
                .filter_map(|&sid| Some((sid, self.session_ref(sid)?)))
                .filter(|(_, s)| s.link.is_none())
                .min_by_key(|(_, s)| s.gone_at)
                .map(|(sid, _)| sid);
            let Some(sid) = oldest else { return };
            self.end_session(sid, now);
        }
    }

    fn new_session(&mut self, client_id: Rc<str>, version: Version, now: Instant) -> SessionId {
        let s = Session {
            client_id: client_id.clone(),
            version,
            grant: Grant::all(0),
            link: None,
            subs: Vec::new(),
            retained_out: VecDeque::new(),
            queue: VecDeque::new(),
            queue_bytes: 0,
            inflight: VecDeque::new(),
            incoming: Vec::new(),
            next_pid: 0,
            expiry: 0,
            gone_at: Some(now),
            will: None,
            will_at: None,
            receive_max: u16::MAX,
            max_packet: u32::MAX,
            alias_max: 0,
            aliases_out: Vec::new(),
            dropped: 0,
        };
        let sid = match self.free.pop() {
            Some(sid) => {
                if let Some(slot) = self.sessions.get_mut(sid as usize) {
                    *slot = Some(s);
                }
                sid
            }
            None => {
                self.sessions.push(Some(s));
                u32::try_from(self.sessions.len() - 1).unwrap_or(u32::MAX)
            }
        };
        self.by_client.insert(client_id, sid);
        sid
    }

    /// Ends a session: its subscriptions go, and a will still waiting is published.
    fn end_session(&mut self, sid: SessionId, now: Instant) {
        let Some(s) = self.sessions.get_mut(sid as usize).and_then(Option::take) else {
            return;
        };
        for sub in &s.subs {
            self.tree.remove(&sub.filter, sub.group.as_deref(), sid);
        }
        self.by_client.remove(&*s.client_id);
        self.free.push(sid);
        if s.expiry > 0 {
            self.touch_session(&s.client_id);
        }
        if s.will_at.is_some()
            && let Some(w) = s.will
        {
            self.publish_will(w, now);
        }
    }

    /// The connection of a session ended. `serial` tells a connection that was
    /// taken over from the current one; `clean` is a DISCONNECT that asked for no will.
    pub(crate) fn disconnected(&mut self, sid: SessionId, serial: u64, clean: bool, now: Instant) {
        let Some(s) = self.session(sid) else { return };
        if s.link.as_ref().is_none_or(|l| l.serial != serial) {
            return;
        }
        s.link = None;
        self.connected = self.connected.saturating_sub(1);
        self.connection_lost(sid, clean, now);
    }

    fn connection_lost(&mut self, sid: SessionId, clean: bool, now: Instant) {
        let Some(s) = self.session(sid) else { return };
        s.gone_at = Some(now);
        s.retained_out.clear();
        // Offline sessions keep QoS 1 and 2 only.
        let before = s.queue.len();
        s.queue.retain(|q| q.qos != QoS::AtMostOnce);
        s.queue_bytes = s.queue.iter().map(|q| q.msg.size()).sum();
        let lost = before - s.queue.len();
        s.dropped += lost as u64;
        if clean {
            s.will = None;
        } else if let Some(w) = &s.will {
            let delay = w.delay.min(s.expiry);
            s.will_at = Some(now + Duration::from_secs(u64::from(delay)));
        }
        let ends = s.expiry == 0;
        self.stats.dropped += lost as u64;
        if ends {
            self.end_session(sid, now);
        } else {
            if let Some(id) = self.session_ref(sid).map(|s| s.client_id.clone()) {
                self.touch_session(&id);
            }
            self.housekeep_will(sid, now);
        }
    }

    /// Publishes a session's will when its time has come.
    fn housekeep_will(&mut self, sid: SessionId, now: Instant) {
        let Some(s) = self.session(sid) else { return };
        if s.will_at.is_some_and(|at| at <= now)
            && let Some(w) = s.will.take()
        {
            s.will_at = None;
            self.publish_will(w, now);
        }
    }

    fn publish_will(&mut self, w: Will, now: Instant) {
        let msg = match w.expiry {
            None => w.msg,
            Some(e) => {
                let m = &w.msg;
                let at = Some(now + Duration::from_secs(u64::from(e)));
                match Message::new(m.topic(), m.forwarded(), m.payload(), m.qos, m.retain, None, at) {
                    Some(m) => Rc::new(m),
                    None => return,
                }
            }
        };
        if msg.retain {
            self.retain(msg.clone());
        }
        self.route(msg, now);
    }

    /// Every second: wills whose delay passed, sessions that expired, retained
    /// messages that expired.
    pub(crate) fn tick(&mut self, now: Instant) {
        let due: Vec<SessionId> = self
            .sessions
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (i, s)))
            .filter(|(_, s)| {
                s.will_at.is_some_and(|at| at <= now)
                    || (s.link.is_none()
                        && s.gone_at.is_some_and(|g| {
                            now.saturating_duration_since(g).as_secs() >= u64::from(s.expiry)
                        }))
            })
            .filter_map(|(i, _)| u32::try_from(i).ok())
            .collect();
        for sid in due {
            self.housekeep_will(sid, now);
            let expired = self.session_ref(sid).is_some_and(|s| {
                s.link.is_none()
                    && s.gone_at
                        .is_some_and(|g| now.saturating_duration_since(g).as_secs() >= u64::from(s.expiry))
            });
            if expired {
                self.end_session(sid, now);
            }
        }
        let expired: Vec<Box<str>> = self
            .retained
            .iter()
            .filter(|r| r.0.remaining(now) == Some(0))
            .map(|r| r.0.topic().into())
            .collect();
        for t in expired {
            self.forget(&t);
        }
    }

    /// Stores, replaces or (with an empty payload) clears a retained message.
    fn retain(&mut self, msg: Rc<Message>) {
        // A client that repeats its state changes nothing, so it writes
        // nothing to the store either.
        if self
            .retained
            .get(msg.topic())
            .is_some_and(|old| old.0.keeps_the_same(&msg))
        {
            return;
        }
        let old = self.retained.take(msg.topic());
        if let Some(old) = &old {
            self.retained_bytes -= old.0.size();
        }
        let clears = msg.payload().is_empty();
        let full = self.retained.len() >= self.limits.retained
            || self.retained_bytes + msg.size() > self.limits.retained_bytes;
        if clears || full {
            if !clears {
                self.stats.refused += 1;
            }
            if old.is_some() {
                self.touch_topic(msg.topic());
            }
            return;
        }
        self.touch_topic(msg.topic());
        self.retained_bytes += msg.size();
        self.retained.insert(Retained(msg));
    }

    /// Puts a message in every matching session's queue.
    pub(crate) fn route(&mut self, msg: Rc<Message>, now: Instant) {
        let mut found = std::mem::take(&mut self.scratch);
        found.clear();
        {
            let sessions = &self.sessions;
            let online = |sid: SessionId| {
                sessions
                    .get(sid as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|s| s.link.is_some())
            };
            self.tree.matches(msg.topic(), &online, &mut found);
        }
        found.sort_by_key(|e| e.session);
        let mut i = 0;
        while i < found.len() {
            let sid = found.get(i).map_or(0, |e| e.session);
            let mut qos: Option<QoS> = None;
            let mut keep_retain = false;
            let mut ids: Vec<u32> = Vec::new();
            while let Some(e) = found.get(i).filter(|e| e.session == sid) {
                i += 1;
                if e.options.no_local && msg.from == Some(sid) {
                    continue;
                }
                let q = msg.qos.min(e.options.qos);
                qos = Some(qos.map_or(q, |old| old.max(q)));
                keep_retain |= e.options.retain_as_published;
                if e.id != 0 {
                    ids.push(e.id);
                }
            }
            if let Some(qos) = qos {
                let q = Queued {
                    msg: msg.clone(),
                    qos,
                    retain: keep_retain && msg.retain,
                    ids: ids.into_boxed_slice(),
                };
                self.enqueue(sid, q, now);
            }
        }
        self.scratch = found;
    }

    fn enqueue(&mut self, sid: SessionId, q: Queued, now: Instant) {
        let limits = &self.limits;
        let Some(s) = self.sessions.get_mut(sid as usize).and_then(Option::as_mut) else {
            return;
        };
        let online = s.link.is_some();
        if !online && q.qos == QoS::AtMostOnce {
            return;
        }
        if q.msg.remaining(now) == Some(0) {
            return;
        }
        let (max_n, max_b) = if online {
            (limits.queue_messages, limits.queue_bytes)
        } else {
            (limits.offline_messages, limits.offline_bytes)
        };
        if s.queue.len() >= max_n || s.queue_bytes + q.msg.size() > max_b {
            s.dropped += 1;
            self.stats.dropped += 1;
            return;
        }
        s.queue_bytes += q.msg.size();
        s.queue.push_back(q);
        if let Some(l) = &s.link {
            l.notify.notify_one();
        }
    }

    /// A PUBLISH from a client, its topic alias already resolved into `topic`.
    /// Returns the reason code for its acknowledgement, or `Err` with the reason
    /// to disconnect with.
    pub(crate) fn publish(
        &mut self,
        sid: SessionId,
        p: &Publish<'_>,
        topic_name: &str,
        now: Instant,
    ) -> Result<u8, u8> {
        let limits = &self.limits;
        if !p.properties.subscription_identifiers.is_empty() {
            return Err(reason::PROTOCOL_ERROR);
        }
        // A Response Topic is a topic name: no wildcards (MQTT-3.3.2-14).
        if p.properties.response_topic.is_some_and(|t| !topic::valid_name(t)) {
            return Err(reason::PROTOCOL_ERROR);
        }
        if !topic::valid_name(topic_name) || !topic_fits(topic_name, limits) {
            return Err(reason::TOPIC_NAME_INVALID);
        }
        let Some(s) = self.session_ref(sid) else {
            return Err(reason::UNSPECIFIED_ERROR);
        };
        let v5 = s.version == Version::V5;
        // A request of HomeSM's own modules: to the module role, not to subscribers.
        if topic_name == CONTROL && s.grant.local {
            let sent = self
                .control
                .as_ref()
                .is_some_and(|c| c.try_send(p.payload.to_vec()).is_ok());
            return Ok(if sent {
                reason::SUCCESS
            } else {
                reason::IMPLEMENTATION_SPECIFIC_ERROR
            });
        }
        if topic_name.starts_with('$') || !s.grant.may_publish(topic_name) {
            self.stats.refused += 1;
            return Ok(reason::NOT_AUTHORIZED);
        }
        let mut forwarded = Vec::new();
        if v5 && encode_forwardable(&p.properties, &mut forwarded).is_err() {
            return Err(reason::MALFORMED_PACKET);
        }
        let retain = p.retain && !(self.rules.refuse_retained_commands && is_command(topic_name));
        let Some(msg) = Message::new(
            topic_name,
            &forwarded,
            p.payload,
            p.qos,
            retain,
            Some(sid),
            expiry_of(&p.properties, now),
        ) else {
            return Err(reason::MALFORMED_PACKET);
        };
        let msg = Rc::new(msg);
        self.stats.received += 1;
        if retain {
            self.retain(msg.clone());
        }
        self.route(msg, now);
        Ok(reason::SUCCESS)
    }

    /// A SUBSCRIBE: the codes for its SUBACK, one per filter.
    pub(crate) fn subscribe(
        &mut self,
        sid: SessionId,
        sub: &Subscribe<'_>,
        now: Instant,
    ) -> Result<Vec<u8>, u8> {
        let id = match sub.properties.subscription_identifiers.as_slice() {
            [] => 0,
            [id] => *id,
            _ => return Err(reason::PROTOCOL_ERROR),
        };
        let limits = self.limits.clone();
        let mut codes = Vec::with_capacity(sub.filters.len());
        for f in &sub.filters {
            let Some(s) = self.session_ref(sid) else {
                return Err(reason::UNSPECIFIED_ERROR);
            };
            let v5 = s.version == Version::V5;
            let fail = |code: u8| if v5 { code } else { reason::v311::SUBSCRIBE_FAILURE };
            let (group, inner) = match topic::shared(f.filter) {
                None => (None, f.filter),
                Some(Ok(sh)) => (Some(sh.group), sh.filter),
                Some(Err(())) => {
                    codes.push(fail(reason::TOPIC_FILTER_INVALID));
                    continue;
                }
            };
            if group.is_some() && f.options.no_local {
                return Err(reason::PROTOCOL_ERROR);
            }
            if !topic::valid_filter(inner) || !topic_fits(f.filter, &limits) {
                codes.push(fail(reason::TOPIC_FILTER_INVALID));
                continue;
            }
            if !s.grant.may_subscribe(inner) || (inner.starts_with("$CONTROL") && !s.grant.local) {
                self.stats.refused += 1;
                codes.push(fail(reason::NOT_AUTHORIZED));
                continue;
            }
            let exists = s
                .subs
                .iter()
                .any(|x| *x.filter == *inner && x.group.as_deref() == group);
            if !exists && s.subs.len() >= limits.subscriptions {
                codes.push(fail(reason::QUOTA_EXCEEDED));
                continue;
            }
            self.tree.insert(
                inner,
                group,
                Entry {
                    session: sid,
                    options: f.options,
                    id,
                },
            );
            let Some(s) = self.session(sid) else {
                return Err(reason::UNSPECIFIED_ERROR);
            };
            if let Some(x) = s
                .subs
                .iter_mut()
                .find(|x| *x.filter == *inner && x.group.as_deref() == group)
            {
                x.options = f.options;
                x.id = id;
            } else {
                s.subs.push(Sub {
                    filter: inner.into(),
                    group: group.map(Into::into),
                    options: f.options,
                    id,
                });
            }
            if s.expiry > 0 {
                let id = s.client_id.clone();
                self.touch_session(&id);
            }
            codes.push(f.options.qos as u8);
            // Retained messages: never to a shared subscription; for retain
            // handling 1 only to a new one; never for 2.
            let send = group.is_none()
                && (f.options.retain_handling == 0 || (f.options.retain_handling == 1 && !exists));
            if send {
                self.queue_retained(sid, inner, f.options.qos, id, now);
            }
        }
        Ok(codes)
    }

    fn queue_retained(&mut self, sid: SessionId, filter: &str, qos: QoS, id: u32, now: Instant) {
        let live = |m: &Rc<Message>| m.remaining(now) != Some(0);
        // A filter without wildcards names one topic: looked up, not searched.
        let msgs: VecDeque<Rc<Message>> = if filter.contains(['+', '#']) {
            self.retained
                .iter()
                .map(|r| &r.0)
                .filter(|m| topic::matches(filter, m.topic()) && live(m))
                .cloned()
                .collect()
        } else {
            self.retained
                .get(filter)
                .map(|r| &r.0)
                .filter(|m| live(m))
                .cloned()
                .into_iter()
                .collect()
        };
        if msgs.is_empty() {
            return;
        }
        let Some(s) = self.session(sid) else { return };
        s.retained_out.push_back(RetainedBatch { msgs, qos, id });
        if let Some(l) = &s.link {
            l.notify.notify_one();
        }
    }

    /// An UNSUBSCRIBE: the codes for its UNSUBACK.
    pub(crate) fn unsubscribe(&mut self, sid: SessionId, u: &Unsubscribe<'_>) -> Vec<u8> {
        let mut codes = Vec::with_capacity(u.filters.len());
        for f in &u.filters {
            let (group, inner) = match topic::shared(f) {
                Some(Ok(sh)) => (Some(sh.group), sh.filter),
                _ => (None, *f),
            };
            let removed = self.tree.remove(inner, group, sid);
            if let Some(s) = self.session(sid) {
                s.subs
                    .retain(|x| !(*x.filter == *inner && x.group.as_deref() == group));
                if s.expiry > 0 {
                    let id = s.client_id.clone();
                    self.touch_session(&id);
                }
            }
            codes.push(if removed {
                reason::SUCCESS
            } else {
                reason::NO_SUBSCRIPTION_EXISTED
            });
        }
        codes
    }

    /// Writes what is waiting for a session into `out`, up to the write chunk:
    /// retained messages a subscription asked for first, then the queue, as far
    /// as the client's in-flight window allows.
    pub(crate) fn fill(&mut self, sid: SessionId, out: &mut Vec<u8>, now: Instant) {
        let limits = &self.limits;
        let Some(s) = self.sessions.get_mut(sid as usize).and_then(Option::as_mut) else {
            return;
        };
        let version = s.version;
        while out.len() < limits.write_chunk {
            while s.retained_out.front().is_some_and(|b| b.msgs.is_empty()) {
                s.retained_out.pop_front();
            }
            let from_retained = !s.retained_out.is_empty();
            let next_qos = match s.retained_out.front() {
                Some(b) => b.next_qos(),
                None => s.queue.front().map(|q| q.qos),
            };
            let Some(next_qos) = next_qos else { break };
            if next_qos != QoS::AtMostOnce && !s.inflight_room(limits) {
                break;
            }
            let q = if from_retained {
                s.retained_out.front_mut().and_then(RetainedBatch::take)
            } else {
                let q = s.queue.pop_front();
                if let Some(q) = &q {
                    s.queue_bytes -= q.msg.size();
                }
                q
            };
            let Some(q) = q else { break };
            let left = q.msg.remaining(now);
            if left == Some(0) {
                continue;
            }
            let pid = if q.qos == QoS::AtMostOnce { 0 } else { s.next_pid() };
            // A topic that has an alias goes by it; the first topics get one
            // while there is room.
            let full = q.msg.topic();
            let (topic_name, alias) = match s.aliases_out.iter().position(|t| **t == *full) {
                Some(i) => ("", u16::try_from(i + 1).ok()),
                None if s.aliases_out.len() < usize::from(s.alias_max) => {
                    s.aliases_out.push(full.into());
                    (full, u16::try_from(s.aliases_out.len()).ok())
                }
                None => (full, None),
            };
            let po = PublishOut {
                dup: false,
                qos: q.qos,
                retain: q.retain,
                topic: topic_name,
                packet_id: pid,
                payload: q.msg.payload(),
                forwarded: q.msg.forwarded(),
                message_expiry: left,
                subscription_ids: &q.ids,
                topic_alias: alias,
            };
            if mqtt::publish_len(&po, version) > s.max_packet as usize {
                s.dropped += 1;
                self.stats.dropped += 1;
                continue;
            }
            if mqtt::encode_publish(&po, version, out).is_err() {
                continue;
            }
            self.stats.sent += 1;
            if q.qos != QoS::AtMostOnce {
                s.inflight.push_back(Inflight {
                    pid,
                    q,
                    released: false,
                });
            }
        }
        // A queue that ran dry keeps little room: after a burst to many
        // subscribers each would keep room for its longest queue (32 bytes
        // an entry, 32 KiB for a thousand).
        if s.queue.is_empty() && s.queue.capacity() > IDLE_QUEUE {
            s.queue = VecDeque::new();
        }
    }

    /// After a session is resumed: every message still in flight again, with
    /// DUP, or its PUBREL (MQTT-4.4.0-1).
    pub(crate) fn resend(&mut self, sid: SessionId, out: &mut Vec<u8>, now: Instant) {
        let Some(s) = self.sessions.get_mut(sid as usize).and_then(Option::as_mut) else {
            return;
        };
        let version = s.version;
        for i in &s.inflight {
            if i.released {
                let _ = mqtt::encode(&Packet::PubRel(Ack::new(i.pid)), version, out);
                continue;
            }
            let po = PublishOut {
                dup: true,
                qos: i.q.qos,
                retain: i.q.retain,
                topic: i.q.msg.topic(),
                packet_id: i.pid,
                payload: i.q.msg.payload(),
                forwarded: i.q.msg.forwarded(),
                message_expiry: i.q.msg.remaining(now).filter(|&l| l > 0),
                subscription_ids: &i.q.ids,
                topic_alias: None,
            };
            let _ = mqtt::encode_publish(&po, version, out);
        }
    }

    /// PUBACK from the client.
    pub(crate) fn puback(&mut self, sid: SessionId, pid: u16) {
        if let Some(s) = self.session(sid) {
            s.inflight
                .retain(|i| !(i.pid == pid && i.q.qos == QoS::AtLeastOnce));
        }
    }

    /// PUBREC from the client: the PUBREL to answer with, if any.
    pub(crate) fn pubrec(&mut self, sid: SessionId, pid: u16, code: u8) -> Option<Ack<'static>> {
        let s = self.session(sid)?;
        let Some(at) = s
            .inflight
            .iter()
            .position(|i| i.pid == pid && i.q.qos == QoS::ExactlyOnce)
        else {
            return Some(Ack {
                packet_id: pid,
                code: reason::PACKET_IDENTIFIER_NOT_FOUND,
                properties: Properties::default(),
            });
        };
        if code >= 0x80 {
            s.inflight.remove(at);
            return None;
        }
        if let Some(i) = s.inflight.get_mut(at) {
            i.released = true;
        }
        Some(Ack::new(pid))
    }

    /// PUBCOMP from the client.
    pub(crate) fn pubcomp(&mut self, sid: SessionId, pid: u16) {
        if let Some(s) = self.session(sid) {
            s.inflight.retain(|i| !(i.pid == pid && i.released));
        }
    }

    /// A QoS 2 PUBLISH from the client: true when it is new (to be delivered),
    /// false for a resend of one waiting for PUBREL. `Err` when the client sent
    /// more than the broker's receive maximum.
    pub(crate) fn incoming_qos2(&mut self, sid: SessionId, pid: u16) -> Result<bool, u8> {
        let max = usize::from(self.limits.receive_maximum);
        let Some(s) = self.session(sid) else {
            return Err(reason::UNSPECIFIED_ERROR);
        };
        if s.incoming.contains(&pid) {
            return Ok(false);
        }
        if s.incoming.len() >= max {
            return Err(reason::RECEIVE_MAXIMUM_EXCEEDED);
        }
        s.incoming.push(pid);
        Ok(true)
    }

    /// PUBREL from the client: true when the packet id was waiting.
    pub(crate) fn pubrel(&mut self, sid: SessionId, pid: u16) -> bool {
        let Some(s) = self.session(sid) else { return false };
        let before = s.incoming.len();
        s.incoming.retain(|&p| p != pid);
        s.incoming.len() != before
    }

    /// A DISCONNECT that changes the session expiry (MQTT 5). `Err` when the
    /// CONNECT had none and this asks for one (MQTT-3.14.2-2).
    pub(crate) fn set_expiry_on_disconnect(&mut self, sid: SessionId, expiry: u32) -> Result<(), u8> {
        let max = self.limits.session_expiry_max;
        let Some(s) = self.session(sid) else { return Ok(()) };
        if s.expiry == 0 && expiry > 0 {
            return Err(reason::PROTOCOL_ERROR);
        }
        s.expiry = expiry.min(max);
        Ok(())
    }

    /// Clears a retained message (the module's "forget").
    pub(crate) fn forget(&mut self, topic_name: &str) -> bool {
        match self.retained.take(topic_name) {
            Some(r) => {
                self.retained_bytes -= r.0.size();
                self.touch_topic(topic_name);
                true
            }
            None => false,
        }
    }

    /// Replaces the accounts. A client logged in with an account that is gone
    /// or changed is disconnected (administrative action), so its next login
    /// is checked against the new one. The count of clients disconnected.
    pub(crate) fn set_accounts(&mut self, accounts: Accounts) -> usize {
        let mut kicked = 0;
        for s in self.sessions.iter().flatten() {
            let (Some(user), Some(l)) = (s.grant.user.as_deref(), &s.link) else {
                continue;
            };
            if !self.accounts.same(&accounts, user) {
                l.kick.set(Some(reason::ADMINISTRATIVE_ACTION));
                l.notify.notify_one();
                kicked += 1;
            }
        }
        self.accounts = accounts;
        kicked
    }

    /// A message the broker itself publishes, such as an answer on the
    /// control topic: to the subscribers, never retained.
    pub(crate) fn publish_own(&mut self, topic_name: &str, payload: &[u8], now: Instant) {
        if let Some(m) = Message::new(topic_name, &[], payload, QoS::AtMostOnce, false, None, None) {
            self.route(Rc::new(m), now);
        }
    }

    /// Ends every connection with `code`, as the broker stops.
    pub(crate) fn kick_all(&mut self, code: u8) {
        for s in self.sessions.iter().flatten() {
            if let Some(l) = &s.link {
                l.kick.set(Some(code));
                l.notify.notify_one();
            }
        }
    }
}

/// Seconds since 1970, for what the store keeps across restarts.
pub(crate) fn wall_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl State {
    fn touch_session(&mut self, client_id: &Rc<str>) {
        if self.journaling {
            self.dirty_sessions.insert(client_id.clone());
        }
    }

    fn touch_topic(&mut self, t: &str) {
        if self.journaling {
            self.dirty_topics.insert(t.into());
        }
    }

    /// From now on, changes are kept for the store.
    pub(crate) fn start_journal(&mut self) {
        self.journaling = true;
    }

    fn retained_record(m: &Message, wall: u64, now: Instant) -> Record<'_> {
        let expires_at = m.remaining(now).map_or(0, |left| wall + u64::from(left));
        Record::Retained {
            topic: m.topic(),
            qos: m.qos,
            expires_at,
            forwarded: m.forwarded(),
            payload: m.payload(),
        }
    }

    fn session_record(s: &Session, wall: u64, now: Instant) -> Record<'_> {
        let gone_at = match s.gone_at {
            Some(g) if s.link.is_none() => wall.saturating_sub(now.saturating_duration_since(g).as_secs()),
            _ => wall,
        };
        Record::Session(StoredSession {
            client_id: &s.client_id,
            version: s.version,
            expiry: s.expiry,
            gone_at,
            subs: s
                .subs
                .iter()
                .map(|x| StoredSub {
                    filter: &x.filter,
                    group: x.group.as_deref(),
                    options: x.options,
                    id: x.id,
                })
                .collect(),
        })
    }

    /// Writes what changed since the last call as records, and forgets it.
    pub(crate) fn journal(&mut self, wall: u64, now: Instant, out: &mut Vec<u8>) {
        for t in std::mem::take(&mut self.dirty_topics) {
            match self.retained.get(&*t) {
                Some(r) => store::encode(&State::retained_record(&r.0, wall, now), out),
                None => store::encode(&Record::Unretained { topic: &t }, out),
            }
        }
        for id in std::mem::take(&mut self.dirty_sessions) {
            let s = self
                .by_client
                .get(&id)
                .and_then(|&sid| self.session_ref(sid))
                .filter(|s| s.expiry > 0);
            match s {
                Some(s) => store::encode(&State::session_record(s, wall, now), out),
                None => store::encode(&Record::NoSession { client_id: &id }, out),
            }
        }
    }

    /// Every retained message and persistent session, for a fresh store file.
    pub(crate) fn snapshot(&mut self, wall: u64, now: Instant, out: &mut Vec<u8>) {
        self.dirty_topics.clear();
        self.dirty_sessions.clear();
        for r in &self.retained {
            store::encode(&State::retained_record(&r.0, wall, now), out);
        }
        for s in self.sessions.iter().flatten().filter(|s| s.expiry > 0) {
            store::encode(&State::session_record(s, wall, now), out);
        }
    }

    /// Puts back one record read from the store as the broker starts.
    pub(crate) fn restore(&mut self, rec: Record<'_>, wall: u64, now: Instant) {
        match rec {
            Record::Retained {
                topic,
                qos,
                expires_at,
                forwarded,
                payload,
            } => {
                let expires = match expires_at {
                    0 => None,
                    at if at <= wall => {
                        self.forget(topic);
                        return;
                    }
                    at => Some(now + Duration::from_secs(at - wall)),
                };
                if let Some(m) = Message::new(topic, forwarded, payload, qos, true, None, expires) {
                    self.retain(Rc::new(m));
                }
            }
            Record::Unretained { topic } => {
                self.forget(topic);
            }
            Record::Session(s) => {
                if let Some(&sid) = self.by_client.get(s.client_id) {
                    self.end_session(sid, now);
                }
                let gone = now
                    .checked_sub(Duration::from_secs(wall.saturating_sub(s.gone_at)))
                    .unwrap_or(now);
                self.make_room(now);
                let sid = self.new_session(s.client_id.into(), s.version, now);
                for sub in &s.subs {
                    self.tree.insert(
                        sub.filter,
                        sub.group,
                        Entry {
                            session: sid,
                            options: sub.options,
                            id: sub.id,
                        },
                    );
                }
                if let Some(x) = self.session(sid) {
                    x.expiry = s.expiry;
                    x.gone_at = Some(gone);
                    x.subs = s
                        .subs
                        .iter()
                        .map(|y| Sub {
                            filter: y.filter.into(),
                            group: y.group.map(Into::into),
                            options: y.options,
                            id: y.id,
                        })
                        .collect();
                }
            }
            Record::NoSession { client_id } => {
                if let Some(&sid) = self.by_client.get(client_id) {
                    self.end_session(sid, now);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_mqtt::{SubOptions, SubscribeFilter};

    fn state() -> State {
        State::new(
            Limits::default(),
            Rules {
                anonymous: true,
                ..Rules::default()
            },
            Accounts::default(),
        )
    }

    fn connect<'a>(id: &'a str, version: Version, clean: bool) -> Connect<'a> {
        Connect {
            version,
            clean_start: clean,
            keep_alive: 60,
            properties: Properties::default(),
            client_id: id,
            will: None,
            username: None,
            password: None,
        }
    }

    fn accept(st: &mut State, c: &Connect<'_>, now: Instant) -> (SessionId, u64, bool) {
        match st.connect(c, Grant::all(256 * 1024), now) {
            Connected::Accepted {
                sid,
                serial,
                session_present,
                ..
            } => (sid, serial, session_present),
            Connected::Refused(_) => panic!("refused"),
        }
    }

    fn sub(st: &mut State, sid: SessionId, filter: &str, qos: QoS, now: Instant) -> Vec<u8> {
        let s = Subscribe {
            packet_id: 1,
            properties: Properties::default(),
            filters: vec![SubscribeFilter {
                filter,
                options: SubOptions::qos(qos),
            }],
        };
        st.subscribe(sid, &s, now).unwrap()
    }

    fn publish<'a>(t: &'a str, payload: &'a [u8], qos: QoS, retain: bool) -> Publish<'a> {
        Publish {
            dup: false,
            qos,
            retain,
            topic: t,
            packet_id: if qos == QoS::AtMostOnce { 0 } else { 1 },
            properties: Properties::default(),
            payload,
        }
    }

    fn drain(st: &mut State, sid: SessionId, now: Instant) -> Vec<(String, Vec<u8>, QoS, bool)> {
        let mut out = Vec::new();
        st.fill(sid, &mut out, now);
        let version = st.session_ref(sid).unwrap().version;
        let mut got = Vec::new();
        let mut at = 0;
        while at < out.len() {
            let n = mqtt::frame_len(&out[at..], usize::MAX).unwrap().unwrap();
            if let Packet::Publish(p) = mqtt::decode(&out[at..at + n], Some(version)).unwrap() {
                got.push((p.topic.to_owned(), p.payload.to_vec(), p.qos, p.retain));
            }
            at += n;
        }
        got
    }

    #[test]
    fn refused_logins_are_counted_and_logged_once_a_minute() {
        let start = Instant::now();
        let mut st = state();
        for i in 0..3 {
            st.login_refused(Some("nobody"), "plug", start + Duration::from_secs(i));
        }
        assert_eq!(st.stats.refused, 3);
        assert_eq!(st.refusal_logged.get(), Some(start));
        let later = start + REFUSAL_LOGGED_EVERY;
        st.login_refused(None, "plug", later);
        assert_eq!(st.refusal_logged.get(), Some(later));
    }

    #[test]
    fn a_retained_message_repeated_writes_nothing_to_the_store() {
        let now = Instant::now();
        let mut st = state();
        st.start_journal();
        let (a, _, _) = accept(&mut st, &connect("a", Version::V5, true), now);
        let written = |st: &mut State, p: &Publish<'_>| {
            st.publish(a, p, p.topic, now).unwrap();
            let mut out = Vec::new();
            st.journal(100, now, &mut out);
            !out.is_empty()
        };
        let on = publish("lamp/state", b"on", QoS::AtMostOnce, true);
        assert!(written(&mut st, &on));
        assert!(!written(&mut st, &on), "the same again");
        assert!(written(
            &mut st,
            &publish("lamp/state", b"off", QoS::AtMostOnce, true)
        ));
        assert!(written(
            &mut st,
            &publish("lamp/state", b"off", QoS::AtLeastOnce, true)
        ));
        // One that expires begins its time again.
        let mut timed = publish("lamp/state", b"off", QoS::AtLeastOnce, true);
        timed.properties.message_expiry_interval = Some(60);
        assert!(written(&mut st, &timed));
        assert!(written(&mut st, &timed));
        // Cleared once; a topic that holds nothing has nothing to clear.
        let clear = publish("lamp/state", b"", QoS::AtMostOnce, true);
        assert!(written(&mut st, &clear));
        assert!(!written(&mut st, &clear));
        assert_eq!(st.retained_count(), (0, 0));
    }

    #[test]
    fn sessions_past_the_limit_end_the_one_offline_longest() {
        let start = Instant::now();
        let mut st = state();
        st.limits.sessions = 3;
        let mut records = Vec::new();
        st.start_journal();
        // A client that comes with a new id each time and keeps its session.
        for i in 0..5u64 {
            let now = start + Duration::from_secs(i);
            let id = format!("random-{i}");
            let (sid, serial, _) = accept(&mut st, &connect(&id, Version::V311, false), now);
            sub(&mut st, sid, "#", QoS::AtLeastOnce, now);
            st.disconnected(sid, serial, true, now);
            st.journal(100 + i, now, &mut records);
        }
        assert_eq!((st.sessions(), st.subscriptions()), (3, 3));
        let now = start + Duration::from_secs(5);
        let (_, _, present) = accept(&mut st, &connect("random-4", Version::V311, false), now);
        assert!(present, "the newest is kept");
        let (_, _, present) = accept(&mut st, &connect("random-0", Version::V311, false), now);
        assert!(!present, "the oldest ended");

        // A store with more sessions than the limit is cut to it as it is read.
        let mut again = state();
        again.limits.sessions = 2;
        let mut at = 0;
        while at < records.len() {
            let len = u32::from_le_bytes(records[at..at + 4].try_into().unwrap()) as usize;
            let rec = store::decode(&records[at + 8..at + 8 + len]).unwrap();
            again.restore(rec, 105, now);
            at += 8 + len;
        }
        assert_eq!((again.sessions(), again.subscriptions()), (2, 2));
        assert!(again.by_client.contains_key("random-4") && again.by_client.contains_key("random-3"));
    }

    #[test]
    fn a_message_reaches_each_subscriber_once_at_the_highest_qos() {
        let now = Instant::now();
        let mut st = state();
        let (a, _, _) = accept(&mut st, &connect("a", Version::V5, true), now);
        let (b, _, _) = accept(&mut st, &connect("b", Version::V311, true), now);
        sub(&mut st, a, "x/#", QoS::AtMostOnce, now);
        sub(&mut st, a, "x/+", QoS::AtLeastOnce, now);
        sub(&mut st, b, "x/y", QoS::ExactlyOnce, now);
        st.publish(b, &publish("x/y", b"1", QoS::AtLeastOnce, false), "x/y", now)
            .unwrap();
        assert_eq!(
            drain(&mut st, a, now),
            vec![("x/y".into(), b"1".to_vec(), QoS::AtLeastOnce, false)]
        );
        assert_eq!(
            drain(&mut st, b, now),
            vec![("x/y".into(), b"1".to_vec(), QoS::AtLeastOnce, false)]
        );
    }

    #[test]
    fn retained_messages_are_kept_replaced_cleared_and_sent_to_new_subscriptions() {
        let now = Instant::now();
        let mut st = state();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        st.publish(
            p,
            &publish("hall/temp", b"21", QoS::AtMostOnce, true),
            "hall/temp",
            now,
        )
        .unwrap();
        st.publish(
            p,
            &publish("hall/temp", b"22", QoS::AtMostOnce, true),
            "hall/temp",
            now,
        )
        .unwrap();
        st.publish(
            p,
            &publish("hall/hum", b"40", QoS::AtMostOnce, true),
            "hall/hum",
            now,
        )
        .unwrap();
        st.publish(
            p,
            &publish("hall/hum", b"", QoS::AtMostOnce, true),
            "hall/hum",
            now,
        )
        .unwrap();
        assert_eq!(st.retained_count().0, 1);
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "hall/#", QoS::AtLeastOnce, now);
        assert_eq!(
            drain(&mut st, s, now),
            vec![("hall/temp".into(), b"22".to_vec(), QoS::AtMostOnce, true)]
        );
    }

    #[test]
    fn retained_commands_are_passed_on_but_not_kept() {
        let now = Instant::now();
        let mut st = state();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "#", QoS::AtMostOnce, now);
        st.publish(
            p,
            &publish(
                "zigbee2mqtt/lamp/set",
                b"{\"state\":\"ON\"}",
                QoS::AtMostOnce,
                true,
            ),
            "zigbee2mqtt/lamp/set",
            now,
        )
        .unwrap();
        assert_eq!(drain(&mut st, s, now).len(), 1);
        assert_eq!(st.retained_count().0, 0);
    }

    #[test]
    fn many_retained_messages_wait_as_pointers_and_go_out_a_chunk_at_a_time() {
        let now = Instant::now();
        let mut st = state();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let payload = vec![b'x'; 640];
        for i in 0..2000 {
            let t = format!("homeassistant/sensor/d{i}/config");
            st.publish(p, &publish(&t, &payload, QoS::AtMostOnce, true), &t, now)
                .unwrap();
        }
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "homeassistant/#", QoS::AtMostOnce, now);
        let mut total = 0;
        loop {
            let got = drain(&mut st, s, now).len();
            if got == 0 {
                break;
            }
            assert!(
                got <= Limits::default().write_chunk / 600 + 1,
                "one chunk at a time: {got}"
            );
            total += got;
        }
        assert_eq!(total, 2000);
    }

    #[test]
    fn a_persistent_session_keeps_qos1_while_offline_and_drops_qos0() {
        let now = Instant::now();
        let mut st = state();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let (s, serial, _) = accept(&mut st, &connect("s", Version::V311, false), now);
        sub(&mut st, s, "a", QoS::AtLeastOnce, now);
        st.disconnected(s, serial, false, now);
        st.publish(p, &publish("a", b"0", QoS::AtMostOnce, false), "a", now)
            .unwrap();
        st.publish(p, &publish("a", b"1", QoS::AtLeastOnce, false), "a", now)
            .unwrap();
        let (s2, _, present) = accept(&mut st, &connect("s", Version::V311, false), now);
        assert_eq!(s2, s);
        assert!(present);
        assert_eq!(
            drain(&mut st, s, now),
            vec![("a".into(), b"1".to_vec(), QoS::AtLeastOnce, false)]
        );
    }

    #[test]
    fn a_clean_session_ends_with_its_connection() {
        let now = Instant::now();
        let mut st = state();
        let (s, serial, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "a", QoS::AtLeastOnce, now);
        st.disconnected(s, serial, true, now);
        assert_eq!(st.sessions(), 0);
        assert_eq!(st.subscriptions(), 0);
    }

    #[test]
    fn a_will_goes_out_when_the_connection_is_lost_and_not_after_a_disconnect() {
        let now = Instant::now();
        let mut st = state();
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "tele/+/LWT", QoS::AtMostOnce, now);
        let mut c = connect("plug", Version::V311, true);
        c.will = Some(mqtt::Will {
            qos: QoS::AtMostOnce,
            retain: true,
            properties: Properties::default(),
            topic: "tele/plug/LWT",
            payload: b"Offline",
        });
        let (p, serial, _) = accept(&mut st, &c, now);
        st.disconnected(p, serial, false, now);
        assert_eq!(
            drain(&mut st, s, now),
            vec![(
                "tele/plug/LWT".into(),
                b"Offline".to_vec(),
                QoS::AtMostOnce,
                false
            )]
        );
        assert_eq!(st.retained_count().0, 1, "a retained will is kept");
        let (p, serial, _) = accept(&mut st, &c, now);
        st.disconnected(p, serial, true, now);
        assert!(drain(&mut st, s, now).is_empty());
    }

    #[test]
    fn a_will_delay_waits_and_a_reconnection_cancels_it() {
        let now = Instant::now();
        let mut st = state();
        let (s, _, _) = accept(&mut st, &connect("s", Version::V5, true), now);
        sub(&mut st, s, "w", QoS::AtMostOnce, now);
        let mut c = connect("d", Version::V5, false);
        c.properties.session_expiry_interval = Some(60);
        c.will = Some(mqtt::Will {
            qos: QoS::AtMostOnce,
            retain: false,
            properties: Properties {
                will_delay_interval: Some(10),
                ..Properties::default()
            },
            topic: "w",
            payload: b"gone",
        });
        let (d, serial, _) = accept(&mut st, &c, now);
        st.disconnected(d, serial, false, now);
        st.tick(now + Duration::from_secs(5));
        assert!(drain(&mut st, s, now).is_empty());
        let (d, serial, present) = accept(&mut st, &c, now + Duration::from_secs(6));
        assert!(present);
        st.tick(now + Duration::from_secs(20));
        assert!(drain(&mut st, s, now).is_empty(), "the reconnection cancelled it");
        st.disconnected(d, serial, false, now + Duration::from_secs(21));
        st.tick(now + Duration::from_secs(32));
        assert_eq!(drain(&mut st, s, now).len(), 1);
    }

    #[test]
    fn a_takeover_kicks_the_old_connection() {
        let now = Instant::now();
        let mut st = state();
        // A session that outlives its connection is resumed by the new one.
        let mut c = connect("x", Version::V5, false);
        c.properties.session_expiry_interval = Some(60);
        let Connected::Accepted {
            kick, serial: old, ..
        } = st.connect(&c, Grant::all(1024), now)
        else {
            panic!()
        };
        let (sid, serial, present) = accept(&mut st, &c, now);
        assert!(present);
        assert_eq!(kick.get(), Some(reason::SESSION_TAKEN_OVER));
        assert_eq!(st.connected, 1);
        // The old connection's end changes nothing now.
        st.disconnected(sid, old, false, now);
        assert_eq!(st.connected, 1);
        assert!(serial != old);
        // A session that ends with its connection starts afresh.
        let (_, _, present) = accept(&mut st, &connect("y", Version::V5, false), now);
        assert!(!present);
        let (_, _, present) = accept(&mut st, &connect("y", Version::V5, false), now);
        assert!(!present, "expiry 0: the takeover ended it");
    }

    #[test]
    fn qos1_and_qos2_flows_free_the_window() {
        let now = Instant::now();
        let limits = Limits {
            inflight: 2,
            ..Limits::default()
        };
        let mut st = State::new(limits, Rules::default(), Accounts::default());
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "a", QoS::ExactlyOnce, now);
        for i in 0..3u8 {
            st.publish(p, &publish("a", &[i], QoS::ExactlyOnce, false), "a", now)
                .unwrap();
        }
        assert_eq!(drain(&mut st, s, now).len(), 2, "the window holds two");
        assert_eq!(drain(&mut st, s, now).len(), 0);
        assert_eq!(st.pubrec(s, 1, 0), Some(Ack::new(1)));
        st.pubcomp(s, 1);
        assert_eq!(drain(&mut st, s, now).len(), 1);
        assert_eq!(
            st.pubrec(s, 99, 0).map(|a| a.code),
            Some(reason::PACKET_IDENTIFIER_NOT_FOUND)
        );
    }

    #[test]
    fn incoming_qos2_is_delivered_once_and_bounded() {
        let now = Instant::now();
        let limits = Limits {
            receive_maximum: 2,
            ..Limits::default()
        };
        let mut st = State::new(limits, Rules::default(), Accounts::default());
        let (p, _, _) = accept(&mut st, &connect("p", Version::V5, true), now);
        assert_eq!(st.incoming_qos2(p, 5), Ok(true));
        assert_eq!(st.incoming_qos2(p, 5), Ok(false));
        assert_eq!(st.incoming_qos2(p, 6), Ok(true));
        assert_eq!(st.incoming_qos2(p, 7), Err(reason::RECEIVE_MAXIMUM_EXCEEDED));
        assert!(st.pubrel(p, 5));
        assert!(!st.pubrel(p, 5));
    }

    #[test]
    fn no_local_and_subscription_identifiers_follow_mqtt5() {
        let now = Instant::now();
        let mut st = state();
        let (a, _, _) = accept(&mut st, &connect("a", Version::V5, true), now);
        let s = Subscribe {
            packet_id: 1,
            properties: Properties {
                subscription_identifiers: vec![42],
                ..Properties::default()
            },
            filters: vec![SubscribeFilter {
                filter: "t",
                options: SubOptions {
                    qos: QoS::AtMostOnce,
                    no_local: true,
                    retain_as_published: false,
                    retain_handling: 0,
                },
            }],
        };
        st.subscribe(a, &s, now).unwrap();
        st.publish(a, &publish("t", b"mine", QoS::AtMostOnce, false), "t", now)
            .unwrap();
        let mut out = Vec::new();
        st.fill(a, &mut out, now);
        assert!(out.is_empty(), "no local");
        let (b, _, _) = accept(&mut st, &connect("b", Version::V5, true), now);
        st.publish(b, &publish("t", b"theirs", QoS::AtMostOnce, false), "t", now)
            .unwrap();
        st.fill(a, &mut out, now);
        let Ok(Packet::Publish(p)) = mqtt::decode(&out, Some(Version::V5)) else {
            panic!()
        };
        assert_eq!(p.properties.subscription_identifiers, vec![42]);
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let now = Instant::now();
        let limits = Limits {
            queue_messages: 3,
            ..Limits::default()
        };
        let mut st = State::new(limits, Rules::default(), Accounts::default());
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "a", QoS::AtMostOnce, now);
        for _ in 0..5 {
            st.publish(p, &publish("a", b"x", QoS::AtMostOnce, false), "a", now)
                .unwrap();
        }
        assert_eq!(st.session_ref(s).unwrap().dropped, 2);
        assert_eq!(drain(&mut st, s, now).len(), 3);
    }

    #[test]
    fn a_queue_that_ran_dry_gives_its_room_back() {
        let now = Instant::now();
        let mut st = state();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        let (s, _, _) = accept(&mut st, &connect("s", Version::V311, true), now);
        sub(&mut st, s, "a", QoS::AtMostOnce, now);
        for _ in 0..1000 {
            st.publish(p, &publish("a", b"x", QoS::AtMostOnce, false), "a", now)
                .unwrap();
        }
        assert!(st.session_ref(s).unwrap().queue.capacity() >= 1000);
        assert_eq!(drain(&mut st, s, now).len(), 1000);
        assert!(st.session_ref(s).unwrap().queue.capacity() <= IDLE_QUEUE);
    }

    #[test]
    fn permissions_refuse_publishes_and_subscriptions() {
        let now = Instant::now();
        let mut st = state();
        let cfg = crate::auth::AccountConfig {
            name: "z".into(),
            password: crate::auth::sha256_secret(b"p"),
            publish: vec!["zigbee2mqtt/#".into()],
            subscribe: vec!["zigbee2mqtt/+/set".into()],
            max_packet: None,
            note: String::new(),
        };
        let acc = crate::auth::Account::from_config(&cfg).unwrap();
        let grant = Grant::for_account(&acc, "c", 1024, 2048);
        let Connected::Accepted { sid, .. } = st.connect(&connect("c", Version::V5, true), grant, now) else {
            panic!()
        };
        assert_eq!(
            st.publish(
                sid,
                &publish("other", b"x", QoS::AtLeastOnce, false),
                "other",
                now
            ),
            Ok(reason::NOT_AUTHORIZED)
        );
        assert_eq!(
            st.publish(
                sid,
                &publish("zigbee2mqtt/x", b"x", QoS::AtLeastOnce, false),
                "zigbee2mqtt/x",
                now
            ),
            Ok(0)
        );
        assert_eq!(
            sub(&mut st, sid, "zigbee2mqtt/#", QoS::AtMostOnce, now),
            vec![reason::NOT_AUTHORIZED]
        );
        assert_eq!(
            sub(&mut st, sid, "zigbee2mqtt/lamp/set", QoS::AtMostOnce, now),
            vec![0]
        );
    }

    #[test]
    fn the_journal_brings_back_retained_messages_and_persistent_sessions() {
        let now = Instant::now();
        let wall = 1_800_000_000;
        let mut st = state();
        st.start_journal();
        let (p, _, _) = accept(&mut st, &connect("p", Version::V311, true), now);
        st.publish(p, &publish("keep", b"1", QoS::AtLeastOnce, true), "keep", now)
            .unwrap();
        st.publish(p, &publish("gone", b"1", QoS::AtMostOnce, true), "gone", now)
            .unwrap();
        st.publish(p, &publish("gone", b"", QoS::AtMostOnce, true), "gone", now)
            .unwrap();
        let (s, serial, _) = accept(&mut st, &connect("s", Version::V311, false), now);
        sub(&mut st, s, "keep/#", QoS::AtLeastOnce, now);
        st.disconnected(s, serial, true, now);
        let mut out = Vec::new();
        st.journal(wall, now, &mut out);
        let mut again = Vec::new();
        st.journal(wall, now, &mut again);
        assert!(again.is_empty(), "each change once");

        let mut back = state();
        let mut at = 0;
        while at < out.len() {
            let len = u32::from_le_bytes(out[at..at + 4].try_into().unwrap()) as usize;
            let rec = store::decode(&out[at + 8..at + 8 + len]).unwrap();
            back.restore(rec, wall, now);
            at += 8 + len;
        }
        assert_eq!(back.retained_count().0, 1);
        assert_eq!(back.sessions(), 1);
        assert_eq!(back.subscriptions(), 1);
        let (s2, _, present) = accept(&mut back, &connect("s", Version::V311, false), now);
        assert!(present);
        assert_eq!(drain(&mut back, s2, now).len(), 0);
        let (p2, _, _) = accept(&mut back, &connect("p", Version::V311, true), now);
        back.publish(
            p2,
            &publish("keep/x", b"2", QoS::AtLeastOnce, false),
            "keep/x",
            now,
        )
        .unwrap();
        assert_eq!(drain(&mut back, s2, now).len(), 1, "the subscription came back");
    }

    #[test]
    fn the_session_limit_is_kept_but_a_takeover_gets_in() {
        let now = Instant::now();
        let limits = Limits {
            clients: 1,
            ..Limits::default()
        };
        let mut st = State::new(limits, Rules::default(), Accounts::default());
        accept(&mut st, &connect("a", Version::V311, true), now);
        assert!(matches!(
            st.connect(&connect("b", Version::V311, true), Grant::all(1), now),
            Connected::Refused(_)
        ));
        accept(&mut st, &connect("a", Version::V311, true), now);
    }
}
