//! Writing a message (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Writing"):
//! `POST /chat/conversations/{cv}/messages`.
//!
//! The body is checked at the door ([`super::body`]); the person's and the
//! installation's pace are counted; then the message waits in its home's
//! queue ([`Queue`]): while one step of the writer is in flight, the
//! messages that come join the next, at most [`STEP_BYTES`] of them, so
//! that messages that wait together are stored together. A step is a call
//! to the writer that is waited for and never dropped, written with full
//! durability: a message is acknowledged once it is on the disk.
//!
//! In the step each message is checked against the conversation as it is:
//! its writer may write there; its key (`client_id`) answers a retry with
//! the message stored, for [`KEY_MS`]; a reply names a message stored or one
//! that waited with it by its key; its mentions are worked out once into
//! the people they alert; it takes the conversation's next number, a time
//! never earlier than the conversation's newest and, for one that waited on
//! the device, when it was written; and what is still to do for it is
//! stored with it ([`super::todo`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use axum::extract::State;
use homesm_base::time::{DAY, now_ms, parse_duration};
use homesm_rules::{MessageKey, MessageMention, MessageReplyTo, NotifyAction};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::oneshot;

use crate::api::{ApiError, Auth, Peer, R, St, created, ok};
use crate::core::{Core, lock};

use super::body::{self, Checked, Door, PartIn};
use super::conversations::{cv_id, key_ok};
use super::held::Held;
use super::may::{self, Act, Asker, View};
use super::members::{self, On, Want};
use super::message::{self, Row};
use super::pace;
use super::roster::Roster;
use super::route::{Path, Route, route};
use super::store::{self, Loaded};
use super::sync::Changed;
use super::things::{self, Thing};
use super::todo::{self, Handed};

/// How long a retry's key answers with the message stored; later it is
/// refused as too old.
pub const KEY_MS: i64 = 8 * DAY;
/// How long a message may have waited on the device: a page keeps what
/// waits for 7 days.
pub const MAX_WAITED_MS: i64 = 7 * DAY;
/// How long a message must have waited on the device for `written` to be
/// stored: a page shows the minute, so a wait shorter than a second (one
/// sent at once, or a clock's error) would only show the same time twice.
pub const WRITTEN_FROM_MS: i64 = 1_000;

/// How long a retry's key answers in a home at `now`: [`KEY_MS`], or the
/// home's keeping time of messages that holds then when it is shorter. The
/// night takes a message with its key once the keeping time took it, so
/// that a retry later than that, or one that waited longer on the device,
/// is refused as too old rather than stored a second time.
pub fn retry_ms(core: &Core, home: &str, now: i64) -> i64 {
    let days = lock(&core.model)
        .chat
        .settings(home)
        .map(|s| s.keep_at(now).messages);
    days.map_or(KEY_MS, |d| KEY_MS.min(i64::from(d) * DAY))
}
/// Messages stored in one step of the writer, in bytes of their parts.
pub const STEP_BYTES: usize = 64 * 1024;
/// Messages that wait in one home's queue: two minutes of the
/// installation's pace.
pub const MAX_QUEUED: usize = 256;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/chat/conversations/{cv}/messages", super::sync::page),
    route!(Post, "/chat/conversations/{cv}/messages", write),
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ViaIn {
    panel: String,
    #[serde(default, rename = "as")]
    as_: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    client_id: String,
    parts: Vec<PartIn>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    reply_to_key: Option<String>,
    #[serde(default)]
    picture: Option<String>,
    #[serde(default)]
    waited: Option<String>,
    #[serde(default)]
    via: Option<ViaIn>,
}

/// A message checked at the door, waiting to be stored.
#[derive(Debug, Clone)]
pub struct Draft {
    pub asker: Asker,
    pub cv: String,
    pub key: String,
    pub body: Checked,
    /// Those of the things it links that its writer may not see now, or
    /// that there are not: they refuse it.
    pub unseen: BTreeSet<Thing>,
    pub reply_to: Option<String>,
    pub reply_to_key: Option<String>,
    pub picture: Option<String>,
    /// How long it waited on the device, ms.
    pub waited: Option<i64>,
    /// Written at a wall panel: `{ panel, panel_name, as }`.
    pub via: Option<Json>,
    /// The writer was on the home network, as the access check decides it
    /// for the request that wrote it: what the rules' side judges a command
    /// of a run it starts by.
    pub at_home: bool,
}

impl Draft {
    fn size(&self) -> usize {
        self.body.parts.to_string().len()
    }
}

/// A message as a step stored it, or found it stored before with its key.
#[derive(Debug, Clone)]
pub struct Stored {
    pub row: Row,
    pub reply: Option<Row>,
    /// Stored before with this key: answered as it is now.
    pub again: bool,
    pub epoch: String,
    pub loaded: Loaded,
    pub roster: Arc<Roster>,
}

/// A message of the home that a rule's step writes, as the rules' side
/// hands it over (`homesm_rules::Output::Message`), its parts already in
/// the form they are stored in (`ChatPart` without `alt`).
#[derive(Debug, Clone)]
pub struct HomeDraft {
    /// The engine's key: the same key is the same message, answered with
    /// the message stored before.
    pub key: MessageKey,
    /// `home` for Family, else the conversation's `cv_` id.
    pub conversation: String,
    pub parts: Json,
    /// Whom it mentions: the members it alerts.
    pub mention: Option<MessageMention>,
    pub reply_to: Option<MessageReplyTo>,
    /// A camera's still that follows it (`super::pictures::still`): it is
    /// stored with its attachment `coming`, and the still arrives as a
    /// change of it with its own number.
    pub still: Option<super::pictures::Still>,
    /// Its buttons, at most [`MAX_BUTTONS`], with the end of the wait for
    /// them; a routine's button nothing waits for works [`BUTTONS_MS`], and
    /// the answers' buttons nothing waits for are written settled as no
    /// longer asked.
    pub buttons: Vec<NotifyAction>,
    pub wait_until: Option<i64>,
    /// It alerts nobody.
    pub quiet: bool,
    /// The person and the message of the person's words it holds.
    pub source: Option<(String, String)>,
    /// It is stored only until this instant; later nothing is written.
    pub store_by: i64,
    /// The person who last saved the document whose step wrote it: it is
    /// written only while they are in the conversation (`not_member`
    /// otherwise; docs/contracts/rules.md, "Only in conversations its saver
    /// is in"). `None`: nobody saved it, and nothing is written.
    pub saver: Option<String>,
}

impl HomeDraft {
    fn size(&self) -> usize {
        self.parts.to_string().len()
    }
}

/// The buttons of a message of the home, as a notification's.
pub const MAX_BUTTONS: usize = 3;
/// The characters of a button's label.
pub const MAX_LABEL: usize = 30;
/// How long a routine's button on a message nothing waits for works.
pub const BUTTONS_MS: i64 = 7 * DAY;

