//! What chat's steps tell the event connection (docs/contracts/api.md, "Chat
//! kept in HomeSM", "Live", and "The event connection").
//!
//! Every step of a home's chat file tells what it changed from the writer
//! itself, once its changes are on the disk, in the order the writer wrote
//! them ([`emit`], called by `members::on_file` and the switch): so live
//! changes come in order.
//!
//! - **A change of a conversation** goes on the core's one bus as one event
//!   ([`Change`]): what a connection needs to decide, and the frames of
//!   `chat:<cv>` made once each, for the people whose connections hold the
//!   conversation now; a member who may not see the change gets its bare
//!   number, and someone out of it the last frame, `{"out": true}`. Beyond
//!   [`EVENT_BYTES`] the event is the pointer form: its frames as far as
//!   they fit, someone's being out first, then the bare numbers, stay on it,
//!   and the others, made once here, wait beside the bus in the side
//!   of each connection that holds the conversation until the pointer
//!   reaches it ([`super::inbox`]); a connection whose frame was
//!   dropped from there, or whose being out did not fit, reads what changed
//!   from the disk (`conn.rs`).
//! - **Beside the bus**, to the connections concerned through their short
//!   queue ([`super::inbox`]): a person's overview (`chats`) and badge
//!   (`chat_count`) as they change, read marks (`read`), and what settles
//!   alerts (`chat_clear`): a read mark that moved, someone out of a
//!   conversation, a message removed. Writing marks and alerts take the same
//!   way, from `conn.rs` and `alerts.rs`.
//!
//! The connections are reached through the installation's [`Registry`]:
//! one [`Side`] for each event connection of a person's session, made when
//! it opens and dropped when it ends, whether chat is on or not, so that an
//! alert reaches every connection of its person (E6).

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use tokio::sync::Notify;

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::db::ChatFile;
use crate::events::Topic;

use super::header::{self, Read};
use super::inbox::{CHATS, COUNT, Inbox, Slot};
use super::may::{self, Act, Asker};
use super::members::{self, Notes, Want};
use super::message::{self, Reader, Row};
use super::overview::{self, Facts};
use super::roster::Roster;
use super::sync::{self, Changed};

/// A chat change on the bus, in bytes of what it holds: its
/// frames and the ids of their people. 1,024 of them held for a slow
/// connection stay within 2 MiB.
pub const EVENT_BYTES: usize = 2 * 1024;

/// A frame's text as every connection that sends it shares it: made once,
/// counted by reference, and handed to the socket as it is, never copied
/// for a connection.
pub type Text = axum::extract::ws::Utf8Bytes;

/// One frame of a change, made once for every reader who sees the change
/// alike, and the people it is for.
#[derive(Debug)]
pub struct Frame {
    pub text: Text,
    pub people: Vec<String>,
    /// Their last frame on the topic: they are out of the conversation.
    pub out: bool,
}

/// One change of a conversation, as it goes on the bus
/// (`events::Topic::Chat`).
#[derive(Debug, Default)]
pub struct Change {
    pub home: String,
    pub conversation: String,
    pub epoch: String,
    /// The number the change took.
    pub seq: i64,
    /// The frames made for the people whose connections held the
    /// conversation when it was told; in the pointer form only those that
    /// are a number or someone's being out.
    pub frames: Vec<Frame>,
    /// The pointer form: what the frames made would have taken, in bytes; a
    /// connection whose person has no frame here takes it from beside the
    /// bus, else reads the change from the disk. A change that links an
    /// event not held (`events.rs`) is told in it too.
    pub pointer: Option<usize>,
    /// Chat was turned off in the home: every topic of chat ends.
    pub off: bool,
    /// The home's chat file is another (its chat was erased, or restored):
    /// every topic of chat is told to load again, and a page that does finds
    /// the new epoch, or that a conversation is no more.
    pub reset: bool,
}

impl Change {
    /// The frame for a person, when one was made.
    pub fn frame_for(&self, person: &str) -> Option<&Frame> {
        self.frames.iter().find(|f| f.people.iter().any(|p| p == person))
    }

    /// What it holds, in bytes: its frames and their people.
    pub fn bytes(&self) -> usize {
        self.frames
            .iter()
            .map(|f| f.text.len() + f.people.iter().map(|p| p.len() + 3).sum::<usize>())
            .sum()
    }
}

// ------------------------------------------------------------------ the connections

/// Whether a connection holds the person's overview or badge: asked for
/// while its state is read on the writer, held once it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hold {
    #[default]
    No,
    Asked,
    Held,
}

/// What a connection holds of chat, as the steps and alerts read it, and
/// what waits to go to it.
#[derive(Debug, Default)]
pub struct SideState {
    pub inbox: Inbox,
    /// The conversations it holds (`chat:<cv>`), each with its people as
    /// last told: writing marks pass only in conversations of at most 20.
    /// 0 until its state was read, which says that its person is a member.
    /// At most the connection's topics (`ws::MAX_TOPICS`).
    pub open: BTreeMap<String, usize>,
    pub chats: Hold,
    pub count: Hold,
    /// Whether the state of `chats` and of `chat_count` is being read for
    /// it on the writer: one read of each at most, which answers every ask
    /// made while it runs.
    reading: [bool; 2],
}

impl SideState {
    /// The page asks for `chats` or `chat_count`: whether a read of its
    /// state is to start, none of it being under way.
    pub fn ask(&mut self, topic: &'static str) -> bool {
        let i = usize::from(topic == COUNT);
        *self.hold(topic) = Hold::Asked;
        !std::mem::replace(&mut self.reading[i], true)
    }

    /// A read of the topic's state ended: whether the page still asks for
    /// it.
    fn answered(&mut self, topic: &'static str) -> bool {
        self.reading[usize::from(topic == COUNT)] = false;
        *self.hold(topic) == Hold::Asked
    }

