//! Chat on one event connection (docs/contracts/api.md, "The event
//! connection"): the
//! topics `chats`, `chat_count` and `chat:<cv>`, a subscription with
//! `since`, the client ops `resync` and `typing`, and what waits for the
//! connection beside the bus. `ws.rs` holds one [`Conn`] and calls it from
//! its loop; its other topics are not changed.
//!
//! - Each topic is asked through the one function (`may::may`, through
//!   `sync::live_state` and `live::overview_state`): a person's session, chat
//!   on, and for `chat:<cv>` a member. A refusal is the topic's error frame
//!   (`forbidden`, `chat_off`, `not_member`).
//! - The state of `chat:<cv>`, and what `since` and `resync` ask, is always
//!   read from the disk (E8), off the connection's task. Meanwhile at most
//!   [`HELD`] changes of that topic are held and sent after it; beyond that,
//!   that topic alone is told to load again.
//! - A change goes out as the frame made for this connection's person when
//!   it is the next number, from the bus or, for a change in the pointer
//!   form, from beside it (`Side::take_large`); a number missing before it,
//!   or a pointer whose frame did not wait there, is read from the disk from
//!   the last number sent, as a `resync` is answered, so that the page sees
//!   no hole.
//! - A writing mark is passed at most once in [`TYPING_EVERY_MS`] from a
//!   person for a conversation (`live::Registry::typing`), only from a
//!   connection that holds it, in one of at most 20 people, between people
//!   who show their marks; nothing of it is kept.
//! - A page in panel mode opens the connection with `?panel=pn_…`
//!   ([`AtPanel`]): it holds conversations, and chat passes no writing
//!   mark from it and sends it no alert, clear, overview or count.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};

use super::conversations::cv_id;
use super::header::SEEN_UP_TO;
use super::inbox::{CHATS, COUNT};
use super::live::{Change, Hold, Side, Text};
use super::may::{self, Act, Asker};
use super::sync::{self, Live};

/// Changes of one topic held while its state is read from the disk.
pub const HELD: usize = 64;
/// A writing mark from a person for a conversation, at most once in this;
/// one that comes sooner is dropped.
pub const TYPING_EVERY_MS: i64 = 3_000;
/// How long a page shows a writing mark, from when it arrives.
pub const TYPING_TTL_MS: i64 = 6_000;
/// Reads in flight that a connection is told of: one for each topic it
/// holds (`ws::MAX_TOPICS`), and two more. A subscription while this many
/// of its reads are still under way (a page that subscribes and lets go
/// again and again) is refused with `limit_reached` until some end, so a
/// page never piles up work on the writer or the readers. The overview and
/// the badge are read on the writer at most once each at a time, whatever
/// the page asks (`live::SideState::ask`), and are not among them.
pub const READS: usize = crate::ws::MAX_TOPICS + 2;
/// Reads of one connection that hold their answer at once, read or waiting
/// for the connection to send it: at most this many answers of up to 256
/// KiB are in memory for a connection; the others wait their turn before
/// they read.
pub const ANSWERS: usize = 4;

/// Whether a topic is chat's.
pub fn is_topic(t: &str) -> bool {
    t == CHATS || t == COUNT || t.starts_with("chat:")
}

/// A read of a topic that ended.
#[derive(Debug)]
pub struct Done {
    topic: String,
    turn: u64,
    /// Boxed: a slot of the connection's channel holds a pointer, not the
    /// answer or its error.
    got: Box<Result<Option<Live>, ApiError>>,
    /// One of the connection's [`ANSWERS`], given back once it is sent.
    _answer: Option<OwnedSemaphorePermit>,
}

/// One of a connection's reads under way, counted until its task ends.
struct Flight(Arc<AtomicUsize>);

impl Flight {
    fn take(n: &Arc<AtomicUsize>) -> Flight {
        n.fetch_add(1, Ordering::Relaxed);
        Flight(n.clone())
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One conversation the connection holds.
#[derive(Debug, Default)]
struct Open {
    /// The highest number sent or covered.
    last: i64,
    epoch: Option<String>,
    /// The read in flight, by its number.
    reading: Option<u64>,
    /// A `resync` asked while a read was in flight: from this number.
    again: Option<i64>,
    /// Changes held while it is read, at most [`HELD`].
    held: VecDeque<Arc<Change>>,
    /// More than [`HELD`] came: the topic loads again.
    over: bool,
}

/// The wall panel a page in panel mode named when it opened the connection
/// (`/ws/v1/events?panel=pn_…`), and whether it is one of the person's
/// home. Chat then passes no writing mark from the connection and sends it
/// no alert, clear, overview or count; a panel of no home of theirs reaches
/// no topic of chat (`invalid`, as the chat routes refuse a wrong panel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtPanel {
    pub id: String,
    pub known: bool,
}

/// Chat's part of one event connection.
pub struct Conn {
    core: Arc<Core>,
    /// How chat reaches it beside the bus: a person's session only.
    side: Option<Arc<Side>>,
    /// Opened by a page in panel mode; boxed, so that a connection holds a
    /// pointer of it inline.
    panel: Option<Box<AtPanel>>,
    /// Each boxed: a node of the map holds pointers, so that one
    /// conversation held costs one, not a node of eleven.
    open: BTreeMap<String, Box<Open>>,
    turn: u64,
    /// Its reads, made when it first asks for a topic of chat: a connection
    /// that never does holds nothing of them.
    reads: Option<Box<Reads>>,
}

/// A connection's reads of chat.
struct Reads {
    /// Where they answer: at most [`READS`] answers wait, each a pointer.
    tx: mpsc::Sender<Box<Done>>,
    rx: mpsc::Receiver<Box<Done>>,
    /// Its reads under way, at most [`READS`] asked by subscribing.
    flying: Arc<AtomicUsize>,
    /// Its answers held at once, [`ANSWERS`].
    answers: Arc<Semaphore>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(s) = &self.side {
            self.core.chat_live.leave(s.id);
        }
    }
}