/// What a step did with a message of the home.
#[derive(Debug, Clone)]
pub enum HomeStored {
    /// Stored now, or before with the same key (`again`).
    Stored { row: Box<Row>, again: bool },
    /// The conversation has no member but the home: nothing was written.
    Nobody,
}

enum Job {
    Person {
        draft: Box<Draft>,
        tx: oneshot::Sender<Result<Stored, ApiError>>,
    },
    Home {
        draft: Box<HomeDraft>,
        tx: oneshot::Sender<Result<HomeStored, ApiError>>,
    },
}

impl Job {
    fn size(&self) -> usize {
        match self {
            Job::Person { draft, .. } => draft.size(),
            Job::Home { draft, .. } => draft.size(),
        }
    }
}

/// A message in a step, without where its answer goes.
enum Item {
    Person(Box<Draft>),
    Home(Box<HomeDraft>),
}

impl Item {
    fn cv(&self) -> &str {
        match self {
            Item::Person(d) => &d.cv,
            Item::Home(d) => &d.conversation,
        }
    }
}

/// What a step answers for one message.
enum Outcome {
    Person(Box<Result<Stored, ApiError>>),
    Home(Box<Result<HomeStored, ApiError>>),
}

/// Where the answer of a message goes.
enum Tx {
    Person(oneshot::Sender<Result<Stored, ApiError>>),
    Home(oneshot::Sender<Result<HomeStored, ApiError>>),
}

impl Tx {
    fn send(self, o: Outcome) {
        match (self, o) {
            (Tx::Person(t), Outcome::Person(x)) => {
                let x = *x;
                let _ = t.send(x);
            }
            (Tx::Home(t), Outcome::Home(x)) => {
                let x = *x;
                let _ = t.send(x);
            }
            (Tx::Person(t), Outcome::Home(_)) => {
                let _ = t.send(Err(ApiError::internal("chat: an answer of another kind")));
            }
            (Tx::Home(t), Outcome::Person(_)) => {
                let _ = t.send(Err(ApiError::internal("chat: an answer of another kind")));
            }
        }
    }
    fn fail(self, e: &ApiError) {
        match self {
            Tx::Person(t) => {
                let _ = t.send(Err(copy(e)));
            }
            Tx::Home(t) => {
                let _ = t.send(Err(copy(e)));
            }
        }
    }
}

/// A home's messages that wait to be stored, and whether a step is in
/// flight for them: at most [`MAX_QUEUED`].
#[derive(Default)]
pub struct Queue {
    jobs: VecDeque<Job>,
    busy: bool,
}

impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Queue")
            .field("waiting", &self.jobs.len())
            .field("busy", &self.busy)
            .finish()
    }
}

impl Queue {
    /// Whether a message waits or a step of the writer is in flight.
    pub fn busy(&self) -> bool {
        self.busy || !self.jobs.is_empty()
    }
    /// Messages waiting now.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
}

/// An error answered to each message of a step that failed.
fn copy(e: &ApiError) -> ApiError {
    let mut x = ApiError::new(e.status, e.code, e.message.clone());
    x.field = e.field.clone();
    x.retry_after_s = e.retry_after_s;
    x.limit = e.limit;
    x
}

/// Puts a message into its home's queue; when a drain must be started, the
/// number of what chat holds while on ([`super::state::Live::id`]) that it
/// works for.
fn queue_job(core: &Core, home: &str, job: Job) -> Result<Option<u64>, ApiError> {
    let mut m = lock(&core.model);
    let live = m
        .chat
        .homes
        .get_mut(home)
        .and_then(|h| h.live.as_mut())
        .ok_or_else(ApiError::chat_off)?;
    if live.queue.jobs.len() >= MAX_QUEUED {
        return Err(pace::too_many(1));
    }
    live.queue.jobs.push_back(job);
    Ok((!std::mem::replace(&mut live.queue.busy, true)).then_some(live.id))
}

/// Stores a message through its home's queue, waiting until it is on the
/// disk.
pub async fn submit(core: &Arc<Core>, home: &str, draft: Draft) -> Result<Stored, ApiError> {
    // Past the installation's cap of the disk a message is refused, after
    // pictures (`storage_low`).
    super::night::room(core, home, 0, false, now_ms())?;
    let (tx, rx) = oneshot::channel();
    if let Some(live) = queue_job(
        core,
        home,
        Job::Person {
            draft: Box::new(draft),
            tx,
        },
    )? {
        tokio::spawn(drain(core.clone(), home.to_owned(), live));
    }
    // A queue dropped with what chat held (chat turned off) answers none.
    rx.await.unwrap_or_else(|_| Err(ApiError::chat_off()))
}

/// Stores a message of the home through its home's queue, as a person's
/// is, waiting until it is on the disk.
pub async fn submit_home(core: &Arc<Core>, home: &str, draft: HomeDraft) -> Result<HomeStored, ApiError> {
    super::night::room(core, home, 0, false, now_ms())?;
    let (tx, rx) = oneshot::channel();
    let job = Job::Home {
        draft: Box::new(draft),
        tx,
    };
    if let Some(live) = queue_job(core, home, job)? {
        tokio::spawn(drain(core.clone(), home.to_owned(), live));
    }
    rx.await.unwrap_or_else(|_| Err(ApiError::chat_off()))
}

/// Takes the next messages of a home's queue, at most [`STEP_BYTES`] of
/// them and at least one; none when it is empty, and then no step is in
/// flight any more. None too once what chat held while on (`live`, by its
/// number) is gone: chat was turned off, and maybe on again, whose queue
/// has a drain of its own.
fn next(core: &Core, home: &str, live: u64) -> Option<Vec<Job>> {
    let mut m = lock(&core.model);
    let live = m
        .chat
        .homes
        .get_mut(home)
        .and_then(|h| h.live.as_mut())
        .filter(|l| l.id == live)?;
    let q = &mut live.queue;
    let mut out = Vec::new();
    let mut size = 0;
    while let Some(j) = q.jobs.front() {
        let s = j.size();
        if !out.is_empty() && size + s > STEP_BYTES {
            break;
        }
        size += s;
        if let Some(j) = q.jobs.pop_front() {
            out.push(j);
        }
    }
    if out.is_empty() {
        q.busy = false;
        return None;
    }
    Some(out)
}