    /// The read of the topic's state was refused: while the page still
    /// asks for it, its error goes through the queue and the connection
    /// holds it no more.
    pub fn refused(&mut self, topic: &'static str, frame: Text) {
        if !self.answered(topic) {
            return;
        }
        self.let_go(topic);
        if let Some(t) = self.inbox.refused(topic, frame) {
            self.let_go(t);
        }
    }

    fn hold(&mut self, topic: &str) -> &mut Hold {
        if topic == CHATS {
            &mut self.chats
        } else {
            &mut self.count
        }
    }

    /// Puts a frame of `chats` or `chat_count`; one that overflows lets the
    /// topic go until the page subscribes to it again.
    pub fn topic(&mut self, slot: Slot, frame: Text) {
        if let Some(t) = self.inbox.topic(slot, frame) {
            self.let_go(t);
        }
    }

    /// The connection holds `chats` or `chat_count` no more. The person's
    /// counts are kept with the open file while one of their connections
    /// holds either (`kept::Kept`).
    pub fn let_go(&mut self, topic: &str) {
        match topic {
            CHATS => self.chats = Hold::No,
            COUNT => self.count = Hold::No,
            _ => {}
        }
    }
}

/// One event connection of a person's session, as chat reaches it.
#[derive(Debug)]
pub struct Side {
    pub id: u64,
    pub person: String,
    /// The home the connection is for.
    pub home: String,
    /// Where it was opened from: an alert to it is judged by it.
    pub peer: Option<IpAddr>,
    /// Opened by a page in panel mode (`?panel=`): chat sends it no
    /// alert and no clear, and it follows no overview or badge.
    pub panel: bool,
    /// Made when chat first puts or asks something: a connection chat never
    /// reaches holds none.
    state: Mutex<Option<Box<SideState>>>,
    ready: Notify,
}

impl Side {
    /// Runs `f` on what the connection holds; tells its task when something
    /// waits for it after.
    pub fn with<T>(&self, f: impl FnOnce(&mut SideState) -> T) -> T {
        let (out, waits) = {
            let mut st = lock(&self.state);
            let st = st.get_or_insert_with(Box::default);
            let out = f(st);
            (out, !st.inbox.is_empty())
        };
        if waits {
            self.ready.notify_one();
        }
        out
    }

    /// A writing mark or a read mark for it.
    pub fn mark(&self, frame: Text) {
        self.with(|st| st.inbox.mark(frame));
    }

    /// An alert or a clear for it; none for a page in panel mode.
    pub fn alert(&self, frame: Text) {
        if self.panel {
            return;
        }
        self.with(|st| st.inbox.alert(frame));
    }

    /// The frame of a large change for it, beside the bus: only
    /// where it holds the conversation, and never a call to wake its task,
    /// which takes it when the change's pointer comes on the bus.
    pub fn large(&self, cv: &str, seq: i64, frame: &Text) {
        if let Some(st) = lock(&self.state).as_mut()
            && st.open.contains_key(cv)
        {
            st.inbox.large(cv, seq, frame.clone());
        }
    }

    /// Takes the frame of a large change told beside the bus.
    pub fn take_large(&self, cv: &str, seq: i64) -> Option<Text> {
        lock(&self.state).as_mut()?.inbox.take_large(cv, seq)
    }

    /// Whether it holds a conversation and was sent its state, so its
    /// person was a member when it was read: a subscription still being
    /// read, which someone who is not a member may have asked for, is told
    /// nobody's writing.
    pub fn reads(&self, cv: &str) -> bool {
        lock(&self.state)
            .as_ref()
            .is_some_and(|st| st.open.get(cv).is_some_and(|n| *n > 0))
    }

    /// Everything that waits for it, and the topics it holds no more once
    /// that is sent: told to load again, or refused.
    pub fn drain(&self) -> (Vec<Text>, Vec<&'static str>) {
        let mut st = lock(&self.state);
        let Some(st) = st.as_mut() else {
            return (Vec::new(), Vec::new());
        };
        let gone = st.inbox.let_go();
        (st.inbox.drain(), gone)
    }

    /// Waits until something waits for it.
    pub async fn ready(&self) {
        self.ready.notified().await;
    }
}

/// The event connections of people's sessions in the installation: at most
/// those open, 8 for each person and 64 in a building (`ws.rs`).
#[derive(Debug, Default)]
pub struct Registry {
    sides: Mutex<BTreeMap<u64, Arc<Side>>>,
    next: AtomicU64,
    /// Each home's chat file's epoch as last told: at most the
    /// installation's homes.
    epochs: Mutex<BTreeMap<String, String>>,
    /// When each person was last told of a conversation through an outside
    /// channel ([`super::alerts`]).
    pub told: Mutex<super::alerts::Told>,
    /// When each person's writing mark in a conversation was last passed:
    /// at most [`TYPING_HELD`], those older than
    /// [`super::conn::TYPING_EVERY_MS`] going first.
    typing: Mutex<std::collections::HashMap<(String, String, String), i64>>,
    /// The frames of conversations' changes made, every home's together:
    /// one for each way the readers holding a conversation see a change,
    /// never one for each reader or connection ([`change_at`]).
    pub frames_made: AtomicU64,
}

/// Writing marks whose pace is held at once: a building's 64 connections
/// writing in a few conversations each.
pub const TYPING_HELD: usize = 1_024;