/// A frame of an error of a topic.
fn error(topic: &str, e: &ApiError) -> Text {
    json!({ "type": "error", "topic": topic, "error": { "code": e.code, "message": e.message } })
        .to_string()
        .into()
}

/// Reads the state of the person's overview or badge on the writer, which
/// puts it in the connection's side queue; a refusal goes the same way, as
/// the topic's error. The connection's own reads, made for its
/// conversations, are never made for these.
async fn overview(core: Arc<Core>, a: Asker, side: Arc<Side>, topic: &'static str) {
    if let Err(e) = super::live::overview_state(&core, &a, side.clone(), topic).await {
        side.with(|st| st.refused(topic, error(topic, &e)));
    }
}

/// Waits until something waits for the connection beside the bus; never
/// for a connection chat does not reach.
pub async fn ready(side: Option<Arc<Side>>) {
    match side {
        Some(s) => s.ready().await,
        None => std::future::pending::<()>().await,
    }
}

impl Conn {
    /// A connection opens: one of a person's session is reached beside the
    /// bus from now (in a demo without chat none); `panel` when a
    /// page in panel mode opened it.
    pub fn new(core: &Arc<Core>, p: &Principal, peer: Option<IpAddr>, panel: Option<AtPanel>) -> Conn {
        let side = (p.is_person() && !core.demo_without_chat())
            .then(|| core.chat_live.join(&p.person, &p.home, peer, panel.is_some()));
        Conn {
            core: core.clone(),
            side,
            panel: panel.map(Box::new),
            open: BTreeMap::new(),
            turn: 0,
            reads: None,
        }
    }

    /// What `ready` waits on.
    pub fn waker(&self) -> Option<Arc<Side>> {
        self.side.clone()
    }

    /// The next read that ended; never, while nothing of chat was asked.
    pub async fn done(&mut self) -> Option<Done> {
        match &mut self.reads {
            Some(r) => r.rx.recv().await.map(|d| *d),
            None => std::future::pending().await,
        }
    }