/// Stores a home's queue, a step at a time, until it is empty or chat is
/// turned off (`live`: the number of what chat holds while on that the
/// drain works for, which it ends with). A step's work is noted in the step
/// itself ([`todo::noted`]), given over before its writers are answered, and
/// cleared after.
async fn drain(core: Arc<Core>, home: String, live: u64) {
    while let Some(jobs) = next(&core, &home, live) {
        // What the step stores counts toward what chat takes on the disk
        // until the night measures it again: its words and a row's own.
        let bytes: u64 = jobs
            .iter()
            .map(|j| u64::try_from(j.size()).unwrap_or(0).saturating_add(256))
            .fold(0, u64::saturating_add);
        let (items, txs): (Vec<Item>, Vec<Tx>) = jobs
            .into_iter()
            .map(|j| match j {
                Job::Person { draft, tx } => (Item::Person(draft), Tx::Person(tx)),
                Job::Home { draft, tx } => (Item::Home(draft), Tx::Home(tx)),
            })
            .unzip();
        let (c2, h2) = (core.clone(), home.clone());
        let r = members::on_file(&core, &home, Want::Make, move |mut on| {
            let retry = retry_ms(&c2, &h2, on.now);
            let out = step(&mut on, &items, retry)?;
            // Noted here, on the writer, once the step is on the disk: the
            // step that turns chat off may come right behind it, before the
            // work is given below.
            todo::noted(&c2, &h2, &out.1);
            Ok(Ok(out))
        })
        .await;
        match r {
            Ok(Some((list, handed))) => {
                super::night::added(&core, &home, bytes);
                todo::give(&core, &home, &handed);
                for (tx, x) in txs.into_iter().zip(list) {
                    tx.send(x);
                }
                todo::cleared(&core, &home, &handed).await;
            }
            Ok(None) => {
                for tx in txs {
                    tx.fail(&ApiError::chat_off());
                }
            }
            Err(e) => {
                for tx in txs {
                    tx.fail(&e);
                }
            }
        }
    }
}

type Outcomes = (Vec<Outcome>, Vec<Handed>);
/// A message in a step: its row, what it replies to, whether it was stored
/// before with its key, and the members its mentions alert.
type Found = (Row, Option<Row>, bool, BTreeSet<String>);

/// One message of a step as stored, with its conversation.
enum Done {
    Person(Box<(Found, Loaded)>),
    Home(Box<(HomeStored, BTreeSet<String>, Loaded)>),
}