impl Registry {
    /// A connection opens: chat reaches it from now; `panel` when a page in
    /// panel mode opened it.
    pub fn join(&self, person: &str, home: &str, peer: Option<IpAddr>, panel: bool) -> Arc<Side> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let s = Arc::new(Side {
            id,
            person: person.to_owned(),
            home: home.to_owned(),
            peer,
            panel,
            state: Mutex::new(None),
            ready: Notify::new(),
        });
        lock(&self.sides).insert(id, s.clone());
        s
    }

    /// A connection ended.
    pub fn leave(&self, id: u64) {
        lock(&self.sides).remove(&id);
    }

    /// Every connection now.
    pub fn sides(&self) -> Vec<Arc<Side>> {
        lock(&self.sides).values().cloned().collect()
    }

    /// Whether a person has a connection open now.
    pub fn has(&self, person: &str) -> bool {
        lock(&self.sides).values().any(|s| s.person == person)
    }

    /// A home's chat file's epoch, as the writer last told it.
    pub fn set_epoch(&self, home: &str, epoch: &str) {
        let mut e = lock(&self.epochs);
        if e.get(home).map(String::as_str) != Some(epoch) {
            e.insert(home.to_owned(), epoch.to_owned());
        }
    }

    pub fn epoch(&self, home: &str) -> Option<String> {
        lock(&self.epochs).get(home).cloned()
    }

    /// Whether a person's writing mark in a conversation passes at `now`:
    /// at most once in [`super::conn::TYPING_EVERY_MS`]; one that comes
    /// sooner, or while [`TYPING_HELD`] newer ones are held, is dropped.
    pub fn typing(&self, home: &str, cv: &str, person: &str, now: i64) -> bool {
        let every = super::conn::TYPING_EVERY_MS;
        let mut t = lock(&self.typing);
        let key = (home.to_owned(), cv.to_owned(), person.to_owned());
        if t.get(&key).is_some_and(|at| now - at < every) {
            return false;
        }
        if t.len() >= TYPING_HELD && !t.contains_key(&key) {
            t.retain(|_, at| now - *at < every);
            if t.len() >= TYPING_HELD {
                return false;
            }
        }
        t.insert(key, now);
        true
    }
}

// ------------------------------------------------------------------ frames

/// The last thing on a conversation's topic for someone who is out of it
/// (`ChatChange` with `out`): the number of the line that says so, with the
/// file's epoch.
pub fn out(epoch: &str, seq: i64) -> Json {
    json!({ "epoch": epoch, "seq": seq, "out": true })
}

/// A frame of one topic: `{"type": "changed", "topic", "data"}`.
fn changed(topic: &str, data: &Json) -> String {
    json!({ "type": "changed", "topic": topic, "data": data }).to_string()
}

/// `chat_clear` (`ChatClear`): a person's alerts of a conversation up to a
/// place are settled.
pub fn clear(home: &str, cv: &str, epoch: &str, up_to: i64) -> Text {
    json!({ "type": "chat_clear", "data": { "home": home, "conversation": cv, "epoch": epoch, "up_to": up_to } })
        .to_string()
        .into()
}

/// A connection subscribes to `chats` or `chat_count`: on the writer, the
/// person's overview is read with its counts, the connection holds the
/// topic from then, and the topic's state goes into its queue before
/// anything a later step tells it. Nothing when the page let the topic go
/// meanwhile.
pub async fn overview_state(
    core: &Arc<Core>,
    a: &Asker,
    side: Arc<Side>,
    topic: &'static str,
) -> Result<(), ApiError> {
    if !a.on {
        return Err(ApiError::chat_off());
    }
    may::before(a, &Act::Open)?;
    // The events its lines name are read off the writer first, once: the
    // state is made in its place among the writer's steps.
    if let Some(parts) = overview_told(core, a, side.clone(), topic, true).await? {
        super::events::ready(core, &a.home, parts.iter()).await;
        overview_told(core, a, side, topic, false).await?;
    }
    Ok(())
}

/// [`overview_state`]'s step on the writer. With `ask`, an overview whose
/// lines link events that are not held ([`super::events`]) is not told:
/// what its last messages hold is answered instead.
async fn overview_told(
    core: &Arc<Core>,
    a: &Asker,
    side: Arc<Side>,
    topic: &'static str,
    ask: bool,
) -> Result<Option<Vec<Json>>, ApiError> {
    let (me, core2, home) = (a.person.clone(), core.clone(), a.home.clone());
    members::on_file(core, &a.home, Want::Make, move |mut on| {
        // Counted from the file unless kept, and kept with it from now.
        let mut list = overview::collect(&mut on, &me, true, true)?;
        if ask && topic == CHATS && super::events::missing(&lock(&core2.model), overview::lines(&list)) {
            return Ok(Ok(Some(overview::lines(&list).cloned().collect())));
        }
        let badge = on.file.held.kept.badge(&me).unwrap_or_else(|| badge_of(&list));
        let state = (topic == CHATS).then(|| {
            let m = lock(&core2.model);
            let list = overview::render(&m, on.roster, &home, &me, &mut list, true, on.now);
            json!({ "type": "state", "topic": CHATS, "data": { "epoch": on.file.epoch, "conversations": list } })
                .to_string()
        });
        side.with(|st| {
            if !st.answered(topic) {
                return;
            }
            *st.hold(topic) = Hold::Held;
            let frame = state.unwrap_or_else(|| {
                let (unread, mentions) = badge;
                json!({ "type": "state", "topic": COUNT, "data": { "unread": unread, "mentions": mentions } })
                    .to_string()
            });
            st.topic(Slot::State(topic), frame.into());
        });
        Ok(Ok(None))
    })
    .await?
    .ok_or_else(ApiError::chat_off)
}

/// The badge of an overview's facts: conversations with unread, and
/// mentions.
fn badge_of(list: &[(Read, Option<Facts>)]) -> (u32, u32) {
    let facts = || list.iter().filter_map(|(_, f)| f.as_ref());
    let unread = facts().filter(|f| f.counts.unread > 0).count();
    let mentions = facts().map(|f| f.counts.mentions).sum();
    (u32::try_from(unread).unwrap_or(u32::MAX), mentions)
}