    /// Its reads, made at the first.
    fn reads(&mut self) -> &mut Reads {
        self.reads.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel(READS);
            Box::new(Reads {
                tx,
                rx,
                flying: Arc::new(AtomicUsize::new(0)),
                answers: Arc::new(Semaphore::new(ANSWERS)),
            })
        })
    }

    /// Its reads under way.
    fn flying(&self) -> usize {
        self.reads
            .as_ref()
            .map_or(0, |r| r.flying.load(Ordering::Relaxed))
    }

    /// The asker of a topic of chat: a person's session, chat on, and chat
    /// in the home.
    fn asker(&self, p: &Principal) -> Result<Asker, ApiError> {
        if self.side.is_none() {
            return Err(ApiError::forbidden("chat takes a person's session, not a token"));
        }
        if self.panel.as_ref().is_some_and(|x| !x.known) {
            return Err(ApiError::invalid("panel", "a wall panel of this home"));
        }
        let a = Asker::of(&self.core, p)?;
        may::before(&a, &Act::Open)?;
        Ok(a)
    }

    /// Subscribes to a topic of chat, with the last number the client
    /// applied for `chat:<cv>`; its state is read off the connection and
    /// comes when read. A refusal is answered at once.
    pub fn sub(&mut self, p: &Principal, topic: &str, since: Option<i64>) -> Result<(), ApiError> {
        let a = self.asker(p)?;
        let Some(side) = self.side.clone() else {
            return Err(ApiError::forbidden("chat takes a person's session, not a token"));
        };
        if self.flying() >= READS {
            return Err(ApiError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!("at most {READS} topics of chat read at once on a connection"),
            ));
        }
        if topic == CHATS || topic == COUNT {
            // A page in panel mode shows no overview and no count.
            may::may(
                &a,
                &Act::Follow {
                    panel: self.panel.is_some(),
                },
                None,
            )?;
            let t: &'static str = if topic == CHATS { CHATS } else { COUNT };
            // One read of its state at a time, which answers this ask too.
            if side.with(|st| st.ask(t)) {
                tokio::spawn(overview(self.core.clone(), a, side, t));
            }
            return Ok(());
        }
        let cv = cv_id(topic.strip_prefix("chat:").unwrap_or_default())?;
        side.with(|st| st.open.insert(cv.clone(), 0));
        self.open.insert(cv.clone(), Box::default());
        self.read(p, &cv, since, None);
        Ok(())
    }

    /// Starts reading a conversation's state from the disk.
    fn read(&mut self, p: &Principal, cv: &str, since: Option<i64>, epoch: Option<String>) {
        self.turn += 1;
        let turn = self.turn;
        if let Some(o) = self.open.get_mut(cv) {
            o.reading = Some(turn);
        }
        let core = self.core.clone();
        let r = self.reads();
        let (tx, flight, answers) = (r.tx.clone(), Flight::take(&r.flying), r.answers.clone());
        let (p, cv) = (p.clone(), cv.to_owned());
        tokio::spawn(async move {
            let _flight = flight;
            // Its turn among the connection's answers held at once; given
            // back when the answer was sent.
            let answer = answers.acquire_owned().await.ok();
            let got = match Asker::of(&core, &p) {
                Ok(a) => sync::live_state(&core, &a, &cv, since, epoch).await.map(Some),
                Err(e) => Err(e),
            };
            if tx
                .try_send(Box::new(Done {
                    topic: format!("chat:{cv}"),
                    turn,
                    got: Box::new(got),
                    _answer: answer,
                }))
                .is_err()
            {
                tracing::warn!("chat: a state read for a connection found it gone or full");
            }
        });
    }

    /// The page lets a topic go.
    pub fn unsub(&mut self, topic: &str) {
        let Some(side) = &self.side else { return };
        match topic {
            CHATS | COUNT => side.with(|st| {
                st.inbox.forget(topic);
                st.let_go(topic);
            }),
            t => {
                if let Some(cv) = t.strip_prefix("chat:") {
                    self.open.remove(cv);
                    side.with(|st| {
                        st.inbox.forget_large(Some(cv));
                        st.open.remove(cv)
                    });
                }
            }
        }
    }

    /// Ends a conversation's topic on this connection.
    fn close(&mut self, cv: &str, topics: &mut BTreeSet<String>) {
        self.open.remove(cv);
        topics.remove(&format!("chat:{cv}"));
        if let Some(s) = &self.side {
            s.with(|st| {
                st.inbox.forget_large(Some(cv));
                st.open.remove(cv)
            });
        }
    }

    /// `{"op": "resync", "topic", "since"}`: what changed after `since`, as
    /// the topic's state, without leaving it.
    pub fn resync(&mut self, p: &Principal, cmd: &Json) -> Option<Text> {
        let topic = cmd["topic"].as_str().unwrap_or_default();
        let since = cmd["since"].as_i64().filter(|n| *n >= 0);
        let cv = topic.strip_prefix("chat:").unwrap_or_default().to_owned();
        let (Some(o), Some(since)) = (self.open.get_mut(&cv), since) else {
            return Some(error(
                topic,
                &ApiError::new(
                    axum::http::StatusCode::BAD_REQUEST,
                    "bad_request",
                    "resync names a conversation's topic held, with since",
                ),
            ));
        };
        if o.reading.is_some() {
            o.again = Some(since);
            return None;
        }
        let epoch = o.epoch.clone();
        self.read(p, &cv, Some(since), epoch);
        None
    }

    /// `{"op": "typing", "conversation"}`: passed to the other connections
    /// that hold the conversation, as `typing`, when it may be.
    pub fn typing(&mut self, p: &Principal, cmd: &Json) {
        let Some(side) = &self.side else { return };
        let Some(cv) = cmd["conversation"].as_str() else {
            return;
        };
        let Some(people) = side.with(|st| st.open.get(cv).copied()) else {
            return;
        };
        if !self.open.get(cv).is_some_and(|o| o.reading.is_none()) || people > SEEN_UP_TO {
            return;
        }
        // None from a page in panel mode.
        let mark = Act::Mark {
            panel: self.panel.is_some(),
        };
        if self.asker(p).and_then(|a| may::before(&a, &mark)).is_err() {
            return;
        }
        if !super::person::shows_marks(&lock(&self.core.model), &p.person)
            || !self.core.chat_live.typing(&p.home, cv, &p.person, now_ms())
        {
            return;
        }
        let sides = self.core.chat_live.sides();
        let shows: BTreeSet<String> = {
            let m = lock(&self.core.model);
            sides
                .iter()
                .filter(|s| super::person::shows_marks(&m, &s.person))
                .map(|s| s.person.clone())
                .collect()
        };
        let frame: Text = json!({ "type": "typing", "data": { "conversation": cv, "by": p.person, "ttl_ms": TYPING_TTL_MS } })
            .to_string()
            .into();
        for s in sides
            .iter()
            .filter(|s| s.home == p.home && s.person != p.person && shows.contains(&s.person) && s.reads(cv))
        {
            s.mark(frame.clone());
        }
    }

    /// A change on the bus: what this connection sends of it.
    pub fn on_event(&mut self, p: &Principal, c: &Arc<Change>, topics: &mut BTreeSet<String>) -> Vec<Text> {
        if c.home != p.home {
            return Vec::new();
        }
        if c.off {
            return self.ended(&ApiError::chat_off(), topics);
        }
        if c.reset {
            return self.reload_all(topics);
        }
        let Some(o) = self.open.get_mut(&c.conversation) else {
            return Vec::new();
        };
        if o.reading.is_some() {
            if o.held.len() >= HELD {
                o.over = true;
                o.held.clear();
            } else if !o.over {
                o.held.push_back(c.clone());
            }
            return Vec::new();
        }
        let cv = c.conversation.clone();
        self.apply(p, &cv, c.clone(), topics)
    }

    /// One change of a conversation not being read.
    fn apply(&mut self, p: &Principal, cv: &str, c: Arc<Change>, topics: &mut BTreeSet<String>) -> Vec<Text> {
        let Some(o) = self.open.get_mut(cv) else {
            return Vec::new();
        };
        // A large change's frame waits beside the bus: taken now,
        // whether it goes or the number was covered already.
        let beside = match (&self.side, c.pointer) {
            (Some(s), Some(_)) => s.take_large(cv, c.seq),
            _ => None,
        };
        if c.seq <= o.last {
            return Vec::new();
        }
        // Being out goes as it is, a number missed before it or not: it is
        // the last thing, and the page drops its copy.
        if let Some(f) = c.frame_for(&p.person).filter(|f| f.out || c.seq == o.last + 1) {
            o.last = c.seq;
            let (text, out) = (f.text.clone(), f.out);
            if out {
                self.close(cv, topics);
            }
            return vec![text];
        }
        if let Some(text) = beside.filter(|_| c.seq == o.last + 1) {
            o.last = c.seq;
            return vec![text];
        }
        // A number missed, or one to read from the disk: from the last sent.
        let (since, epoch) = (o.last, o.epoch.clone());
        o.held.push_back(c);
        self.read(p, cv, Some(since), epoch);
        Vec::new()
    }

    /// A read ended: its state, then what was held meanwhile.
    pub fn finished(&mut self, p: &Principal, d: Done, topics: &mut BTreeSet<String>) -> Vec<Text> {
        let Some(cv) = d.topic.strip_prefix("chat:").map(str::to_owned) else {
            return Vec::new();
        };
        let Some(o) = self.open.get_mut(&cv) else {
            return Vec::new();
        };
        if o.reading != Some(d.turn) {
            return Vec::new();
        }
        o.reading = None;
        let live = match *d.got {
            Ok(Some(l)) => l,
            Ok(None) => return Vec::new(),
            Err(e) => {
                // Out of it while it was read: being out is the last thing,
                // in the place of the refusal. A page whose state was read
                // before (it was a member then) and whose being out did not
                // fit a large change's event is told so too.
                let gone = o
                    .held
                    .iter()
                    .find_map(|c| c.frame_for(&p.person).filter(|f| f.out).map(|f| f.text.clone()))
                    .or_else(|| {
                        let epoch = o.epoch.as_deref().filter(|_| e.code == "not_member")?;
                        let seq = o.held.iter().map(|c| c.seq).max().unwrap_or(o.last + 1);
                        Some(super::live::out_frame(&cv, epoch, seq))
                    });
                self.close(&cv, topics);
                return vec![gone.unwrap_or_else(|| error(&d.topic, &e))];
            }
        };
        let mut out: Vec<Text> = vec![live.frame.into()];
        o.last = o.last.max(live.last);
        o.epoch = Some(live.epoch);
        if let Some(s) = &self.side {
            s.with(|st| {
                if let Some(n) = st.open.get_mut(&cv) {
                    *n = live.people;
                }
            });
        }
        if o.over {
            self.close(&cv, topics);
            out.push(json!({ "type": "reload", "topic": d.topic }).to_string().into());
            return out;
        }
        if let Some(since) = o.again.take() {
            let epoch = o.epoch.clone();
            self.read(p, &cv, Some(since), epoch);
            return out;
        }
        let mut held = std::mem::take(&mut o.held);
        while let Some(c) = held.pop_front() {
            out.extend(self.apply(p, &cv, c, topics));
            if let Some(o) = self.open.get_mut(&cv)
                && o.reading.is_some()
            {
                // What came after the change being read waits for it.
                o.held.extend(held.drain(..));
                break;
            }
        }
        out
    }

    /// What waits for the connection beside the bus; a topic told to load
    /// again is held no more.
    pub fn drain(&mut self, topics: &mut BTreeSet<String>) -> Vec<Text> {
        let Some(s) = &self.side else {
            return Vec::new();
        };
        let (frames, reload) = s.drain();
        for t in reload {
            topics.remove(t);
        }
        frames
    }

    /// Every topic of chat ends with an error: chat was turned off, or the
    /// person may no longer use it.
    fn ended(&mut self, e: &ApiError, topics: &mut BTreeSet<String>) -> Vec<Text> {
        let mut out = Vec::new();
        let cvs: Vec<String> = self.open.keys().cloned().collect();
        for cv in cvs {
            out.push(error(&format!("chat:{cv}"), e));
            self.close(&cv, topics);
        }
        for t in self.let_go_overview(topics) {
            out.push(error(t, e));
        }
        out
    }

    /// Lets go of the person's overview and badge, every topic of chat
    /// ending or loading again: those the page still holds, each to be told
    /// so. A topic is held while the side holds it, while the connection's
    /// topics still list it, or while a reload or a refusal of it waits to
    /// go: one whose frames overflowed is let go at once and its reload
    /// waits, and is told all the same.
    fn let_go_overview(&self, topics: &mut BTreeSet<String>) -> Vec<&'static str> {
        let Some(s) = &self.side else {
            return Vec::new();
        };
        let held = s.with(|st| {
            let h = [CHATS, COUNT].map(|t| {
                let side = if t == CHATS { st.chats } else { st.count };
                side != Hold::No || st.inbox.waits(t)
            });
            st.inbox.forget(CHATS);
            st.inbox.forget(COUNT);
            st.let_go(CHATS);
            st.let_go(COUNT);
            h
        });
        let mut out = Vec::new();
        for (t, h) in [CHATS, COUNT].into_iter().zip(held) {
            if topics.remove(t) || h {
                out.push(t);
            }
        }
        out
    }

    /// The home's chat file is another (erased and made anew, or restored):
    /// every topic of chat held is told to load again (`reload`); the page
    /// subscribes again and finds the new epoch, or that a conversation is
    /// no more (`not_member`).
    fn reload_all(&mut self, topics: &mut BTreeSet<String>) -> Vec<Text> {
        let reload = |t: &str| -> Text { json!({ "type": "reload", "topic": t }).to_string().into() };
        let mut out = Vec::new();
        let cvs: Vec<String> = self.open.keys().cloned().collect();
        for cv in cvs {
            out.push(reload(&format!("chat:{cv}")));
            self.close(&cv, topics);
        }
        for t in self.let_go_overview(topics) {
            out.push(reload(t));
        }
        out
    }

    /// The connection fell behind on the bus and the page subscribes again
    /// to everything: what chat held goes, the alerts that wait stay.
    pub fn lagged(&mut self) {
        self.open.clear();
        if let Some(s) = &self.side {
            s.with(|st| {
                st.open.clear();
                st.inbox.forget_large(None);
                st.inbox.forget(CHATS);
                st.inbox.forget(COUNT);
                st.let_go(CHATS);
                st.let_go(COUNT);
            });
        }
    }

    /// Who may use the connection changed and it stays open: the topics of
    /// chat end when its person may no longer use chat in the home.
    pub fn recheck(&mut self, p: &Principal, topics: &mut BTreeSet<String>) -> Vec<Text> {
        if !topics.iter().any(|t| is_topic(t)) {
            return Vec::new();
        }
        match self.asker(p) {
            Ok(_) => Vec::new(),
            Err(e) => self.ended(&e, topics),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::live::Frame;

    fn principal() -> Principal {
        Principal {
            person: "u_amy".into(),
            rights: crate::model::Rights::default(),
            read_all: false,
            token: String::new(),
            kind: "signed_in_device".into(),
            home: "p_home".into(),
            installation: crate::model::Right::None,
            building: false,
        }
    }

    fn change(seq: i64, out: bool) -> Arc<Change> {
        Arc::new(Change {
            home: "p_home".into(),
            conversation: "cv_a".into(),
            epoch: "k3m9q2rt7a4x".into(),
            seq,
            frames: vec![Frame {
                text: format!("frame {seq}").into(),
                people: vec!["u_amy".into()],
                out,
            }],
            ..Default::default()
        })
    }

    fn state(last: i64) -> Result<Option<Live>, ApiError> {
        Ok(Some(Live {
            frame: "state".into(),
            last,
            epoch: "k3m9q2rt7a4x".into(),
            people: 2,
        }))
    }

    /// A connection that holds `chat:cv_a`, its state being read.
    async fn reading() -> (crate::api::tests::Home, Conn, BTreeSet<String>) {
        let h = crate::api::tests::home().await;
        let mut c = Conn::new(&h.core, &principal(), None, None);
        c.turn = 7;
        c.open.insert(
            "cv_a".into(),
            Box::new(Open {
                reading: Some(7),
                ..Default::default()
            }),
        );
        let topics: BTreeSet<String> = ["chat:cv_a".to_owned()].into();
        (h, c, topics)
    }

    fn done(turn: u64, got: Result<Option<Live>, ApiError>) -> Done {
        Done {
            topic: "chat:cv_a".into(),
            turn,
            got: Box::new(got),
            _answer: None,
        }
    }

    #[tokio::test]
    async fn what_comes_while_a_state_is_read_follows_it_in_order_and_a_hole_is_read_again() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        for seq in [3, 4, 5, 7] {
            assert!(c.on_event(&p, &change(seq, false), &mut topics).is_empty());
        }
        // A read already replaced answers nothing.
        assert!(c.finished(&p, done(6, state(3)), &mut topics).is_empty());
        let out = c.finished(&p, done(7, state(3)), &mut topics);
        assert_eq!(
            out.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
            ["state", "frame 4", "frame 5"],
            "what the state covered is dropped"
        );
        // 6 is missing: what changed after 5 is read, 7 held behind it.
        let o = &c.open["cv_a"];
        assert!(o.reading.is_some() && o.held.len() == 1);
        assert_eq!(o.last, 5);
        // Being out is the last frame: the topic ends.
        let t = c.open["cv_a"].reading.unwrap();
        let out = c.finished(&p, done(t, state(6)), &mut topics);
        assert_eq!(
            out.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
            ["state", "frame 7"]
        );
        let out = c.on_event(&p, &change(8, true), &mut topics);
        assert_eq!(out.len(), 1);
        assert!(!c.open.contains_key("cv_a") && topics.is_empty());
        assert!(c.on_event(&p, &change(9, false), &mut topics).is_empty());
    }

    #[tokio::test]
    async fn being_out_is_the_last_frame_after_a_missed_number_and_in_the_place_of_a_refused_read() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        // Out while the state is read, which then finds her no member.
        assert!(c.on_event(&p, &change(5, true), &mut topics).is_empty());
        let out = c.finished(&p, done(7, Err(ApiError::not_member())), &mut topics);
        assert_eq!(out.iter().map(|f| f.to_string()).collect::<Vec<_>>(), ["frame 5"]);
        assert!(topics.is_empty() && !c.open.contains_key("cv_a"));
        // Not being read, a number missed before it: out at once.
        c.open.insert(
            "cv_a".into(),
            Box::new(Open {
                last: 2,
                ..Default::default()
            }),
        );
        topics.insert("chat:cv_a".into());
        let out = c.on_event(&p, &change(9, true), &mut topics);
        assert_eq!(out.iter().map(|f| f.to_string()).collect::<Vec<_>>(), ["frame 9"]);
        assert!(topics.is_empty() && !c.open.contains_key("cv_a"));
    }

    #[tokio::test]
    async fn being_out_left_out_of_a_large_event_is_told_once_the_disk_says_no_member() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        // Its state was read: she was a member.
        assert_eq!(c.finished(&p, done(7, state(4)), &mut topics).len(), 1);
        // A large change with no frame for her (her being out did not fit):
        // read from the disk, which finds her no member.
        let big = Arc::new(Change {
            home: "p_home".into(),
            conversation: "cv_a".into(),
            epoch: "k3m9q2rt7a4x".into(),
            seq: 5,
            pointer: Some(super::super::live::EVENT_BYTES + 1),
            ..Default::default()
        });
        assert!(c.on_event(&p, &big, &mut topics).is_empty());
        let t = c.open["cv_a"].reading.unwrap();
        let out = c.finished(&p, done(t, Err(ApiError::not_member())), &mut topics);
        assert_eq!(out.len(), 1);
        assert_eq!(
            serde_json::from_str::<Json>(&out[0]).unwrap(),
            json!({ "type": "changed", "topic": "chat:cv_a", "data": { "epoch": "k3m9q2rt7a4x", "seq": 5, "out": true } })
        );
        assert!(topics.is_empty() && !c.open.contains_key("cv_a"));
        // A page whose state was never read (no member when it asked) is
        // refused, and told nothing of the conversation.
        let (_h, mut c, mut topics) = reading().await;
        let out = c.finished(&p, done(7, Err(ApiError::not_member())), &mut topics);
        assert_eq!(
            serde_json::from_str::<Json>(&out[0]).unwrap()["error"]["code"],
            json!("not_member")
        );
    }

    #[tokio::test]
    async fn beyond_sixty_four_held_the_topic_alone_loads_again() {
        let (_h, mut c, mut topics) = reading().await;
        topics.insert("chats".into());
        let p = principal();
        for seq in 1..=i64::try_from(HELD).unwrap() + 1 {
            c.on_event(&p, &change(seq, false), &mut topics);
        }
        assert!(c.open["cv_a"].over && c.open["cv_a"].held.is_empty());
        let out = c.finished(&p, done(7, state(0)), &mut topics);
        assert_eq!(out.len(), 2);
        assert_eq!(
            &*out[1],
            json!({ "type": "reload", "topic": "chat:cv_a" }).to_string()
        );
        assert_eq!(topics, ["chats".to_owned()].into(), "the other topics stay");
        assert!(!c.open.contains_key("cv_a"));
    }

    /// The answers a connection may still hold at once.
    fn permits(c: &Conn) -> usize {
        c.reads
            .as_ref()
            .map_or(ANSWERS, |r| r.answers.available_permits())
    }

    /// Waits until `f` holds of the connection, a few seconds at most.
    async fn soon(c: &Conn, f: impl Fn(&Conn) -> bool) -> bool {
        for _ in 0..500 {
            if f(c) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        f(c)
    }

    #[tokio::test]
    async fn reads_under_way_are_bounded_and_answers_held_at_once_wait_their_turn() {
        let x = crate::chat::tests_rights::house().await;
        let p = principal();
        let mut c = Conn::new(x.core(), &p, None, None);
        // A page that subscribed and let go again and again: refused while
        // so many of its reads are under way.
        c.reads().flying.store(READS, Ordering::Relaxed);
        let e = c.sub(&p, "chat:cv_abc", None).unwrap_err();
        assert_eq!(e.code, "limit_reached");
        assert!(c.open.is_empty(), "nothing is held of a refused topic");
        c.reads().flying.store(0, Ordering::Relaxed);
        // Reads whose answers are not yet sent: only so many are held at
        // once, and the next reads once one of them was sent.
        for n in 0..=ANSWERS {
            c.read(&p, &format!("cv_n{n}"), None, None);
        }
        assert!(
            soon(&c, |c| permits(c) == 0 && c.flying() == 1).await,
            "one waits its turn: {} under way",
            c.flying()
        );
        let d = c.done().await.unwrap();
        assert!(d.got.is_err(), "no conversation of hers");
        drop(d);
        assert!(soon(&c, |c| c.flying() == 0).await);
        assert_eq!(permits(&c), 0, "the last one's answer waits to be sent");
    }

    /// What waits beside the bus for a connection, once it waits.
    async fn drained(c: &mut Conn, topics: &mut BTreeSet<String>, want: usize) -> Vec<Json> {
        let mut got = Vec::new();
        while got.len() < want {
            let side = c.waker();
            tokio::time::timeout(std::time::Duration::from_secs(10), ready(side))
                .await
                .unwrap();
            got.extend(
                c.drain(topics)
                    .iter()
                    .map(|f| serde_json::from_str::<Json>(f).unwrap()),
            );
        }
        got
    }

    #[tokio::test]
    async fn the_overview_alone_makes_no_reads_of_the_connection_and_its_refusal_comes_by_the_side() {
        let x = crate::chat::tests_rights::house().await;
        let p = principal();
        let mut c = Conn::new(x.core(), &p, None, None);
        // The side is made at connect, so that an alert reaches every
        // connection of its person.
        let side = c.side.clone().unwrap();
        let mut topics: BTreeSet<String> = [CHATS.to_owned(), COUNT.to_owned()].into();
        c.sub(&p, CHATS, None).unwrap();
        c.sub(&p, COUNT, None).unwrap();
        let got = drained(&mut c, &mut topics, 2).await;
        let mut states: Vec<&str> = got
            .iter()
            .filter(|v| v["type"] == "state")
            .filter_map(|v| v["topic"].as_str())
            .collect();
        states.sort_unstable();
        assert_eq!(states, [COUNT, CHATS]);
        assert!(
            c.reads.is_none(),
            "the overview and the badge made no reads of it"
        );
        // Let go and asked again: one read of its state at a time, which
        // answers every ask made while it runs.
        c.unsub(CHATS);
        assert!(side.with(|st| st.ask(CHATS)), "none under way");
        assert!(!side.with(|st| st.ask(CHATS)), "one under way answers it");
        // That read refused (chat turned off in the home meanwhile): its
        // error comes by the side, and the topic is held no more.
        let mut off = Asker::of(x.core(), &p).unwrap();
        off.on = false;
        overview(x.core().clone(), off, side.clone(), CHATS).await;
        let got = drained(&mut c, &mut topics, 1).await;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["type"], "error");
        assert_eq!(got[0]["topic"], CHATS);
        assert_eq!(got[0]["error"]["code"], "chat_off");
        assert_eq!(topics, [COUNT.to_owned()].into(), "the badge stays");
        assert!(side.with(|st| st.chats == Hold::No && st.count == Hold::Held));
        assert!(c.reads.is_none(), "nor did its refusal");
        // A refusal the page no longer asks for says nothing.
        assert!(side.with(|st| st.ask(CHATS)));
        c.unsub(CHATS);
        let mut off = Asker::of(x.core(), &p).unwrap();
        off.on = false;
        overview(x.core().clone(), off, side.clone(), CHATS).await;
        assert!(c.drain(&mut topics).is_empty());
        assert!(side.with(|st| st.ask(CHATS)), "the refused read is over");
    }

    #[tokio::test]
    async fn a_connection_holds_no_channel_until_it_asks_for_chat_and_little_inline() {
        let x = crate::chat::tests_rights::house().await;
        let p = principal();
        let mut c = Conn::new(x.core(), &p, None, None);
        assert!(c.reads.is_none(), "a page that holds nothing of chat");
        let waited = tokio::time::timeout(std::time::Duration::from_millis(20), c.done()).await;
        assert!(waited.is_err(), "nothing to wait for");
        c.sub(&p, "chat:cv_abc", None).unwrap();
        assert!(c.reads.is_some());
        let d = c.done().await.unwrap();
        assert!(d.got.is_err(), "no conversation of hers");
        // What every event connection holds of chat inline, asked or not:
        // the reads are a pointer.
        let inline = std::mem::size_of::<Conn>();
        assert!(inline <= 64, "{inline}");
    }

    #[tokio::test]
    async fn a_writing_mark_reaches_only_pages_whose_state_was_read() {
        let x = crate::chat::tests_rights::house().await;
        let p = principal();
        let mut c = Conn::new(x.core(), &p, None, None);
        let side = c.side.clone().unwrap();
        for cv in ["cv_a", "cv_b"] {
            c.open.insert(cv.into(), Box::default());
            side.with(|st| st.open.insert(cv.into(), 2));
        }
        // Gran's page asked for cv_a and is still being read (she may be no
        // member: a page asks for any conversation); cv_b was read.
        let gran = x.core().chat_live.join("u_gran", "p_home", None, false);
        gran.with(|st| {
            st.open.insert("cv_a".into(), 0);
            st.open.insert("cv_b".into(), 2);
        });
        c.typing(&p, &json!({ "conversation": "cv_a" }));
        assert!(gran.drain().0.is_empty(), "nobody's writing while it is read");
        c.typing(&p, &json!({ "conversation": "cv_b" }));
        let (frames, _) = gran.drain();
        assert_eq!(frames.len(), 1);
        assert!(frames[0].contains(r#""type":"typing""#), "{}", frames[0]);
        x.core().chat_live.leave(gran.id);
    }

    #[tokio::test]
    async fn a_change_of_another_home_or_another_persons_frame_is_not_sent() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        c.open.get_mut("cv_a").unwrap().reading = None;
        let other = Change {
            home: "p_other".into(),
            conversation: "cv_a".into(),
            seq: 1,
            frames: vec![Frame {
                text: "theirs".into(),
                people: vec!["u_amy".into()],
                out: false,
            }],
            ..Default::default()
        };
        assert!(c.on_event(&p, &Arc::new(other), &mut topics).is_empty());
        let bob = Change {
            home: "p_home".into(),
            conversation: "cv_a".into(),
            seq: 1,
            frames: vec![Frame {
                text: "bob's".into(),
                people: vec!["u_bob".into()],
                out: false,
            }],
            ..Default::default()
        };
        assert!(
            c.on_event(&p, &Arc::new(bob), &mut topics).is_empty(),
            "none for Amy: read from the disk"
        );
        assert!(c.open["cv_a"].reading.is_some());
    }

    /// A change in the pointer form, with no frame on the bus.
    fn pointer(seq: i64) -> Arc<Change> {
        Arc::new(Change {
            home: "p_home".into(),
            conversation: "cv_a".into(),
            epoch: "k3m9q2rt7a4x".into(),
            seq,
            pointer: Some(9_000),
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn a_large_change_goes_by_the_frame_beside_the_bus_and_one_dropped_from_its_queue_is_read() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        c.open.get_mut("cv_a").unwrap().reading = None;
        let side = c.side.clone().unwrap();
        side.with(|st| st.open.insert("cv_a".into(), 2));
        // One more than the side keeps: the oldest is dropped.
        let n = i64::try_from(super::super::inbox::LARGE).unwrap() + 1;
        for seq in 1..=n {
            side.large("cv_a", seq, &Text::from(format!("large {seq}")));
        }
        let out = c.on_event(&p, &pointer(1), &mut topics);
        assert!(
            out.is_empty() && c.open["cv_a"].reading.is_some(),
            "dropped: read from the disk"
        );
        // Another connection that kept it sends it, and the next, unread.
        let (_h2, mut d, mut topics2) = reading().await;
        d.open.get_mut("cv_a").unwrap().reading = None;
        let side2 = d.side.clone().unwrap();
        side2.with(|st| st.open.insert("cv_a".into(), 2));
        for seq in 1..=2 {
            side2.large("cv_a", seq, &Text::from(format!("large {seq}")));
        }
        for seq in 1..=2 {
            let out = d.on_event(&p, &pointer(seq), &mut topics2);
            assert_eq!(
                out.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
                [format!("large {seq}")]
            );
        }
        assert!(d.open["cv_a"].reading.is_none(), "nothing read");
        assert_eq!(side2.with(|st| st.inbox.large_waiting()), 0);
        // Let go of the topic: what waited for it goes.
        side2.large("cv_a", 3, &Text::from("large 3"));
        d.unsub("chat:cv_a");
        assert_eq!(side2.with(|st| st.inbox.large_waiting()), 0);
    }

    /// After the overview's frames overflowed, which let it go at once with
    /// its reload waiting, chat turned off or the file made anew still tell
    /// the page (`chat_off`, or `reload`) and take it out of the topics, so
    /// that its overview and badge are not left frozen.
    #[tokio::test]
    async fn an_overview_that_overflowed_is_still_told_of_an_off_or_a_reset() {
        let p = principal();
        for (kind, off) in [("error", true), ("reload", false)] {
            let (_h, mut c, mut topics) = reading().await;
            c.open.get_mut("cv_a").unwrap().reading = None;
            topics.insert(CHATS.into());
            let side = c.side.clone().unwrap();
            let over = side.with(|st| {
                st.chats = Hold::Held;
                for n in 0..=super::super::inbox::TOPIC_FRAMES {
                    st.topic(
                        super::super::inbox::Slot::Summary(format!("cv_{n}")),
                        Text::from(format!("summary {n}")),
                    );
                }
                st.chats
            });
            assert_eq!(over, Hold::No, "let go at once, its reload waiting");
            let change = Arc::new(Change {
                home: "p_home".into(),
                off,
                reset: !off,
                ..Default::default()
            });
            let out: Vec<Json> = c
                .on_event(&p, &change, &mut topics)
                .iter()
                .map(|f| serde_json::from_str(f).unwrap())
                .collect();
            assert!(
                out.iter()
                    .any(|v| v["type"] == json!(kind) && v["topic"] == json!(CHATS)),
                "{kind}: {out:?}"
            );
            assert!(!topics.contains(CHATS), "{kind}: held no more");
            assert!(
                c.drain(&mut topics).is_empty(),
                "{kind}: the reload that waited goes with it"
            );
        }
    }

    #[tokio::test]
    async fn a_file_made_anew_tells_every_topic_of_chat_to_load_again() {
        let (_h, mut c, mut topics) = reading().await;
        let p = principal();
        c.open.get_mut("cv_a").unwrap().reading = None;
        topics.insert("chats".into());
        topics.insert("values:all".into());
        if let Some(s) = &c.side {
            s.with(|st| st.chats = Hold::Held);
        }
        let reset = Arc::new(Change {
            home: "p_home".into(),
            reset: true,
            ..Default::default()
        });
        let out = c.on_event(&p, &reset, &mut topics);
        assert_eq!(
            out.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
            [
                json!({ "type": "reload", "topic": "chat:cv_a" }).to_string(),
                json!({ "type": "reload", "topic": "chats" }).to_string(),
            ]
        );
        assert_eq!(topics, ["values:all".to_owned()].into(), "the others stay");
        assert!(c.open.is_empty());
        assert!(c.side.as_ref().unwrap().with(|st| st.chats == Hold::No));
    }
}