/// One step of the writer: the messages, each whole or not at all, in one
/// transaction; the work of those stored new, to be handed over once the
/// step is on the disk. Nothing of what is still to do is cleared here.
/// `retry`: how long a retry's key answers ([`retry_ms`]).
fn step(on: &mut On<'_>, items: &[Item], retry: i64) -> Result<Outcomes, String> {
    let now = on.now;
    let roster = on.roster.clone();
    let epoch = on.file.epoch.clone();
    let crate::db::ChatFile { conn, held, .. } = &mut *on.file;
    let mut touched: Vec<String> = Vec::new();
    let mut convs: BTreeMap<String, Option<Loaded>> = BTreeMap::new();
    let r = (|| -> Result<Vec<Result<Done, ApiError>>, String> {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(items.len());
        for d in items {
            // `home` is Family, for a message of the home.
            let cv = match (d, d.cv()) {
                (Item::Home(_), store::HOME) => store::family(&tx)?.unwrap_or_default(),
                (_, cv) => cv.to_owned(),
            };
            if !convs.contains_key(&cv) {
                convs.insert(cv.clone(), store::load(&tx, &cv)?);
            }
            let Some(l) = convs.get(&cv).and_then(Option::as_ref) else {
                out.push(Err(ApiError::not_member()));
                continue;
            };
            touched.push(cv.clone());
            crate::db::exec_cached(&tx, "SAVEPOINT m", []).map_err(|e| e.to_string())?;
            let r = match d {
                Item::Person(p) => {
                    one(&tx, held, &roster, l, p, now, retry)?.map(|f| Done::Person(Box::new((f, l.clone()))))
                }
                Item::Home(h) => {
                    one_home(&tx, held, l, h, now)?.map(|(s, m)| Done::Home(Box::new((s, m, l.clone()))))
                }
            };
            match r {
                Ok(x) => {
                    crate::db::exec_cached(&tx, "RELEASE m", []).map_err(|e| e.to_string())?;
                    out.push(Ok(x));
                }
                Err(e) => {
                    tx.execute_batch("ROLLBACK TO m; RELEASE m")
                        .map_err(|e| e.to_string())?;
                    held.forget(&cv);
                    out.push(Err(e));
                }
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(out)
    })();
    let list = match r {
        Ok(x) => x,
        Err(e) => {
            for cv in &touched {
                held.forget(cv);
            }
            return Err(e);
        }
    };
    let mut handed = Vec::new();
    let mut new_one =
        |row: &Row, loaded: &Loaded, mentioned: &BTreeSet<String>, notes: &mut members::Notes| {
            notes.messages.push(Changed {
                conversation: row.conversation.clone(),
                seq: row.rev,
                place: row.place,
                only: None,
            });
            if let Some(t) = &row.todo {
                handed.push(Handed {
                    conversation: row.conversation.clone(),
                    place: row.place,
                    id: row.id.clone(),
                    todo: t.clone(),
                    wording: row.wording,
                    row: row.clone(),
                    loaded: loaded.clone(),
                    mentioned: mentioned.clone(),
                    marks: held.waiting_marks(&row.conversation),
                });
            }
        };
    let mut answers = Vec::with_capacity(list.len());
    for x in list {
        answers.push(match x {
            Err(e) => match items.get(answers.len()) {
                Some(Item::Home(_)) => Outcome::Home(Box::new(Err(e))),
                _ => Outcome::Person(Box::new(Err(e))),
            },
            Ok(Done::Person(b)) => {
                let ((row, reply, again, mentioned), loaded) = *b;
                if !again {
                    new_one(&row, &loaded, &mentioned, on.notes);
                }
                Outcome::Person(Box::new(Ok(Stored {
                    row,
                    reply,
                    again,
                    epoch: epoch.clone(),
                    loaded,
                    roster: roster.clone(),
                })))
            }
            Ok(Done::Home(b)) => {
                let (s, mentioned, loaded) = *b;
                if let HomeStored::Stored { row, again: false } = &s {
                    new_one(row, &loaded, &mentioned, on.notes);
                }
                Outcome::Home(Box::new(Ok(s)))
            }
        });
    }
    // What the writer tells after the step is made from the conversations
    // as the step read them: storing messages changes neither a
    // conversation's row nor its members.
    on.notes
        .loaded
        .extend(convs.into_iter().filter_map(|(cv, l)| Some((cv, l?))));
    Ok((answers, handed))
}

/// A message of the home stored before with this key.
fn home_by_key(conn: &Connection, cv: &str, key: &str) -> Result<Option<Row>, String> {
    let Some(place) = message::place_by_key(conn, cv, None, key)? else {
        return Ok(None);
    };
    Ok(message::at_place(conn, cv, place)?.filter(Row::by_home))
}

/// One message of the home in the step: stored new, found stored before by
/// its key, or nobody to write to; with the members its mentions alert.
fn one_home(
    conn: &Connection,
    held: &mut Held,
    l: &Loaded,
    d: &HomeDraft,
    now: i64,
) -> Result<Result<(HomeStored, BTreeSet<String>), ApiError>, String> {
    let cv = &l.conv.id;
    let key = d.key.as_text();
    if let Some(row) = home_by_key(conn, cv, &key)? {
        return Ok(Ok((
            HomeStored::Stored {
                row: Box::new(row),
                again: true,
            },
            BTreeSet::new(),
        )));
    }
    if now > d.store_by {
        return Ok(Err(ApiError::conflict(
            "too late: the step that wrote it no longer waits for it",
        )));
    }
    if !l.has(store::HOME, store::HOME) {
        return Ok(Err(ApiError::not_member()));
    }
    let people: BTreeSet<String> = l.people().map(|m| m.id.clone()).collect();
    if people.is_empty() {
        return Ok(Ok((HomeStored::Nobody, BTreeSet::new())));
    }
    // The document's saver is a member as the file is worked out now.
    if !d.saver.as_deref().is_some_and(|s| l.is_in(s)) {
        return Ok(Err(ApiError::not_member()));
    }
    let reply = match &d.reply_to {
        None => None,
        Some(MessageReplyTo::Message(id)) => message::by_id(conn, cv, id)?,
        // A step's message is found by its key while the key is kept, 8
        // days, as a person's is; a reply to an older one is written
        // without it, as it is after the night trims the keys.
        Some(MessageReplyTo::Key(k)) => home_by_key(conn, cv, &k.as_text())?.filter(|x| x.at >= now - KEY_MS),
    };
    let mentioned: BTreeSet<String> = match &d.mention {
        None => BTreeSet::new(),
        Some(MessageMention::Everyone) => people.clone(),
        Some(MessageMention::People(list)) => list.iter().filter(|p| people.contains(*p)).cloned().collect(),
    };
    let buttons = (!d.buttons.is_empty()).then(|| {
        let list: Vec<Json> = d
            .buttons
            .iter()
            .take(MAX_BUTTONS)
            .map(|b| {
                let label: String = b.label.chars().take(MAX_LABEL).collect();
                let mut x = json!({ "id": b.id, "label": label });
                if b.id.starts_with("routine.") {
                    x["routine"] = json!(true);
                }
                x
            })
            .collect();
        let b = json!({
            "list": list,
            "until": d.wait_until.unwrap_or(now + BUTTONS_MS),
            "run": d.key.run,
            "step": d.key.step,
        });
        // Answers nothing waits for (nobody whose answer counts is a
        // member, so the step's wait ended at once): written settled as no
        // longer asked, a routine's button working on for its 7 days.
        let asks = d.buttons.iter().any(|x| !x.id.starts_with("routine."));
        if asks && d.wait_until.is_none() {
            super::buttons::without_answers(&b, now, now, true)
        } else {
            b
        }
    });
    // The person's message whose words it holds, when that is in this
    // conversation: it goes with that message. Words passed on into
    // another conversation are no longer chat's to erase.
    let source = match &d.source {
        Some((p, m)) => message::by_id(conn, cv, m)?
            .filter(|r| r.author_kind == store::PERSON && r.author_id.as_deref() == Some(p.as_str())),
        None => None,
    };
    // Its source was removed or erased before it came: it is stored removed
    // at once, with the source's mark and a number of its own, holding
    // none of the words, alerting nobody and taking no still.
    let gone = source.as_ref().and_then(|r| r.removed.clone());
    let source_place = source.filter(|r| r.removed.is_none()).map(|r| r.place);
    let place = held.next(conn, cv)?;
    let at = held.newest_at(conn, cv)?.map_or(now, |t| t.max(now));
    if let Some(mark) = gone {
        crate::db::exec_cached(
            conn,
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, cause, source,
                                  reply_to, key, removed)
             VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', ?5, ?6, ?7, ?8, ?9)",
            params![
                cv,
                place,
                super::ids::message(place),
                at,
                json!({ "run": d.key.run, "step": d.key.step }).to_string(),
                d.source
                    .as_ref()
                    .map(|(p, m)| json!({ "person": p, "message": m }).to_string()),
                reply.as_ref().map(|x| x.place),
                key,
                mark.to_string(),
            ],
        )
        .map_err(|e| e.to_string())?;
        held.stored_at(cv, at);
        let row = message::at_place(conn, cv, place)?.ok_or("chat: a message just stored is not there")?;
        return Ok(Ok((
            HomeStored::Stored {
                row: Box::new(row),
                again: false,
            },
            BTreeSet::new(),
        )));
    }
    // A camera's still follows: the message says it is coming.
    let attachment = match &d.still {
        Some(s) => Some(super::pictures::coming(conn, cv, place, s, now)?),
        None => None,
    };
    // A message of the home alerts its members, unless it is quiet; it is
    // never said to the home. One that replies to a person's message
    // alerts that person as a reply.
    let replied = reply
        .as_ref()
        .filter(|x| x.author_kind == store::PERSON)
        .and_then(|x| x.author_id.as_deref());
    let todo = todo::with_reply(todo::of_new(!d.quiet, false), replied);
    crate::db::exec_cached(
        conn,
        "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, cause, source,
                              reply_to, parts, buttons, key, todo, attachment, source_place)
         VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            cv,
            place,
            super::ids::message(place),
            at,
            json!({ "run": d.key.run, "step": d.key.step }).to_string(),
            d.source
                .as_ref()
                .map(|(p, m)| json!({ "person": p, "message": m }).to_string()),
            reply.as_ref().map(|x| x.place),
            d.parts.to_string(),
            buttons.as_ref().map(Json::to_string),
            key,
            todo.as_ref().map(Json::to_string),
            attachment.as_ref().map(Json::to_string),
            source_place,
        ],
    )
    .map_err(|e| e.to_string())?;
    held.stored_at(cv, at);
    for p in &mentioned {
        crate::db::exec_cached(
            conn,
            "INSERT OR IGNORE INTO mention (person, conversation, place) VALUES (?1, ?2, ?3)",
            params![p, cv, place],
        )
        .map_err(|e| e.to_string())?;
    }
    let row = message::at_place(conn, cv, place)?.ok_or("chat: a message just stored is not there")?;
    Ok(Ok((
        HomeStored::Stored {
            row: Box::new(row),
            again: false,
        },
        mentioned,
    )))
}