/// Turning chat off in a home ends every topic of chat on its connections.
pub fn off(core: &Core, home: &str) {
    core.bus.send(
        Topic::Chat(Arc::new(Change {
            home: home.to_owned(),
            off: true,
            ..Default::default()
        })),
        Json::Null,
    );
}

/// A home's chat file is another (erased and made anew, or restored): every
/// topic of chat on its connections is told to load again (`reload`), and
/// the page that does finds another epoch, which counts as `reset`.
pub fn reset(core: &Core, home: &str) {
    core.bus.send(
        Topic::Chat(Arc::new(Change {
            home: home.to_owned(),
            reset: true,
            ..Default::default()
        })),
        Json::Null,
    );
}

// ------------------------------------------------------------------ telling

/// What happened at one number of a conversation in a step.
#[derive(Debug, Default)]
struct At {
    /// The message whose change took it.
    row: Option<Row>,
    reply: Option<Row>,
    /// A change only this person sees whole ("Remove for me").
    only: Option<String>,
    /// The header changed with it.
    header: bool,
    /// `expired_before` moved with it.
    expired: bool,
    /// People out of the conversation with it.
    out: Vec<String>,
}

/// One conversation a step changed, read on the writer for telling.
struct Told {
    cv: String,
    read: Read,
    seqs: BTreeMap<i64, At>,
    /// The people whose connections hold it (`chat:<cv>`).
    holders: BTreeSet<String>,
    /// The places among its messages of the home each holder removed for
    /// themselves.
    hidden: BTreeSet<(String, i64)>,
    /// The facts of each person whose overview it changes, none when they
    /// are out of it; and whether their page may hold it.
    facts: BTreeMap<String, (Option<Facts>, bool)>,
    /// Who is out of it in the step, and with which number.
    outs: BTreeMap<String, i64>,
    /// People whose alerts of it are settled, up to a place.
    clears: Vec<(String, i64)>,
}

/// A step's changes are on the disk: tells whom they concern, on the
/// writer, in the order it wrote them. A failure is only logged: what was
/// stored stays stored, and a connection that misses a number reads it from
/// the disk. The conversations the step read (`Notes::loaded`) are taken
/// from the notes and used as they are.
pub fn emit(core: &Arc<Core>, home: &str, file: &mut ChatFile, roster: &Roster, notes: &mut Notes, now: i64) {
    core.chat_live.set_epoch(home, &file.epoch);
    if notes.messages.is_empty()
        && notes.changed.is_empty()
        && notes.out.is_empty()
        && notes.read.is_empty()
        && notes.mine.is_empty()
        && notes.expired.is_empty()
    {
        return;
    }
    let sides = core.chat_live.sides();
    if sides.is_empty() {
        // Nobody's counts are held with no connection to hold them.
        file.held.kept.clear();
        return;
    }
    if let Err(e) = emit_in(core, home, file, roster, notes, &sides, now) {
        tracing::warn!("chat: what a step of {home} changed was not told: {e}");
        // Counts half moved are counted again when next needed.
        file.held.kept.clear();
    }
}

/// The message whose change took a number: its new row at that place, else
/// the one changed with it.
fn row_at(conn: &rusqlite::Connection, cv: &str, seq: i64) -> Result<Option<Row>, String> {
    if let Some(r) = message::at_place(conn, cv, seq)?.filter(|r| r.rev == seq) {
        return Ok(Some(r));
    }
    // Its place from the lookup of changed messages alone, then its row: a
    // query of the row's columns would walk every place before the number.
    let place: Option<i64> = rusqlite::OptionalExtension::optional(
        conn.prepare_cached("SELECT place FROM message WHERE conversation = ?1 AND rev = ?2 AND rev > place")
            .map_err(|e| e.to_string())?
            .query_row(rusqlite::params![cv, seq], |r| r.get(0)),
    )
    .map_err(|e| e.to_string())?;
    match place {
        Some(p) => message::at_place(conn, cv, p),
        None => Ok(None),
    }
}