/// One message in the step: stored new, or found stored before by its key,
/// which answers for `retry` ([`retry_ms`]).
fn one(
    conn: &Connection,
    held: &mut Held,
    r: &Roster,
    l: &Loaded,
    d: &Draft,
    now: i64,
    retry: i64,
) -> Result<Result<Found, ApiError>, String> {
    let a = &d.asker;
    let cv = &l.conv.id;
    let v = View::of(l, r, &a.person);
    if let Err(e) = may::may(a, &Act::Write, Some(&v)) {
        return Ok(Err(e));
    }
    let reply_of = |row: &Row| -> Result<Option<Row>, String> {
        match row.reply_to {
            Some(p) => message::at_place(conn, cv, p),
            None => Ok(None),
        }
    };
    // A retry: the message stored before, or its mark.
    if let Some(x) = message::by_key(conn, cv, &a.person, &d.key)? {
        if x.at < now - retry {
            return Ok(Err(ApiError::conflict("this key is too old to be sent again")));
        }
        let reply = reply_of(&x)?;
        return Ok(Ok((x, reply, true, BTreeSet::new())));
    }
    if d.waited.is_some_and(|w| w > MAX_WAITED_MS) {
        return Ok(Err(ApiError::conflict(
            "it waited more than 7 days: too old to be sent",
        )));
    }
    // Waited longer than the home keeps messages: the night may have taken
    // it with its key, and it would be stored a second time.
    if d.waited.is_some_and(|w| w > retry) {
        return Ok(Err(ApiError::conflict(
            "it waited longer than this home keeps its messages: too old to be sent",
        )));
    }
    if let Some(who) = d.via.as_ref().and_then(|x| x.get("as")).and_then(Json::as_str)
        && !l.is_in(who)
    {
        return Ok(Err(ApiError::invalid(
            "/via/as",
            "not someone in this conversation",
        )));
    }
    if let Some(t) = d.unseen.first() {
        return Ok(Err(things::refused(t)));
    }
    let start = l.person(&a.person).and_then(|m| m.start).unwrap_or(0);
    let reply = if let Some(id) = &d.reply_to {
        match message::by_id(conn, cv, id)?.filter(|x| x.place >= start && !x.is_line()) {
            Some(x) => Some(x),
            None => {
                return Ok(Err(ApiError::invalid(
                    "/reply_to",
                    "not a message of this conversation you may read",
                )));
            }
        }
    } else if let Some(k) = &d.reply_to_key {
        match message::by_key(conn, cv, &a.person, k)? {
            Some(x) => Some(x),
            None => {
                return Ok(Err(ApiError::invalid(
                    "/reply_to_key",
                    "no message of yours sent with this key here",
                )));
            }
        }
    } else {
        None
    };
    let alerted = match body::alerted(a, &v, l, r, &d.body.mentions, d.via.as_ref()) {
        Ok(x) => x,
        Err(e) => return Ok(Err(e)),
    };
    // Said to the home: it mentions the home, or replies to one of the
    // home's messages, however old; else heard where the home hears
    // everything.
    let said = l.has(store::HOME, store::HOME)
        && d.via.is_none()
        && (d.body.mentions.home || reply.as_ref().is_some_and(Row::by_home));
    let to_home =
        said || (l.has(store::HOME, store::HOME) && d.via.is_none() && l.conv.home_hears == "everything");
    let others = l.people().any(|m| m.id != a.person);
    let place = held.next(conn, cv)?;
    let attachment = match &d.picture {
        Some(cp) => match super::attach::take(conn, &a.person, cp, cv, place, now)? {
            Ok(x) => Some(x),
            Err(e) => return Ok(Err(e)),
        },
        None => None,
    };
    let at = held.newest_at(conn, cv)?.map_or(now, |t| t.max(now));
    let written = d.waited.filter(|w| *w >= WRITTEN_FROM_MS).map(|w| now - w);
    // Whose message it replies to, for that person's alert.
    let replied = reply
        .as_ref()
        .filter(|x| x.author_kind == store::PERSON)
        .and_then(|x| x.author_id.as_deref())
        .filter(|x| *x != a.person);
    let mut todo = todo::with_reply(todo::of_new(others, to_home), replied);
    if to_home && let Some(t) = todo.as_mut() {
        let reply_key = reply
            .as_ref()
            .filter(|x| x.by_home())
            .and_then(|x| x.key.as_deref());
        super::rules::work(t, d.at_home, said, reply_key);
    }
    let id = super::ids::message(place);
    crate::db::exec_cached(
            conn,
        "INSERT INTO message (conversation, place, id, rev, wording, at, written, kind, author_kind, author_id,
                              via, reply_to, parts, attachment, key, todo)
         VALUES (?1, ?2, ?3, ?2, ?2, ?4, ?5, 'text', 'person', ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            cv,
            place,
            id,
            at,
            written,
            a.person,
            d.via.as_ref().map(Json::to_string),
            reply.as_ref().map(|x| x.place),
            d.body.parts.to_string(),
            attachment.as_ref().map(Json::to_string),
            d.key,
            todo.as_ref().map(Json::to_string),
        ],
    )
    .map_err(|e| e.to_string())?;
    held.stored_at(cv, at);
    for p in &alerted {
        crate::db::exec_cached(
            conn,
            "INSERT OR IGNORE INTO mention (person, conversation, place) VALUES (?1, ?2, ?3)",
            params![p, cv, place],
        )
        .map_err(|e| e.to_string())?;
    }
    // The row as stored, without reading it back: for a long message that
    // walk reads its pages again.
    let row = Row {
        conversation: cv.clone(),
        place,
        id,
        rev: place,
        wording: place,
        at,
        written,
        edited: None,
        kind: "text".into(),
        author_kind: store::PERSON.into(),
        author_id: Some(a.person.clone()),
        via: d.via.clone(),
        cause: None,
        source: None,
        reply_to: reply.as_ref().map(|x| x.place),
        parts: Some(d.body.parts.clone()),
        system: None,
        attachment,
        reactions: None,
        buttons: None,
        handled: None,
        key: Some(d.key.clone()),
        todo,
        removed: None,
    };
    Ok(Ok((row, reply, false, alerted)))
}

/// The codes a message of the home is refused with, as the engine reads
/// them (`homesm_rules::Stored::Refused`).
fn refused(code: &str, why: impl Into<String>) -> homesm_rules::Stored {
    homesm_rules::Stored::Refused {
        code: code.to_owned(),
        why: why.into(),
    }
}