fn emit_in(
    core: &Arc<Core>,
    home: &str,
    file: &mut ChatFile,
    roster: &Roster,
    notes: &mut Notes,
    sides: &[Arc<Side>],
    now: i64,
) -> Result<(), String> {
    // The conversations as the step read them; any other is read here.
    let mut loaded_by_step = std::mem::take(&mut notes.loaded);
    let notes = &*notes;
    // What the connections of this home hold.
    let mut open: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut overview: BTreeSet<String> = BTreeSet::new();
    for s in sides.iter().filter(|s| s.home == home) {
        let st = lock(&s.state);
        let Some(st) = st.as_ref() else { continue };
        for cv in st.open.keys() {
            open.entry(cv.clone()).or_default().insert(s.person.clone());
        }
        if st.chats != Hold::No || st.count != Hold::No {
            overview.insert(s.person.clone());
        }
    }
    let ChatFile {
        conn, held, epoch, ..
    } = file;
    let epoch = epoch.clone();
    // Counts are kept only of people a connection holds them for.
    held.kept.only(|p| overview.contains(p));
    let mut badges: BTreeMap<String, Option<(u32, u32)>> = BTreeMap::new();
    // Every conversation the step touched.
    let mut cvs: BTreeSet<String> = BTreeSet::new();
    cvs.extend(notes.messages.iter().map(|c| c.conversation.clone()));
    cvs.extend(notes.changed.keys().cloned());
    cvs.extend(notes.out.iter().map(|o| o.conversation.clone()));
    cvs.extend(notes.read.iter().map(|(cv, _, _)| cv.clone()));
    cvs.extend(notes.mine.iter().map(|(cv, _)| cv.clone()));
    cvs.extend(notes.expired.keys().cloned());
    let mut told: Vec<Told> = Vec::new();
    for cv in cvs {
        let loaded = match loaded_by_step.remove(&cv) {
            Some(l) => l,
            None => match super::store::load(conn, &cv)? {
                Some(l) => l,
                None => continue,
            },
        };
        let holders = open.get(&cv).cloned().unwrap_or_default();
        let mut seqs: BTreeMap<i64, At> = BTreeMap::new();
        for c in notes.messages.iter().filter(|c| c.conversation == cv) {
            let row = message::at_place(conn, &cv, c.place)?;
            let reply = match row.as_ref().and_then(|r| r.reply_to) {
                Some(p) => message::at_place(conn, &cv, p)?,
                None => None,
            };
            let at = seqs.entry(c.seq).or_default();
            at.row = row;
            at.reply = reply;
            at.only = c.only.clone();
        }
        let mut outs: BTreeMap<String, i64> = BTreeMap::new();
        for o in notes.out.iter().filter(|o| o.conversation == cv) {
            seqs.entry(o.seq).or_default().out.push(o.person.clone());
            outs.insert(o.person.clone(), o.seq);
        }
        if let Some(n) = notes.changed.get(&cv) {
            seqs.entry(*n).or_default().header = true;
        }
        if let Some(n) = notes.expired.get(&cv) {
            let at = seqs.entry(*n).or_default();
            at.header = true;
            at.expired = true;
        }
        // A line of the conversation's own that came with being out or with
        // the header.
        if !holders.is_empty() {
            for (seq, at) in &mut seqs {
                if at.row.is_none() {
                    at.row = row_at(conn, &cv, *seq)?;
                }
            }
        }
        let mut hidden = BTreeSet::new();
        for at in seqs.values() {
            if let Some(r) = at.row.as_ref().filter(|r| r.by_home()) {
                for p in &holders {
                    if message::hidden_for(conn, p, &cv, r.place)? {
                        hidden.insert((p.clone(), r.place));
                    }
                }
            }
        }
        let header_too = seqs.values().any(|a| a.header);
        let read = Read {
            seq: held.seq(conn, &cv)?,
            epoch: epoch.clone(),
            newest: None,
            pins: if header_too && !holders.is_empty() {
                super::pins::of(conn, &cv)?
            } else {
                Vec::new()
            },
            marks: held.waiting_marks(&cv),
            loaded,
        };
        // Whose overview it changes: everyone in it, and who is out of it,
        // when its messages or header changed; the one whose mark or own
        // setting moved.
        let all = !seqs.is_empty();
        let mut who: BTreeSet<String> = BTreeSet::new();
        for p in &overview {
            let concerned = (all && (read.loaded.is_in(p) || outs.contains_key(p)))
                || notes.read.iter().any(|(c, q, _)| *c == cv && q == p)
                || notes.mine.iter().any(|(c, q)| *c == cv && q == p);
            if concerned {
                who.insert(p.clone());
            }
        }
        // Their counts kept with the open file, moved by what the step did
        // (`kept.rs`); the badge each had before the step's first move.
        let mut facts = BTreeMap::new();
        if !who.is_empty() {
            let changes: Vec<super::kept::Change<'_>> = seqs
                .iter()
                .map(|(seq, at)| super::kept::Change {
                    seq: *seq,
                    row: at.row.as_ref(),
                    only: at.only.as_deref(),
                    expired: at.expired,
                })
                .collect();
            let mut rows: BTreeMap<i64, Option<Arc<Row>>> = seqs
                .values()
                .filter_map(|a| a.row.as_ref())
                .map(|r| (r.place, Some(Arc::new(r.clone()))))
                .collect();
            for p in who {
                badges.entry(p.clone()).or_insert_with(|| held.kept.badge(&p));
                // Whether the page may hold it: when nothing is kept of the
                // person, it may.
                let had = held.kept.of(&p).is_none_or(|k| k.contains_key(&cv));
                let f = if read.loaded.is_in(&p) {
                    Some(held.follow(conn, &read, &p, &changes, &mut rows)?)
                } else {
                    held.kept.forget(&p, &cv);
                    None
                };
                facts.insert(p, (f, had));
            }
        }
        // Alerts settled: a mark that moved, being out, a message removed
        // (to each member who had not read it).
        let mut clears: Vec<(String, i64)> = Vec::new();
        for (c, p, seq) in &notes.read {
            if *c == cv {
                clears.push((p.clone(), *seq));
            }
        }
        for (p, seq) in &outs {
            clears.push((p.clone(), *seq));
        }
        for at in seqs.values() {
            if let Some(r) = at.row.as_ref().filter(|r| r.is_removed() && !r.is_line()) {
                for m in read.loaded.people() {
                    if header::mark_of(&read, m) < r.place {
                        clears.push((m.id.clone(), r.place));
                    }
                }
            }
        }
        told.push(Told {
            cv,
            read,
            seqs,
            holders,
            hidden,
            facts,
            outs,
            clears,
        });
    }
    // The badge of each person whose counts moved, where it changed (or
    // was not known before).
    let mut counts: BTreeMap<String, Text> = BTreeMap::new();
    for (p, before) in &badges {
        if let Some(after) = held.kept.badge(p)
            && *before != Some(after)
        {
            let f = changed(COUNT, &json!({ "unread": after.0, "mentions": after.1 }));
            counts.insert(p.clone(), f.into());
        }
    }
    // Made under the model's lock, sent after it.
    let mut events: Vec<(Change, Vec<Frame>)> = Vec::new();
    let mut summaries: Vec<(String, String, Text)> = Vec::new();
    let mut reads: Vec<(String, String, Text, bool)> = Vec::new();
    let mut shows: BTreeSet<String> = BTreeSet::new();
    let mut made = 0usize;
    {
        let m = lock(&core.model);
        let on = m.chat.on(home);
        for t in &told {
            let topic = format!("chat:{}", t.cv);
            for (seq, at) in &t.seqs {
                if t.holders.is_empty() {
                    break;
                }
                events.push(change_at(
                    &m, home, roster, t, &topic, &epoch, *seq, at, now, &mut made,
                ));
            }
            for (p, (f, had)) in &t.facts {
                let frame = match f {
                    Some(f) => changed(
                        CHATS,
                        &header::summary(&m, roster, home, p, &t.read, on, now, Some(f)),
                    ),
                    None if *had => changed(CHATS, &json!({ "id": t.cv, "removed": true })),
                    None => continue,
                };
                summaries.push((p.clone(), t.cv.clone(), frame.into()));
            }
            for p in t.read.loaded.people() {
                if super::person::shows_marks(&m, &p.id) {
                    shows.insert(p.id.clone());
                }
            }
            let few = t.read.loaded.people().count() <= header::SEEN_UP_TO;
            for (c, p, seq) in &notes.read {
                if *c == t.cv {
                    let f = json!({ "type": "read", "data": { "conversation": c, "epoch": epoch, "by": p, "seq": seq } });
                    reads.push((t.cv.clone(), p.clone(), f.to_string().into(), few));
                }
            }
        }
    }
    for (e, large) in events {
        // A change past the bus's bound: its frames, made once here, wait
        // in the side of each connection that holds the conversation, put
        // there before the pointer goes on the bus, so that the connection
        // finds its frame when the pointer comes. Being out that did
        // not fit waits nowhere: the connection reads the change, is refused
        // as no member, and is told it is out in its place (`conn.rs`).
        if !large.is_empty() {
            for s in sides.iter().filter(|s| s.home == home) {
                if let Some(f) = beside_for(&large, &s.person) {
                    s.large(&e.conversation, e.seq, &f.text);
                }
            }
        }
        if !e.frames.is_empty() || e.pointer.is_some() {
            core.bus.send(Topic::Chat(Arc::new(e)), Json::Null);
        }
    }
    core.chat_live
        .frames_made
        .fetch_add(u64::try_from(made).unwrap_or(u64::MAX), Ordering::Relaxed);
    // The alerts settled, each made once for its person, for every
    // connection of theirs in the installation; none for someone with none.
    let connected: BTreeSet<&str> = sides.iter().map(|s| s.person.as_str()).collect();
    let mut clears: Vec<(&str, Text)> = Vec::new();
    for t in &told {
        for (p, up_to) in &t.clears {
            if connected.contains(p.as_str()) {
                clears.push((p, clear(home, &t.cv, &epoch, *up_to)));
            }
        }
    }
    for s in sides {
        if s.home == home {
            deliver_here(s, &told, &summaries, &counts, &reads, &shows);
        }
        for (p, f) in &clears {
            if *p == s.person {
                s.alert(f.clone());
            }
        }
    }
    Ok(())
}