/// Writes a message of the home that a rule's step hands over, built on
/// the write step: through the home's queue, stored together with what
/// waits, acknowledged once it is on the disk, its work handed over after.
/// The engine's key is the message's key, so a step a restart runs again
/// is answered with the message it stored. Nothing is written after
/// `store_by`, while chat is off, where the home is no member, beyond the
/// installation's pace, or beyond a message's sizes; a conversation with no
/// member but the home is `Nobody`.
pub async fn home_message(core: &Arc<Core>, home: &str, d: HomeDraft, now: i64) -> homesm_rules::Stored {
    use homesm_rules::Stored;
    if core.demo_without_chat() || !lock(&core.model).chat.on(home) {
        return refused("chat_off", "chat is off in this home");
    }
    if now > d.store_by {
        return refused("failed", "too late: the step no longer waits for it");
    }
    let parts = d.parts.as_array().map_or(0, Vec::len);
    if parts > body::MAX_PARTS || d.size() > body::MAX_STORED || d.buttons.len() > MAX_BUTTONS {
        return refused(
            "failed",
            "the message is beyond a message's sizes: 50 parts, 16 KiB as stored, 3 buttons",
        );
    }
    if let Err(e) = pace::take_home_message(&mut lock(&core.model).chat, home, now) {
        return refused("limit_reached", e.message);
    }
    let still = d.still.clone();
    let r = submit_home(core, home, d).await;
    if !matches!(&r, Ok(HomeStored::Stored { again: false, .. })) {
        pace::give_back_home_message(&mut lock(&core.model).chat);
    }
    match r {
        Ok(HomeStored::Stored { row, again }) => {
            // Stored new with a still coming: the camera takes it now. One
            // stored removed, its source gone before it, takes none.
            if let (false, Some(s), false) = (again, still, row.is_removed()) {
                super::pictures::follow(core, home, &row, s);
            }
            if again {
                // Stored before with its key: the step's wait ends when its
                // buttons do as stored.
                let until = row
                    .buttons
                    .as_ref()
                    .and_then(|b| b.get("until"))
                    .and_then(Json::as_i64);
                return Stored::Again {
                    id: row.id,
                    at: row.at,
                    until,
                };
            }
            Stored::Stored(row.id)
        }
        Ok(HomeStored::Nobody) => Stored::Nobody,
        Err(e) if e.code == "chat_off" || e.code == "not_member" || e.code == "limit_reached" => {
            refused(e.code, e.message)
        }
        Err(e) => refused("failed", format!("{}: {}", e.code, e.message)),
    }
}

/// A wall panel a message is written at: the home's, with a PIN; what is
/// stored of it.
async fn via(core: &Arc<Core>, p: &crate::api::Principal, v: &ViaIn) -> Result<Json, ApiError> {
    let bad = || ApiError::invalid("/via/panel", "a wall panel of this home that has a PIN");
    let panel = crate::panels::find(core, p, &v.panel).await.map_err(|_| bad())?;
    if !panel.pin {
        return Err(bad());
    }
    let mut x = json!({ "panel": panel.id, "panel_name": panel.name });
    if let Some(who) = &v.as_ {
        if !who.starts_with("u_") {
            return Err(ApiError::invalid("/via/as", "a person's id"));
        }
        x["as"] = json!(who);
    }
    Ok(x)
}