/// How a holder of a conversation sees one change of it: readers alike get
/// one frame, made once for them all.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Alike<'a> {
    /// Out of the conversation with it.
    Out,
    /// A member: the message as their lens shows it (none: its bare
    /// number), and the conversation's header, which is each reader's own.
    Member {
        view: Option<message::Lens>,
        header: Option<&'a str>,
    },
}

/// A holder's reader of the change, for its message's view.
fn reader_of<'a>(
    m: &'a crate::model::Model,
    roster: &'a Roster,
    home: &'a str,
    t: &Told,
    p: &'a str,
    now: i64,
) -> Reader<'a> {
    let start = t.read.loaded.person(p).and_then(|x| x.start).unwrap_or(0);
    Reader {
        m,
        r: roster,
        home,
        person: p,
        start,
        now,
    }
}

/// The frames of one number of a conversation for the people who hold it,
/// each made once for the people who see it alike ([`Alike`]), and those
/// that came out the same merged: the change for the bus, and in its
/// pointer form the frames that did not fit it. `made` counts the frames
/// made.
#[allow(clippy::too_many_arguments)]
fn change_at(
    m: &crate::model::Model,
    home: &str,
    roster: &Roster,
    t: &Told,
    topic: &str,
    epoch: &str,
    seq: i64,
    at: &At,
    now: i64,
    made: &mut usize,
) -> (Change, Vec<Frame>) {
    let l = &t.read.loaded;
    let hidden = |p: &str, row: &Row| t.hidden.iter().any(|(q, place)| q == p && *place == row.place);
    // The holders by how they see it, each kind's people in the holders'
    // order: at most the holders.
    let mut alike: BTreeMap<Alike<'_>, Vec<&str>> = BTreeMap::new();
    let changed_row = at.row.as_ref().map(|row| {
        let c = Changed {
            conversation: t.cv.clone(),
            seq,
            place: row.place,
            only: at.only.clone(),
        };
        (row, c)
    });
    for p in &t.holders {
        // Someone out later in the same step still gets what came before.
        let member = l.is_in(p) || t.outs.get(p).is_some_and(|s| *s > seq);
        let key = if at.out.contains(p) {
            Alike::Out
        } else if !member {
            continue;
        } else {
            let rd = reader_of(m, roster, home, t, p, now);
            let view = changed_row.as_ref().and_then(|(row, c)| {
                (!sync::bare_for(c, p, rd.start))
                    .then(|| message::lens(&rd, row, at.reply.as_ref(), hidden(p, row)))
            });
            Alike::Member {
                view,
                header: at.header.then_some(p.as_str()),
            }
        };
        alike.entry(key).or_default().push(p);
    }
    // It links events that are not held (`events.rs`): nothing here can say
    // what they are, so each connection reads the change itself.
    let mut linked: Vec<&Json> = Vec::new();
    let shown = [at.row.as_ref(), at.reply.as_ref()];
    linked.extend(shown.into_iter().flatten().filter_map(|r| r.parts.as_ref()));
    if at.header {
        linked.extend(super::pins::parts(&t.read.pins));
    }
    let unread = super::events::missing(m, linked.into_iter());
    let mut by_text: BTreeMap<String, (Vec<String>, bool, bool)> = BTreeMap::new();
    for (key, people) in alike {
        if unread
            && let Alike::Member { view, header } = &key
            && (view.is_some() || header.is_some())
        {
            continue;
        }
        let Some(first) = people.first().copied() else {
            continue;
        };
        let (data, out, small) = match &key {
            Alike::Out => (out(epoch, seq), true, true),
            Alike::Member { view, header } => {
                let mut data = json!({ "epoch": epoch, "seq": seq });
                if let (Some(_), Some(row)) = (view, &at.row) {
                    let rd = reader_of(m, roster, home, t, first, now);
                    data["message"] = message::view(&rd, row, at.reply.as_ref(), hidden(first, row));
                    #[cfg(test)]
                    check_alike(&people, &data["message"], |p| {
                        let rd = reader_of(m, roster, home, t, p, now);
                        message::view(&rd, row, at.reply.as_ref(), hidden(p, row))
                    });
                }
                if header.is_some() {
                    data["conversation"] = header::header(m, home, roster, first, &t.read, now);
                }
                if at.expired {
                    data["expired_before"] = json!(l.conv.expired_before);
                }
                (data, false, view.is_none() && header.is_none())
            }
        };
        *made += 1;
        let e = by_text.entry(changed(topic, &data)).or_default();
        e.0.extend(people.into_iter().map(str::to_owned));
        e.1 = out;
        e.2 = small;
    }
    let mut c = Change {
        home: home.to_owned(),
        conversation: t.cv.clone(),
        epoch: epoch.to_owned(),
        seq,
        frames: Vec::new(),
        pointer: None,
        off: false,
        reset: false,
    };
    let mut small: Vec<Frame> = Vec::new();
    for (text, (people, out, is_small)) in by_text {
        let f = Frame {
            text: text.into(),
            people,
            out,
        };
        if is_small {
            small.push(f);
        } else {
            c.frames.push(f);
        }
    }
    // Who is out, then the bare numbers, then the messages, as far as they
    // fit, being out too; the rest goes beside the bus, to the sides
    // of the connections that hold the conversation, and a page whose frame
    // was dropped there and whose person is now no member is told it is out
    // (`conn.rs`).
    small.sort_by_key(|f| !f.out);
    c.frames.splice(0..0, small);
    let large = bound(&mut c);
    if unread {
        c.pointer.get_or_insert(0);
    }
    (c, large)
}