fn picture_ok(s: &str) -> bool {
    s.strip_prefix("cp_").is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// `POST /chat/conversations/{cv}/messages`.
async fn write(
    State(core): St,
    Auth(p): Auth,
    Peer(peer): Peer,
    Path(cv): Path<String>,
    Door(b): Door<New>,
) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Write)?;
    let cv = cv_id(&cv)?;
    if !key_ok(&b.client_id) {
        return Err(ApiError::invalid("/client_id", "32 hexadecimal digits"));
    }
    if let Some(r) = &b.reply_to
        && super::ids::place_of(r).is_none()
    {
        return Err(ApiError::invalid("/reply_to", "a message's id"));
    }
    if b.reply_to.is_some() && b.reply_to_key.is_some() {
        return Err(ApiError::invalid("/reply_to_key", "a reply names one message"));
    }
    if let Some(k) = &b.reply_to_key
        && !key_ok(k)
    {
        return Err(ApiError::invalid("/reply_to_key", "32 hexadecimal digits"));
    }
    if let Some(cp) = &b.picture
        && !picture_ok(cp)
    {
        return Err(ApiError::invalid("/picture", "a picture's id"));
    }
    let waited = match &b.waited {
        Some(w) => {
            Some(parse_duration(w).ok_or_else(|| ApiError::invalid("/waited", "an ISO 8601 duration"))?)
        }
        None => None,
    };
    let body = body::check(&b.parts, b.picture.is_some())?;
    let via = match &b.via {
        Some(v) => Some(via(&core, &p, v).await?),
        None => None,
    };
    super::events::ready_for(&core, &p.home, &body.things).await;
    let unseen = things::unseen(&lock(&core.model), &p.home, &a.person, &body.things);
    let draft = Draft {
        asker: a.clone(),
        cv,
        key: b.client_id,
        body,
        unseen,
        reply_to: b.reply_to,
        reply_to_key: b.reply_to_key,
        picture: b.picture,
        waited,
        via,
        at_home: peer.is_some_and(crate::access::is_home_network),
    };
    pace::take_message(&mut lock(&core.model).chat, &p.home, &a.person, now_ms())?;
    let r = submit(&core, &p.home, draft).await;
    if !matches!(&r, Ok(s) if !s.again) {
        pace::give_back_message(&mut lock(&core.model).chat, &p.home, &a.person);
    }
    let s = r?;
    let o = super::sync::One {
        loaded: &s.loaded,
        epoch: &s.epoch,
        row: &s.row,
        reply: s.reply.as_ref(),
        hidden: false,
    };
    let v = super::sync::one_answer(&core, &a, &s.roster, o).await;
    if s.again { ok(v) } else { created(v) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::rights::{Chat, Level};

    fn draft(words: usize) -> Draft {
        Draft {
            asker: Asker {
                person: "u_amy".into(),
                home: "p_home".into(),
                chat: Chat {
                    level: Level::Full,
                    with: None,
                    admin: true,
                },
                on: true,
            },
            cv: "cv_a".into(),
            key: "0".repeat(32),
            body: Checked {
                parts: json!([{ "kind": "text", "text": "a".repeat(words) }]),
                mentions: Default::default(),
                things: Default::default(),
                words: true,
            },
            unseen: Default::default(),
            reply_to: None,
            reply_to_key: None,
            picture: None,
            waited: None,
            via: None,
            at_home: false,
        }
    }

    /// The number of what chat holds while on in the house's home.
    fn live(core: &Core) -> u64 {
        lock(&core.model).chat.homes["p_home"].live.as_ref().unwrap().id
    }

    fn queue<T>(core: &Core, f: impl FnOnce(&mut Queue) -> T) -> T {
        let mut m = lock(&core.model);
        let live = m
            .chat
            .homes
            .get_mut("p_home")
            .and_then(|h| h.live.as_mut())
            .unwrap();
        f(&mut live.queue)
    }

    /// A drain works for what chat held while on when it began, and ends
    /// with it: chat turned off and on again at once gives the home a queue
    /// with a drain of its own, from which the old drain takes nothing.
    #[tokio::test]
    async fn a_drain_ends_with_what_chat_held_while_on_and_never_serves_the_next() {
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let old = live(core);
        let s = lock(&core.model).chat.settings("p_home").cloned().unwrap();
        for on in [false, true] {
            let mut t = s.clone();
            t.on = on;
            lock(&core.model).chat.set("p_home", t);
        }
        let new = live(core);
        assert_ne!(old, new, "made anew");
        let (tx, _rx) = oneshot::channel();
        queue(core, |q| {
            q.busy = true;
            q.jobs.push_back(Job::Person {
                draft: Box::new(draft(1)),
                tx,
            });
        });
        assert!(next(core, "p_home", old).is_none(), "the old drain ends");
        assert_eq!(
            queue(core, |q| (q.len(), q.busy)),
            (1, true),
            "and leaves the new queue as it is"
        );
        assert_eq!(next(core, "p_home", new).map(|j| j.len()), Some(1));
    }

    #[tokio::test]
    async fn messages_that_wait_together_are_stored_together_up_to_64_kib_and_the_queue_is_bounded() {
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let mut answers = Vec::new();
        queue(core, |q| {
            q.busy = true;
            for _ in 0..10 {
                let (tx, rx) = oneshot::channel();
                answers.push(rx);
                q.jobs.push_back(Job::Person {
                    draft: Box::new(draft(16_000)),
                    tx,
                });
            }
        });
        let mut steps = Vec::new();
        while let Some(jobs) = next(core, "p_home", live(core)) {
            assert!(jobs.iter().map(Job::size).sum::<usize>() <= STEP_BYTES);
            steps.push(jobs.len());
        }
        assert_eq!(steps, [4, 4, 2], "four of 16 KiB in a step of 64 KiB");
        assert!(!queue(core, |q| q.busy), "no step in flight once it is empty");
        // One larger than a step is stored alone.
        queue(core, |q| {
            let (tx, _rx) = oneshot::channel();
            q.jobs.push_back(Job::Person {
                draft: Box::new(draft(70_000)),
                tx,
            });
        });
        assert_eq!(next(core, "p_home", live(core)).map(|j| j.len()), Some(1));
        // At most MAX_QUEUED wait: the next is told to try again.
        queue(core, |q| {
            q.busy = true;
            for _ in 0..MAX_QUEUED {
                let (tx, _rx) = oneshot::channel();
                q.jobs.push_back(Job::Person {
                    draft: Box::new(draft(1)),
                    tx,
                });
            }
        });
        let e = submit(core, "p_home", draft(1)).await.unwrap_err();
        assert_eq!(
            (e.code, e.limit),
            ("limit_reached", Some(crate::api::Limit::ChatPace))
        );
        assert_eq!(queue(core, |q| q.len()), MAX_QUEUED);
        drop(answers);
    }

    async fn family(core: &Arc<Core>) -> String {
        core.db
            .call(|d| {
                let f = d
                    .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                    .unwrap();
                store::family(&f.conn)
            })
            .await
            .unwrap()
            .unwrap()
    }

    async fn todo_of(core: &Arc<Core>, cv: &str, place: i64) -> Option<String> {
        let cv = cv.to_owned();
        core.db
            .call(move |d| {
                let f = d
                    .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                    .unwrap();
                f.conn
                    .query_row(
                        "SELECT todo FROM message WHERE conversation = ?1 AND place = ?2",
                        params![cv, place],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_step_stores_hands_over_and_only_then_clears_what_was_still_to_do() {
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let fam = family(core).await;
        // The writer holds all but one of the work it clears at once.
        let f2 = fam.clone();
        core.db
            .call(move |d| {
                let f = d
                    .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                    .unwrap();
                for i in 0..crate::chat::held::MAX_DONE - 1 {
                    f.held.handed(crate::chat::held::Given {
                        conversation: f2.clone(),
                        place: 1_000_000 + i64::try_from(i).unwrap(),
                        wording: 1,
                    });
                }
                Ok(())
            })
            .await
            .unwrap();
        let mut d = draft(10);
        d.cv = fam.clone();
        let r = members::on_file(core, "p_home", Want::Make, move |mut on| {
            Ok(Ok(step(&mut on, &[Item::Person(Box::new(d))], KEY_MS)?))
        })
        .await
        .unwrap()
        .unwrap();
        let (out, handed) = r;
        assert!(matches!(&out[..], [Outcome::Person(b)] if b.is_ok()));
        assert_eq!(handed.len(), 1, "Family has others to alert");
        let place = handed[0].place;
        assert_eq!(handed[0].alerts(), todo::Alerts::Everyone);
        assert!(!handed[0].home_hears());
        // Stored, and nothing of what it still has to do cleared: a crash now
        // hands it over again at the next start.
        assert!(todo_of(core, &fam, place).await.is_some());
        // Given over, then cleared: the writer held enough to clear at once.
        todo::give(core, "p_home", &handed);
        todo::cleared(core, "p_home", &handed).await;
        assert_eq!(todo_of(core, &fam, place).await, None);
    }

    /// A step's work noted in the step and given over before chat is turned
    /// off, whose clearing reaches the writer behind the step that turns it
    /// off: the switch's own close writes it cleared, and the clearing opens
    /// no file while chat is off.
    #[tokio::test]
    async fn work_given_before_the_switch_is_cleared_as_the_file_closes_and_no_file_opens_after() {
        use crate::chat::tests_join::{behind, hold_writer, request};
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let fam = family(core).await;
        let mut d = draft(10);
        d.cv = fam.clone();
        let c = core.clone();
        let (_, handed) = members::on_file(core, "p_home", Want::Make, move |mut on| {
            let out = step(&mut on, &[Item::Person(Box::new(d))], KEY_MS)?;
            todo::noted(&c, "p_home", &out.1);
            Ok(Ok(out))
        })
        .await
        .unwrap()
        .unwrap();
        let place = handed[0].place;
        todo::give(core, "p_home", &handed);
        let (go, held) = hold_writer(core).await;
        let off = request(core, "u_amy", "PUT", "/chat".into(), Some(json!({ "on": false })));
        behind(core, 1).await;
        let (c, h) = (core.clone(), handed.clone());
        let clear = tokio::spawn(async move { todo::cleared(&c, "p_home", &h).await });
        behind(core, 2).await;
        go.send(()).unwrap();
        held.await.unwrap().unwrap();
        assert_eq!(off.await.unwrap().0, axum::http::StatusCode::OK);
        clear.await.unwrap();
        let open = core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap();
        assert!(!open, "the clearing opens no file while chat is off");
        let c = crate::db::open_read(&crate::db::chat_path(&x.h.dir, "p_home").unwrap()).unwrap();
        let todo: Option<String> = c
            .query_row(
                "SELECT todo FROM message WHERE conversation = ?1 AND place = ?2",
                params![fam, place],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(todo, None, "cleared as the file closed");
    }

    /// The step that turns chat off reaches the writer right behind a
    /// drain's step, before the drain gives that step's work over: the work
    /// is noted in the drain's own step, so the switch finds it and clears
    /// it as it closes the file, and a start with chat on again does not
    /// hand it over a second time.
    #[tokio::test]
    async fn a_switch_right_behind_a_drains_step_clears_its_work_as_the_file_closes() {
        use crate::chat::tests_join::{behind, hold_writer, mark_writer, request};
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let fam = family(core).await;
        let mut d = draft(10);
        d.cv = fam.clone();
        let (go, held) = hold_writer(core).await;
        let c = core.clone();
        let sent = tokio::spawn(async move { submit(&c, "p_home", d).await });
        behind(core, 1).await;
        let off = request(core, "u_amy", "PUT", "/chat".into(), Some(json!({ "on": false })));
        behind(core, 2).await;
        // A step behind the switch tells this thread once the writer ran it.
        let (ran, after) = mark_writer(core);
        behind(core, 3).await;
        go.send(()).unwrap();
        // The test's runtime has one thread, held here: the drain cannot give
        // its step's work over before the writer ran the switch.
        ran.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        held.await.unwrap().unwrap();
        after.await.unwrap().unwrap();
        assert_eq!(off.await.unwrap().0, axum::http::StatusCode::OK);
        let place = sent.await.unwrap().unwrap().row.place;
        let open = core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap();
        assert!(!open, "no file opens while chat is off");
        let c = crate::db::open_read(&crate::db::chat_path(&x.h.dir, "p_home").unwrap()).unwrap();
        let todo: Option<String> = c
            .query_row(
                "SELECT todo FROM message WHERE conversation = ?1 AND place = ?2",
                params![fam, place],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(todo, None, "cleared as the file closed");
        assert!(
            lock(&core.model)
                .chat
                .homes
                .get("p_home")
                .is_none_or(|h| h.given.is_empty()),
            "nothing is left noted"
        );
    }

    fn home_draft(cv: &str, pass: u32, store_by: i64) -> HomeDraft {
        HomeDraft {
            key: MessageKey {
                run: "op_run_a".into(),
                step: "ask".into(),
                pass,
            },
            conversation: cv.into(),
            parts: json!([{ "kind": "text", "text": "Who takes the bins out?" }]),
            mention: Some(MessageMention::People(vec!["u_ted".into(), "u_carl".into()])),
            reply_to: None,
            still: None,
            buttons: vec![
                NotifyAction {
                    id: "mine".into(),
                    label: "I will".into(),
                    link: None,
                },
                NotifyAction {
                    id: "routine.bins".into(),
                    label: "Remind me later, please, in an hour".into(),
                    link: None,
                },
            ],
            wait_until: None,
            quiet: false,
            source: Some(("u_amy".into(), "m_aaaaaaaa1".into())),
            store_by,
            saver: Some("u_amy".into()),
        }
    }

    #[tokio::test]
    async fn a_message_of_the_home_is_stored_once_for_its_key_and_never_after_its_instant() {
        use homesm_rules::Stored as S;
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let now = now_ms();
        let fam = family(core).await;
        let S::Stored(id) = home_message(core, "p_home", home_draft("home", 1, now + 8_000), now).await
        else {
            panic!("not stored");
        };
        // The same key is the same message, with when it was written and
        // when its buttons stop working as stored.
        let again = home_message(core, "p_home", home_draft("home", 1, now + 8_000), now).await;
        let S::Again {
            id: id2,
            at,
            until: again_until,
        } = again
        else {
            panic!("not found again: {again:?}");
        };
        assert_eq!(id2, id);
        assert!(at >= now);
        let place = super::super::ids::place_of(&id).unwrap();
        let row = core
            .db
            .call({
                let fam = fam.clone();
                move |d| {
                    let f = d
                        .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                        .unwrap();
                    message::at_place(&f.conn, &fam, place)
                }
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.author_kind.as_str(), row.author_id.as_deref()),
            ("home", None)
        );
        assert_eq!(row.cause, Some(json!({ "run": "op_run_a", "step": "ask" })));
        assert_eq!(
            row.source,
            Some(json!({ "person": "u_amy", "message": "m_aaaaaaaa1" }))
        );
        // Nothing waits for its answer: settled as no longer asked when
        // written, the routine's button working on.
        let b = row.buttons.unwrap();
        assert_eq!(b["list"].as_array().map(Vec::len), Some(1));
        assert_eq!(b["list"][0]["routine"], json!(true));
        assert_eq!(b["list"][0]["label"].as_str().unwrap().chars().count(), MAX_LABEL);
        assert_eq!(
            (b["went"].clone(), b["no_longer_asked"].clone()),
            (json!(["mine"]), json!(true))
        );
        let until = b["until"].as_i64().unwrap();
        assert!(
            until >= now + BUTTONS_MS && until <= now_ms() + BUTTONS_MS,
            "nothing waits: 7 days"
        );
        assert_eq!(again_until, Some(until), "told as stored");
        // Ted is in Family and is alerted; Carl is not in it.
        assert!(row.todo.is_some());
        // After its instant nothing is written.
        let late = home_message(core, "p_home", home_draft("home", 2, now - 1), now).await;
        assert!(
            matches!(&late, S::Refused { code, .. } if code == "failed"),
            "{late:?}"
        );
        // Not where the home is no member, and not while chat is off.
        let r = x
            .put(
                "POST",
                "/chat/conversations",
                json!({ "kind": "group", "client_id": "b".repeat(32), "members": [{ "kind": "person", "id": "u_ted" }] }),
            )
            .await;
        let cv = r["id"].as_str().unwrap().to_owned();
        let r = home_message(core, "p_home", home_draft(&cv, 3, now + 8_000), now).await;
        assert!(
            matches!(&r, S::Refused { code, .. } if code == "not_member"),
            "{r:?}"
        );
        x.put("PUT", "/chat", json!({ "on": false })).await;
        let r = home_message(core, "p_home", home_draft("home", 4, now + 8_000), now).await;
        assert!(
            matches!(&r, S::Refused { code, .. } if code == "chat_off"),
            "{r:?}"
        );
    }

    #[tokio::test]
    async fn a_conversation_with_no_member_but_the_home_writes_nothing() {
        use homesm_rules::Stored as S;
        let x = crate::chat::tests_rights::house().await;
        let core = x.core();
        let now = now_ms();
        core.db
            .call(|d| {
                let f = d.chat("p_home", crate::db::ChatOpen::Existing, now_ms())?.unwrap();
                f.conn
                    .execute_batch(
                        "INSERT INTO conversation (id, kind, made) VALUES ('cv_empty', 'group', 0);
                         INSERT INTO member (conversation, kind, id, since) VALUES ('cv_empty', 'home', 'home', 0);",
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        let r = home_message(core, "p_home", home_draft("cv_empty", 1, now + 8_000), now).await;
        assert_eq!(r, S::Nobody);
    }
}