/// A change of more than [`EVENT_BYTES`] is the pointer form: its frames
/// as far as they fit in their order (being out, bare numbers, messages)
/// stay on it, and the rest is given back, to wait beside the bus.
fn bound(c: &mut Change) -> Vec<Frame> {
    let size = c.bytes();
    if size <= EVENT_BYTES {
        return Vec::new();
    }
    c.pointer = Some(size);
    let mut kept = 0usize;
    let (on_bus, beside): (Vec<Frame>, Vec<Frame>) =
        std::mem::take(&mut c.frames).into_iter().partition(|f| {
            let b = f.text.len() + f.people.iter().map(|p| p.len() + 3).sum::<usize>();
            let keep = kept + b <= EVENT_BYTES;
            if keep {
                kept += b;
            }
            keep
        });
    c.frames = on_bus;
    beside
}

/// The frame of a large change that waits beside the bus for a person's
/// connections: theirs, unless it is their being out, which their
/// connection learns from the disk (`conn.rs`).
fn beside_for<'a>(large: &'a [Frame], person: &str) -> Option<&'a Frame> {
    large
        .iter()
        .find(|f| !f.out && f.people.iter().any(|p| p == person))
}

/// The last frame on a conversation's topic for someone out of it, made for
/// one connection (`ChatChange` with `out`).
pub fn out_frame(cv: &str, epoch: &str, seq: i64) -> Text {
    changed(&format!("chat:{cv}"), &out(epoch, seq)).into()
}

/// In the tests, each reader of a frame made for readers alike is answered
/// the message on their own as well, and must get the same: else the lens
/// left out something of the reader that the view reads.
#[cfg(test)]
fn check_alike(people: &[&str], made: &Json, own: impl Fn(&str) -> Json) {
    for p in people.iter().skip(1) {
        assert_eq!(
            &own(p),
            made,
            "{p} reads the message otherwise than the frame made for those alike"
        );
    }
}

/// Puts a step's frames for one connection of the home into its queue: the
/// overview's summaries and the badge for what it holds (made once for its
/// person on the writer), read marks for the conversations it holds, and
/// the people of each as they are now.
fn deliver_here(
    s: &Side,
    told: &[Told],
    summaries: &[(String, String, Text)],
    counts: &BTreeMap<String, Text>,
    reads: &[(String, String, Text, bool)],
    shows: &BTreeSet<String>,
) {
    s.with(|st| {
        for t in told {
            // Only where its state was read: one still being read stays
            // unconfirmed (`Side::reads`).
            if let Some(n) = st.open.get_mut(&t.cv)
                && *n > 0
            {
                *n = t.read.loaded.people().count();
            }
        }
        for (_, cv, frame) in summaries.iter().filter(|x| x.0 == s.person) {
            // One that overflows lets the topic go.
            if st.chats != Hold::Held {
                break;
            }
            st.topic(Slot::Summary(cv.clone()), frame.clone());
        }
        if st.count == Hold::Held
            && let Some(f) = counts.get(&s.person)
        {
            st.topic(Slot::Count, f.clone());
        }
        for (cv, by, frame, few) in reads {
            if !st.open.contains_key(cv) {
                continue;
            }
            // One's own mark to one's own pages; another's only where both
            // show their marks, in a conversation of at most 20.
            let mine = *by == s.person;
            if mine || (*few && shows.contains(by) && shows.contains(&s.person)) {
                st.inbox.mark(frame.clone());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_chat_never_reaches_holds_no_state_of_it() {
        let r = Registry::default();
        let s = r.join("u_amy", "p_home", None, false);
        assert!(lock(&s.state).is_none());
        assert!(!s.reads("cv_a"));
        assert_eq!(s.drain(), (Vec::new(), Vec::new()));
        assert!(lock(&s.state).is_none(), "asking makes nothing");
        s.mark("typing".into());
        assert!(lock(&s.state).is_some());
        assert_eq!(s.drain().0.len(), 1);
        r.leave(s.id);
    }

    #[test]
    fn a_change_counts_its_frames_and_their_people() {
        let c = Change {
            frames: vec![
                Frame {
                    text: "0123456789".into(),
                    people: vec!["u_amy".into(), "u_bob".into()],
                    out: false,
                },
                Frame {
                    text: "x".into(),
                    people: vec!["u_ted".into()],
                    out: true,
                },
            ],
            ..Default::default()
        };
        assert_eq!(c.bytes(), 10 + 8 + 8 + 1 + 8);
        assert_eq!(c.frame_for("u_bob").map(|f| &*f.text), Some("0123456789"));
        assert!(c.frame_for("u_ted").is_some_and(|f| f.out));
        assert!(c.frame_for("u_mia").is_none());
    }

    #[test]
    fn the_pointer_form_keeps_its_frames_within_the_bound_being_out_too() {
        let frame = |text: String, people: Vec<String>, out: bool| Frame {
            text: text.into(),
            people,
            out,
        };
        // A step that put 300 holders out at once, beside a large message.
        let many: Vec<String> = (0..300).map(|i| format!("u_person{i:03}")).collect();
        let mut c = Change {
            frames: vec![
                frame(r#"{"out":true}"#.into(), many.clone(), true),
                frame("1".into(), vec!["u_bob".into()], false),
                frame("x".repeat(3_000), vec!["u_amy".into()], false),
            ],
            ..Default::default()
        };
        let size = c.bytes();
        let beside = bound(&mut c);
        assert_eq!(c.pointer, Some(size));
        assert!(c.bytes() <= EVENT_BYTES, "{} bytes", c.bytes());
        assert!(c.frame_for("u_person000").is_none(), "being out did not fit");
        assert!(c.frame_for("u_bob").is_some(), "the bare number fits");
        assert!(c.frame_for("u_amy").is_none());
        // What did not fit waits beside the bus, being out among it.
        assert_eq!(beside.len(), 2);
        let is_out = |f: &Frame| f.out && f.people.iter().any(|p| p == "u_person000");
        assert!(beside.iter().any(is_out));
        // Amy's frame waits for her connections; being out waits nowhere,
        // and is read from the disk.
        assert!(beside_for(&beside, "u_amy").is_some_and(|f| f.text.len() == 3_000));
        assert!(beside_for(&beside, "u_person000").is_none());
        // Within the bound nothing changes.
        let mut small = Change {
            frames: vec![frame(r#"{"out":true}"#.into(), many[..10].to_vec(), true)],
            ..Default::default()
        };
        assert!(bound(&mut small).is_empty());
        assert!(small.pointer.is_none() && small.frame_for("u_person009").is_some());
        assert_eq!(
            serde_json::from_str::<Json>(&out_frame("cv_a", "k3m9q2rt7a4x", 9)).unwrap(),
            json!({ "type": "changed", "topic": "chat:cv_a", "data": { "epoch": "k3m9q2rt7a4x", "seq": 9, "out": true } })
        );
    }

    #[test]
    fn a_persons_writing_mark_passes_once_in_three_seconds_and_the_pace_held_is_bounded() {
        let r = Registry::default();
        let t = 1_000_000;
        assert!(r.typing("p_home", "cv_a", "u_amy", t));
        assert!(
            !r.typing("p_home", "cv_a", "u_amy", t + 2_999),
            "from any of her pages"
        );
        assert!(r.typing("p_home", "cv_b", "u_amy", t));
        assert!(r.typing("p_home", "cv_a", "u_bob", t));
        assert!(r.typing("p_home", "cv_a", "u_amy", t + 3_000));
        let r = Registry::default();
        for i in 0..TYPING_HELD {
            assert!(r.typing("p_home", "cv_a", &format!("u_{i}"), t));
        }
        assert!(!r.typing("p_home", "cv_a", "u_x", t + 1), "full of newer ones");
        assert!(r.typing("p_home", "cv_a", "u_x", t + 3_000), "the old ones went");
    }

    #[test]
    fn a_connection_lets_go_of_what_overflows() {
        let mut st = SideState {
            chats: Hold::Held,
            count: Hold::Held,
            ..Default::default()
        };
        for n in 0..=super::super::inbox::TOPIC_FRAMES {
            st.topic(Slot::Summary(format!("cv_{n}")), "s".into());
        }
        assert_eq!(st.chats, Hold::No, "the overview is to load again");
        assert_eq!(st.count, Hold::Held);
        st.let_go(COUNT);
        assert_eq!(st.count, Hold::No);
    }

    #[test]
    fn a_large_frame_waits_only_on_a_connection_that_holds_its_conversation() {
        let r = Registry::default();
        let s = r.join("u_amy", "p_home", None, false);
        let f: Text = "a large frame".into();
        s.large("cv_a", 3, &f);
        assert!(
            lock(&s.state).is_none(),
            "nothing made for a connection chat never reached"
        );
        s.with(|st| st.open.insert("cv_a".into(), 2));
        s.large("cv_b", 3, &f);
        s.large("cv_a", 3, &f);
        assert_eq!(s.take_large("cv_b", 3), None);
        assert_eq!(s.take_large("cv_a", 3).as_deref(), Some("a large frame"));
        assert_eq!(s.take_large("cv_a", 3), None, "taken once");
        assert!(s.drain().0.is_empty(), "not among what is drained");
        r.leave(s.id);
    }
}
