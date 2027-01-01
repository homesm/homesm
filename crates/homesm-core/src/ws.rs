//! The event connection, `/ws/v1/events` (docs/contracts/api.md, "The event
//! connection"): a page subscribes to the topics it shows and receives the
//! current state, then only changes. Nothing is polled. A connection whose
//! person may no longer use the home (their hours ended, their rights now
//! allow only the home's network, their session ended) is told why and
//! closed: at the instant the hours end, and when who may use the home
//! changes. At the core's stop every connection, on the home's listener and
//! through the tunnel door alike, is told that the server is going away
//! (close code 1001) and ends; the page connects again as after any restart.
//! A connection the core hears nothing from is pinged by [`PING`] of
//! silence, at a point of one grid counted from the core's first event
//! connection, not by the clock ([`ping_origin`]), with every connection
//! that fell silent within the same step of it ([`ping_step`]), and ended
//! when it answers nothing for [`PONG_WAIT`] after its ping; one whose
//! frame is not written within [`PONG_WAIT`], nor while a ping is out by
//! that ping's end (a client that reads nothing), is ended too.
//! A connection is for one home: `/ws/v1/events` for the
//! request's home, `/api/v1/homes/{id}/events` for another of this
//! installation; its topics are that home's. Chat's topics, ops and
//! messages are chat's own part of the connection (chat/conn.rs); the topic
//! `energy` is held and sent by its own part (energy/live.rs, `Conn`).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde_json::{Value as Json, json};
use tokio::sync::broadcast::error::RecvError;

use crate::api::{ApiError, Peer, Principal, principal_in};
use crate::core::{Core, lock};
use crate::events::{Event, Topic};
use crate::model::{Model, Right, ValueKey};
use crate::readings::{Reading, Readings};

/// Connections per person, topics per connection, readings per message.
/// Each is counted by the core the connections are open on ([`Open`]).
pub const MAX_CONNECTIONS: usize = 8;
/// Connections in a building, everyone's together.
pub const MAX_BUILDING_CONNECTIONS: usize = 64;
pub const MAX_TOPICS: usize = 200;
/// The least time between two frames of readings of a connection whose
/// readings need not go at once: what changes meanwhile joins into the
/// next one ([`Joined`]).
pub const JOIN: std::time::Duration = std::time::Duration::from_millis(100);
/// The largest frame a client may send.
pub const MAX_FRAME: usize = 64 * 1024;
/// An event connection's read buffer, for what a client sends: its
/// subscriptions, read and writing marks and pings, a few hundred bytes
/// each, a page's first subscription a few KiB. Each connection holds it,
/// and tungstenite zeroes up to this much of it each time the connection's
/// task wakes and looks for a frame, which for a page or a phone that only
/// receives is every frame sent to it (its own 128 KiB took 6 to 11 % of a
/// chat message's processor time). A frame larger than it, up to
/// [`MAX_FRAME`], is read in several reads. A linked home's event
/// connection reads the browser's frames with it too (`homes::proxy`).
pub const READ_BUFFER: usize = 4 * 1024;
const _: () = assert!(READ_BUFFER < MAX_FRAME);

/// How long the core waits to hear from a connection before it pings it.
/// A page pings every 110 s, so a connection the page keeps pinging is
/// never pinged by the core; a client that sends nothing of its own is
/// pinged once each two minutes, one wake of the core for it.
pub const PING: std::time::Duration = std::time::Duration::from_secs(120);

/// How long the core waits for any answer to its ping before it ends the
/// connection, and the time each frame of a connection is written within,
/// while a ping is out no later than that ping's end.
/// A WebSocket client answers a ping by itself, so a connection that
/// answers nothing for this long after a ping is dead: a phone that left
/// the home's Wi-Fi without a word, whose connection the hub's TCP would
/// hold for a quarter of an hour. Such a connection is gone within
/// [`PING`] and this of its last frame, two and a half minutes. Ending it
/// lets its person go as connected (its count and its place among chat's
/// connections), so that their mentions and direct messages go as for
/// someone with no page open.
pub const PONG_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// What a connection's pings take: the silence before a ping, and the wait
/// for its answer, which is also the time a frame is written within.
#[derive(Debug, Clone, Copy)]
struct Pings {
    /// Pinged after this of silence ([`PING`]).
    silence: std::time::Duration,
    /// Ended this after an unanswered ping, and when a frame is not written
    /// within it ([`PONG_WAIT`]), while a ping is out by that ping's end.
    wait: std::time::Duration,
}

/// The pings of every connection of the core.
const PINGS: Pings = Pings {
    silence: PING,
    wait: PONG_WAIT,
};

/// The event connections open on a core now (`Core::events_open`), each
/// person's and everyone's together, for [`MAX_CONNECTIONS`] and
/// [`MAX_BUILDING_CONNECTIONS`]: counted per core, so that two cores in one
/// program (tests, side by side) never take from each other's count. One
/// entry per person with a connection open, at most the home's people. A
/// demo counts its visitors' the same way, by where they come from
/// (`Demo::place`).
#[derive(Debug, Default)]
pub struct Open {
    by_person: Mutex<HashMap<String, usize>>,
    total: std::sync::atomic::AtomicUsize,
}

impl Open {
    fn count(&self, person: &str, delta: isize) -> usize {
        let mut map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        let n = map.get(person).copied().unwrap_or(0);
        let n = n.saturating_add_signed(delta);
        if n == 0 {
            map.remove(person);
        } else {
            map.insert(person.to_owned(), n);
        }
        n
    }

    /// How many event connections a person has open on this core now.
    pub fn of(&self, person: &str) -> usize {
        let map = self.by_person.lock().unwrap_or_else(|e| e.into_inner());
        map.get(person).copied().unwrap_or(0)
    }

    /// Everyone's event connections open on this core now.
    pub fn total(&self) -> usize {
        self.total.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The wall panel a page in panel mode names in the connection's address
/// (`?panel=pn_…`), as it was given.
fn panel_of(query: Option<&str>) -> Option<String> {
    query?
        .split('&')
        .filter_map(|kv| kv.split_once('=').or(Some((kv, ""))))
        .find(|(k, _)| *k == "panel")
        .map(|(_, v)| v.to_owned())
}

/// Asks that a browser's event connection through the relay come from a
/// page of the home it reaches. The homes' names share one domain, so a
/// page of another home, or of anything else under it, would open the
/// connection with this home's cookie. The home's own pages name the
/// address they asked (`Origin` is `Host`), the app's link has no cookie,
/// and what is no browser sends no `Origin`.
pub struct OwnPage;

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for OwnPage {
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        let ext = &parts.extensions;
        let browsers =
            ext.get::<crate::access::Relayed>().is_some() && crate::access::Linked::of(ext).is_none();
        if browsers && !crate::mcp::same_origin(&parts.headers) {
            return Err(ApiError::forbidden("a page of another address asks"));
        }
        Ok(OwnPage)
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn events(
    _: OwnPage,
    State(core): State<Arc<Core>>,
    peer: Peer,
    pq: crate::api::PostQuantum,
    linked: crate::app_link::LinkMark,
    headers: HeaderMap,
    home: Option<axum::Extension<crate::installation::InHome>>,
    query: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    events_with(core, peer, pq, linked, headers, home, query, ws, PINGS).await
}

/// [`events`] with a connection whose pings are the tests' short ones
/// ([`TEST_PING`], [`TEST_PONG_WAIT`]).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn events_pinged(
    State(core): State<Arc<Core>>,
    peer: Peer,
    pq: crate::api::PostQuantum,
    linked: crate::app_link::LinkMark,
    headers: HeaderMap,
    home: Option<axum::Extension<crate::installation::InHome>>,
    query: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    events_with(
        core,
        peer,
        pq,
        linked,
        headers,
        home,
        query,
        ws,
        Pings {
            silence: TEST_PING,
            wait: TEST_PONG_WAIT,
        },
    )
    .await
}

/// The silence after which a test's connection is pinged
/// ([`events_pinged`]): short, so that a test sees a ping and its end.
#[cfg(test)]
pub(crate) const TEST_PING: std::time::Duration = std::time::Duration::from_secs(1);

/// The wait for the answer to a test's ping, and the time a frame of a
/// test's connection is written within: [`TEST_PING`] scaled as
/// [`PONG_WAIT`] is to [`PING`].
#[cfg(test)]
pub(crate) const TEST_PONG_WAIT: std::time::Duration = std::time::Duration::from_millis(250);
#[cfg(test)]
const _: () =
    assert!(TEST_PONG_WAIT.as_millis() * PING.as_millis() == TEST_PING.as_millis() * PONG_WAIT.as_millis());

#[allow(clippy::too_many_arguments)]
async fn events_with(
    core: Arc<Core>,
    Peer(peer): Peer,
    crate::api::PostQuantum(pq): crate::api::PostQuantum,
    crate::app_link::LinkMark(linked): crate::app_link::LinkMark,
    headers: HeaderMap,
    home: Option<axum::Extension<crate::installation::InHome>>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    ws: WebSocketUpgrade,
    pings: Pings,
) -> Response {
    let named = home.as_ref().map(|h| h.0.0.as_str());
    // Before the person is judged: what ends their use of the home while the
    // connection is being opened is seen by it as soon as it is open.
    let judged = Judged::now(&core);
    let mut p = match principal_in(
        &core,
        &headers,
        &axum::http::Method::GET,
        peer,
        named,
        pq,
        linked.as_ref(),
    ) {
        Ok(Some(p)) => p,
        Ok(None) => return ApiError::unauthorized().into_response(),
        Err(e) => return e.into_response(),
    };
    if let Err(e) = crate::installation::enter(&core, &mut p, home.as_ref().map(|h| &h.0), peer) {
        return e.into_response();
    }
    // In a demo the visitors share a few people: what counts is where they
    // come from.
    let place = match &core.demo {
        Some(demo) => match demo.place(peer, &headers) {
            Ok(place) => Some(place),
            Err(e) => return e.into_response(),
        },
        None => None,
    };
    if place.is_none() && core.events_open.of(&p.person) >= MAX_CONNECTIONS {
        return ApiError::limit_reached(crate::api::Limit::Connections, "too many open connections")
            .into_response();
    }
    if p.building && core.events_open.total() >= MAX_BUILDING_CONNECTIONS {
        return ApiError::limit_reached(
            crate::api::Limit::Connections,
            format!("a building has at most {MAX_BUILDING_CONNECTIONS} event connections open"),
        )
        .into_response();
    }
    // A page in panel mode (chat/conn.rs, `AtPanel`): whether the panel it
    // names is one of this home's.
    let panel = match panel_of(query.as_deref()) {
        Some(id) => {
            let known = id.starts_with("pn_") && crate::panels::find(&core, &p, &id).await.is_ok();
            Some(crate::chat::conn::AtPanel { id, known })
        }
        None => None,
    };
    // Through the relay on a connection that was not post-quantum: ended
    // when "From outside: post-quantum connections only" is turned on.
    let classical = crate::remote_link::refused_classical(&core, pq != Some(false));
    // A browser's through the relay (not the app's link): ended when
    // "Through Remote Link: paired apps only" is turned on.
    let browser = crate::remote_link::refused_browser(&core, pq.is_some() && linked.is_none());
    // In a demo with a door: ended with the pass it was opened with.
    let behind = core.clone();
    let refused = async move {
        tokio::select! {
            () = classical => {}
            () = browser => {}
            () = crate::demo::door::pass_ended(&behind, &headers) => {}
        }
    };
    ws.max_message_size(MAX_FRAME)
        .read_buffer_size(READ_BUFFER)
        .on_upgrade(move |socket| async move {
            let _open = Counted::new(&core.events_open, &p.person);
            tokio::select! {
                () = connection(core.clone(), p.clone(), judged, peer, panel, place, socket, pings) => {}
                () = refused => {}
            }
        })
}

/// A connection counted while it is open: also when its task is dropped
/// before it ends (at a stop, or with a test's runtime).
pub(crate) struct Counted(Arc<Open>, String);

impl Counted {
    fn new(open: &Arc<Open>, person: &str) -> Counted {
        open.count(person, 1);
        open.total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Counted(open.clone(), person.to_owned())
    }

    /// One more of `who`, unless they have `each` or there are `all`
    /// already. It is counted before it is judged, so that of many at once
    /// no more pass.
    pub(crate) fn within(open: &Arc<Open>, who: &str, each: usize, all: usize) -> Option<Counted> {
        let one = Counted::new(open, who);
        (open.of(who) <= each && open.total() <= all).then_some(one)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.total.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        self.0.count(&self.1, -1);
    }
}

/// Sends one frame, written within `within` (the connection's [`PONG_WAIT`]):
/// a client that reads nothing while frames are pushed to it, its
/// connection's buffers full, no longer holds its connection, its person
/// counted as connected, and the core's pings behind a write that never
/// ends. False when it was not written in time or the connection broke:
/// the connection then ends.
pub(crate) async fn put(socket: &mut WebSocket, m: Message, within: std::time::Duration) -> bool {
    matches!(tokio::time::timeout(within, socket.send(m)).await, Ok(Ok(())))
}

/// [`put`] by an instant: false when the frame is not written by `by`.
async fn put_by(socket: &mut WebSocket, m: Message, by: tokio::time::Instant) -> bool {
    matches!(tokio::time::timeout_at(by, socket.send(m)).await, Ok(Ok(())))
}

/// The time a frame of an event connection is written within: the pings'
/// wait from when its write begins, and while a ping is out no later than
/// that ping's end, so that a frame whose write begins as the wait runs
/// out cannot put off the end an unanswered ping brings ([`Heard::within`]).
#[derive(Debug, Clone, Copy)]
struct Within {
    wait: std::time::Duration,
    /// The end of the ping that is out, not answered yet.
    end: Option<tokio::time::Instant>,
}

impl Within {
    /// When a frame whose write begins at `now` is written by.
    fn by(self, now: tokio::time::Instant) -> tokio::time::Instant {
        let by = now + self.wait;
        self.end.map_or(by, |end| end.min(by))
    }
}

async fn send(socket: &mut WebSocket, within: Within, v: Json) -> bool {
    send_one(socket, within, v.to_string()).await
}

/// Sends one frame of text.
async fn send_one(socket: &mut WebSocket, within: Within, frame: String) -> bool {
    let by = within.by(tokio::time::Instant::now());
    put_by(socket, Message::Text(frame.into()), by).await
}

/// A frame of a topic, `kind` `state` or `changed`, around `data` written
/// as text already.
fn frame(kind: &str, topic: &str, data: &str) -> String {
    let topic = Json::from(topic);
    format!(r#"{{"type":"{kind}","topic":{topic},"data":{data}}}"#)
}

/// Readings that wait on a connection to go in one frame a topic. The first
/// after [`JOIN`] without a frame of them goes at once, and what follows
/// within it waits until it is over; what a command brought, an event and
/// any other frame of the connection end the wait at once, so that nothing
/// a page is sent changes its order. At most [`MAX_READINGS`] wait.
///
/// [`MAX_READINGS`]: crate::readings::MAX_READINGS
#[derive(Debug, Default)]
struct Joined {
    /// By topic, in the order the topics came: the readings as text, a
    /// comma between two.
    waiting: Vec<(String, String)>,
    /// How many readings wait.
    len: usize,
    /// When readings last went out.
    last: Option<tokio::time::Instant>,
}

impl Joined {
    /// Whether `more` readings fit beside those that wait.
    fn fits(&self, more: usize) -> bool {
        self.len + more <= crate::readings::MAX_READINGS
    }

    fn add(&mut self, topic: &str, text: &str, len: usize) {
        self.len += len;
        match self.waiting.iter_mut().find(|(t, _)| t == topic) {
            Some((_, waiting)) => {
                waiting.push(',');
                waiting.push_str(text);
            }
            None => self.waiting.push((topic.to_owned(), text.to_owned())),
        }
    }

    /// When what waits goes; none while nothing waits.
    fn due(&self) -> Option<tokio::time::Instant> {
        let last = self.last?;
        (!self.waiting.is_empty()).then(|| last + JOIN)
    }

    /// Whether what waits goes at `now`.
    fn goes(&self, now: tokio::time::Instant) -> bool {
        !self.waiting.is_empty() && self.last.is_none_or(|l| now >= l + JOIN)
    }

    /// The frames of all that waits, none waiting after.
    fn take(&mut self, now: tokio::time::Instant) -> Vec<crate::chat::live::Text> {
        if self.waiting.is_empty() {
            return Vec::new();
        }
        self.last = Some(now);
        self.len = 0;
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(topic, text)| frame("changed", &topic, &format!("[{text}]")).into())
            .collect()
    }

    /// The page loads its topics again: what waits is in what it loads.
    fn forget(&mut self) {
        self.waiting.clear();
        self.len = 0;
    }
}

/// Frames made once as text (chat's), each shared by every connection that
/// sends it and handed to the socket as it is, no copy made for this one;
/// each written within `within`, counted from its own write.
async fn send_text(socket: &mut WebSocket, within: Within, frames: Vec<crate::chat::live::Text>) -> bool {
    for f in frames {
        if !put_by(socket, Message::Text(f), within.by(tokio::time::Instant::now())).await {
            return false;
        }
    }
    true
}

/// From when a connection's person was judged: every change to who may use
/// the home since, and the instant their hours are counted from.
struct Judged {
    access: tokio::sync::watch::Receiver<u64>,
    at: i64,
}

impl Judged {
    /// Taken before the person is judged, never after: a change between the
    /// two is then looked at once more, and none is missed.
    fn now(core: &Core) -> Judged {
        Judged {
            access: core.access.subscribe(),
            at: homesm_base::time::now_ms(),
        }
    }
}

/// When the hours of a person judged at `judged` end next, or when to look
/// again. An end that has passed since is due at once.
fn wake_at(core: &Core, p: &Principal, judged: i64) -> Option<i64> {
    let v = p.rights.valid.as_ref()?;
    let at = v.closes_after(&core.home_time_zone(&p.home), judged);
    Some(
        at.unwrap_or(judged + crate::hours::RECHECK_MS)
            .min(judged + crate::hours::RECHECK_MS),
    )
}

/// Says why the connection ends, and ends it, each frame within `within`.
async fn refuse(socket: &mut WebSocket, within: Within, e: &ApiError) {
    let _ = send(
        socket,
        within,
        json!({ "type": "refused", "error": e.error_json() }),
    )
    .await;
    let close = Message::Close(Some(CloseFrame {
        code: close_code::POLICY,
        reason: e.code.into(),
    }));
    let _ = put_by(socket, close, within.by(tokio::time::Instant::now())).await;
}

/// How long a connection that is told the core stops, or that too much was
/// said on it, waits for the page's own close frame before it ends.
pub const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The core stops: the page is told that the server is going away (1001),
/// as after any restart it connects again, and the connection ends.
pub(crate) async fn going_away(socket: &mut WebSocket) {
    end(socket, close_code::AWAY, "HomeSM stops").await;
}

/// Ends a connection of a demo's visitor on which too much was said (1013,
/// try again later): the page connects again as after any break, and is let
/// in once they may say something again (`Demo::place`).
async fn try_later(socket: &mut WebSocket) {
    end(socket, close_code::AGAIN, "limit_reached").await;
}

/// Tells the page why, and ends the connection. The close frame is written,
/// and the page's own close frame waited for, at most [`CLOSE_WAIT`] each,
/// so that a page that reads nothing holds no stop.
async fn end(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let close = Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }));
    if !put(socket, close, CLOSE_WAIT).await {
        return;
    }
    let _ = tokio::time::timeout(CLOSE_WAIT, async {
        while let Some(Ok(_)) = socket.recv().await {}
    })
    .await;
}

/// The step of the pings' grid: a thirtieth of the silence before a ping,
/// 4 s for [`PING`]. A connection is pinged at the first point of the
/// grid at or after `ping` less a step of silence, so that the core pings
/// in one wake every connection that fell silent within the same step and
/// their answers come back together. Pinged one by one, 6 idle connections
/// woke the core 7 to 12 times each round, as their last frames happened
/// to fall, which is how many a page's topics of chat moved it.
/// A connection is still pinged by `ping` of silence, and ended
/// [`PONG_WAIT`] after its ping, within [`PING`] and [`PONG_WAIT`] of its
/// last frame.
fn ping_step(ping: std::time::Duration) -> std::time::Duration {
    ping / 30
}

/// Where the pings' grid begins: the first connection's first look, for
/// the whole program, so that every connection's pings fall on one grid.
fn ping_origin() -> tokio::time::Instant {
    static ORIGIN: std::sync::OnceLock<tokio::time::Instant> = std::sync::OnceLock::new();
    *ORIGIN.get_or_init(tokio::time::Instant::now)
}

/// The first point at or after `t` of the grid of `step` that begins at
/// `origin`; `t` itself before the grid begins.
fn on_grid(
    origin: tokio::time::Instant,
    t: tokio::time::Instant,
    step: std::time::Duration,
) -> tokio::time::Instant {
    if t <= origin || step.is_zero() {
        return t;
    }
    let past = t.duration_since(origin).as_nanos();
    let g = step.as_nanos();
    let to = u64::try_from(past.div_ceil(g).saturating_mul(g)).unwrap_or(u64::MAX);
    origin
        .checked_add(std::time::Duration::from_nanos(to))
        .unwrap_or(t)
}

/// What the core heard of a connection, for its pings ([`PING`]).
#[derive(Debug, Clone, Copy)]
struct Heard {
    /// The pings' grid ([`ping_origin`]).
    origin: tokio::time::Instant,
    /// When to look next: to ping, or to end a connection whose ping went
    /// unanswered.
    at: tokio::time::Instant,
    /// A ping is out, not answered yet.
    asked: bool,
}

/// What the time of [`Heard::at`] calls for.
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Ping,
    End,
}

impl Heard {
    /// Heard from at `now`: pinged at the grid's first point from `ping`
    /// less a step of silence ([`ping_step`]).
    fn new(origin: tokio::time::Instant, now: tokio::time::Instant, ping: std::time::Duration) -> Heard {
        let step = ping_step(ping);
        Heard {
            origin,
            at: on_grid(origin, now + (ping - step), step),
            asked: false,
        }
    }

    /// A frame came from the client at `now`, a pong or anything else.
    fn heard(&mut self, now: tokio::time::Instant, ping: std::time::Duration) {
        *self = Heard::new(self.origin, now, ping);
    }

    /// Its time came at `now`: a ping, looked at again `wait` later, or
    /// the end when the last went unanswered.
    fn due(&mut self, now: tokio::time::Instant, wait: std::time::Duration) -> Look {
        if self.asked {
            return Look::End;
        }
        self.asked = true;
        self.at = now + wait;
        Look::Ping
    }

    /// The time a frame whose write begins now is written within: `wait`,
    /// and while a ping is out no later than that ping's end ([`Heard::at`]),
    /// where the connection ends as an unanswered ping ends it.
    fn within(&self, wait: std::time::Duration) -> Within {
        Within {
            wait,
            end: self.asked.then_some(self.at),
        }
    }
}

/// One event connection, until it ends: told to, at the core's stop, when
/// its person may no longer use it, when a frame cannot be sent or is not
/// written within the pings' wait, when the client closes it or breaks it
/// off, and when it answers nothing for the wait after a ping that
/// `silence` brought ([`PING`], [`PONG_WAIT`]), a frame being written then
/// or not ([`Heard::within`]); in a demo also when more is said on it than
/// its visitor may (`place`). What counts it and what
/// chat holds of it go when this ends or is dropped, however that comes.
#[allow(clippy::too_many_arguments)]
async fn connection(
    core: Arc<Core>,
    mut p: Principal,
    judged: Judged,
    peer: Option<std::net::IpAddr>,
    panel: Option<crate::chat::conn::AtPanel>,
    place: Option<crate::demo::Place>,
    mut socket: WebSocket,
    pings: Pings,
) {
    let Pings { silence, wait } = pings;
    let mut heard = Heard::new(ping_origin(), tokio::time::Instant::now(), silence);
    let alive = tokio::time::sleep_until(heard.at);
    tokio::pin!(alive);
    // When the readings that wait go. One timer for the connection, set again only when that
    // moment changes: a timer made for every reading wakes the runtime each time.
    let going = tokio::time::sleep_until(heard.at);
    tokio::pin!(going);
    let mut goes_at = None;
    let mut rx = core.bus.subscribe_shown();
    let mut joined = Joined::default();
    let mut topics: BTreeSet<String> = BTreeSet::new();
    let Judged { mut access, at } = judged;
    let mut wake = wake_at(&core, &p, at);
    // Chat's part: its topics, its reads off the connection, and what waits
    // for it beside the bus (chat/conn.rs).
    let mut chat = crate::chat::conn::Conn::new(&core, &p, peer, panel);
    // The topic `energy`: held while subscribed, and what it sent last.
    let mut energy = crate::energy::live::Conn::default();
    // In a demo every message counts, and every topic it names.
    let too_many = |n: usize| {
        let demo = core.demo.as_ref().zip(place.as_ref());
        demo.is_some_and(|(demo, place)| !demo.says(place, n))
    };
    // Made before the loop: the core's stop is not missed between two turns.
    let stopped = core.stop.notified();
    tokio::pin!(stopped);
    loop {
        let sleep_ms = wake.map_or(0, |w| (w - homesm_base::time::now_ms()).max(0)) as u64;
        let mut look = false;
        let waker = chat.waker();
        let due = joined.due();
        if due != goes_at {
            if let Some(at) = due {
                going.as_mut().reset(at);
            }
            goes_at = due;
        }
        tokio::select! {
            _ = &mut stopped => {
                going_away(&mut socket).await;
                return;
            }
            changed = access.changed() => {
                if changed.is_err() { return }
                look = true;
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)), if wake.is_some() => look = true,
            _ = &mut alive => match heard.due(tokio::time::Instant::now(), wait) {
                Look::Ping => {
                    if !put_by(&mut socket, Message::Ping(Default::default()), heard.at).await { return }
                    alive.as_mut().reset(heard.at);
                }
                Look::End => return,
            },
            _ = &mut going, if due.is_some() => {
                if !send_text(&mut socket, heard.within(wait), joined.take(tokio::time::Instant::now())).await { return }
            }
            Some(d) = chat.done() => {
                if !send_text(&mut socket, heard.within(wait), chat.finished(&p, d, &mut topics)).await { return }
            }
            _ = crate::chat::conn::ready(waker) => {
                if !send_text(&mut socket, heard.within(wait), chat.drain(&mut topics)).await { return }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { return };
                heard.heard(tokio::time::Instant::now(), silence);
                alive.as_mut().reset(heard.at);
                if too_many(1) { return try_later(&mut socket).await }
                let Message::Text(text) = msg else {
                    if let Message::Close(_) = msg { return }
                    continue;
                };
                // What waits goes before any answer: a state never comes
                // before a change it holds.
                if !send_text(&mut socket, heard.within(wait), joined.take(tokio::time::Instant::now())).await { return }
                let Ok(cmd) = serde_json::from_str::<Json>(text.as_str()) else {
                    if !send(&mut socket, heard.within(wait), json!({ "type": "error", "error": { "code": "bad_request", "message": "not JSON" } })).await { return }
                    continue;
                };
                if let Some(named) = cmd["topics"].as_array() && too_many(named.len()) {
                    return try_later(&mut socket).await;
                }
                match cmd["op"].as_str() {
                    Some("ping") => if !send(&mut socket, heard.within(wait), json!({ "type": "pong" })).await { return },
                    Some("sub") => {
                        let list: Vec<String> = cmd["topics"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                        for t in list {
                            if topics.contains(&t) { continue }
                            if topics.len() >= MAX_TOPICS {
                                if !send(&mut socket, heard.within(wait), json!({ "type": "error", "topic": t, "error": { "code": "limit_reached", "message": "at most 200 topics" } })).await { return }
                                continue;
                            }
                            if crate::chat::conn::is_topic(&t) {
                                match chat.sub(&p, &t, cmd["since"][t.as_str()].as_i64()) {
                                    Ok(()) => { topics.insert(t); }
                                    Err(e) => if !send(&mut socket, heard.within(wait), json!({ "type": "error", "topic": t, "error": { "code": e.code, "message": e.message } })).await { return },
                                }
                                continue;
                            }
                            match state(&core, &p, &t) {
                                Ok(data) => {
                                    if let Whole::Tree(data) = &data && t == crate::energy::live::TOPIC { energy.sub(&core, &p, data); }
                                    let data = data.text();
                                    let sent = send_one(&mut socket, heard.within(wait), frame("state", &t, &data)).await;
                                    topics.insert(t);
                                    if !sent { return }
                                }
                                Err(e) => {
                                    if !send(&mut socket, heard.within(wait), json!({ "type": "error", "topic": t, "error": { "code": e.code, "message": e.message } })).await { return }
                                }
                            }
                        }
                    }
                    Some("unsub") => {
                        if let Some(a) = cmd["topics"].as_array() {
                            for t in a.iter().filter_map(Json::as_str) { topics.remove(t); chat.unsub(t); energy.unsub(t); }
                        }
                    }
                    Some("resync") => if let Some(f) = chat.resync(&p, &cmd) && !send_text(&mut socket, heard.within(wait), vec![f]).await { return },
                    // A demo's visitor writes nothing in chat, and says of nobody that they do.
                    Some("typing") => if core.demo.is_none() { chat.typing(&p, &cmd) },
                    _ => if !send(&mut socket, heard.within(wait), json!({ "type": "error", "error": { "code": "bad_request", "message": "unknown op" } })).await { return },
                }
            }
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if let Topic::Chat(c) = &ev.topic {
                        if !send_text(&mut socket, heard.within(wait), chat.on_event(&p, c, &mut topics)).await { return }
                        continue;
                    }
                    if let Topic::Energy { home } = &ev.topic {
                        if let Some(out) = energy.changed(&core, &p, home) && !send(&mut socket, heard.within(wait), out).await { return }
                        continue;
                    }
                    let now = tokio::time::Instant::now();
                    if let Topic::Values { device, topics: of, readings } = &ev.topic {
                        if let Some((topic, text)) = shown(&core, &p, &topics, device, of, readings) {
                            if !joined.fits(readings.len())
                                && !send_text(&mut socket, heard.within(wait), joined.take(now)).await { return }
                            joined.add(topic, &text, readings.len());
                            if (readings.at_once || joined.goes(now))
                                && !send_text(&mut socket, heard.within(wait), joined.take(now)).await { return }
                        }
                        continue;
                    }
                    if let Some(out) = route(&core, &p, &topics, &ev) {
                        if !send_text(&mut socket, heard.within(wait), joined.take(now)).await { return }
                        if !send_one(&mut socket, heard.within(wait), out).await { return }
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    // Fell behind: the page subscribes again.
                    topics.clear();
                    joined.forget();
                    chat.lagged();
                    energy.unsub(crate::energy::live::TOPIC);
                    if !send(&mut socket, heard.within(wait), json!({ "type": "reload" })).await { return }
                }
                Err(RecvError::Closed) => return,
            },
        }
        if look {
            // Judged as the changes came, before what the person may see is.
            if !send_text(
                &mut socket,
                heard.within(wait),
                joined.take(tokio::time::Instant::now()),
            )
            .await
            {
                return;
            }
            let at = homesm_base::time::now_ms();
            match crate::api::still(&core, &p.token, peer, Some(&p.home)) {
                Ok(mut now) => {
                    // The connection stays in its home while the person may
                    // open it, with their rights there as they are now.
                    let here = crate::installation::InHome(p.home.clone());
                    if let Err(e) = crate::installation::enter(&core, &mut now, Some(&here), peer) {
                        refuse(&mut socket, heard.within(wait), &e).await;
                        return;
                    }
                    p = now;
                    wake = wake_at(&core, &p, at);
                    if !send_text(&mut socket, heard.within(wait), chat.recheck(&p, &mut topics)).await {
                        return;
                    }
                }
                Err(e) => {
                    refuse(&mut socket, heard.within(wait), &e).await;
                    return;
                }
            }
        }
    }
}

/// What a topic holds when it is subscribed: made as a tree, or, where the
/// whole home is in it, as text straight from the model.
enum Whole {
    Tree(Json),
    Text(String),
}

impl Whole {
    fn text(self) -> String {
        match self {
            Whole::Tree(v) => v.to_string(),
            Whole::Text(t) => t,
        }
    }

    fn of(v: &impl serde::Serialize) -> Result<Whole, ApiError> {
        serde_json::to_string(v)
            .map(Whole::Text)
            .map_err(|e| ApiError::internal(e.to_string()))
    }
}

/// The current state of a topic, when it is subscribed.
fn state(core: &Arc<Core>, p: &Principal, topic: &str) -> Result<Whole, ApiError> {
    if topic == "devices" {
        let m = lock(&core.model);
        return Whole::of(&crate::api::devices_seen(&m, p, |_| true));
    }
    if topic == "operations" {
        return Whole::of(&crate::api::operations_seen(&lock(&core.ops), p));
    }
    match topic.strip_prefix("values:") {
        Some(of) if of == "all" || of.starts_with("d_") || of.starts_with("p_") => {
            Whole::of(&values(&lock(&core.model), p, of)?)
        }
        _ => tree(core, p, topic).map(Whole::Tree),
    }
}

/// The readings of a topic `values:<of>`, sorted by device, then value.
fn values<'a>(m: &'a Model, p: &Principal, of: &str) -> Result<Vec<Reading<'a>>, ApiError> {
    // What the common areas share is its shared parts alone.
    let shared = |k: &ValueKey| crate::building::shared(m, &p.home, &k.0).is_none_or(|s| s.covers(&k.1));
    if of == "all" {
        if !p.read_all {
            return Err(ApiError::forbidden(
                "only administrators and tokens that read everything see all values",
            ));
        }
        return Ok(m.readings(|k| {
            m.device_home(&k.0) == Some(p.home.as_str())
                || crate::building::shared(m, &p.home, &k.0).is_some_and(|s| s.covers(&k.1))
        }));
    }
    if of.starts_with("d_") {
        if !m.devices.contains_key(of) || p.device_right(m, of) < Right::See {
            return Err(ApiError::not_found("device"));
        }
        return Ok(m.readings(|k| k.0 == of && shared(k)));
    }
    if !p.has_place(m, of) {
        return Err(ApiError::not_found("place"));
    }
    let seen: HashSet<&str> = m
        .devices
        .values()
        .filter(|d| {
            d.place.as_ref().is_some_and(|dp| m.place_contains(of, dp))
                && p.device_right(m, &d.id) >= Right::See
        })
        .map(|d| d.id.as_str())
        .collect();
    Ok(m.readings(|k| seen.contains(k.0.as_str())))
}

/// The topic of a connection that carries a change of a device's readings,
/// and the readings as its person may see them, as text; none when it holds
/// no such topic or its person may not see them.
fn shown<'a>(
    core: &Core,
    p: &Principal,
    held: &BTreeSet<String>,
    device: &str,
    of: &'a [String],
    readings: &'a Readings,
) -> Option<(&'a str, Cow<'a, str>)> {
    if readings.is_empty() {
        return None;
    }
    let topic = match of.iter().find(|t| held.contains(*t)) {
        Some(t) => t.as_str(),
        None if held.contains("values:all") => "values:all",
        None => return None,
    };
    let m = lock(&core.model);
    if m.device_home(device) == Some(p.home.as_str()) {
        if (!p.read_all || m.calendars.contains_key(device)) && p.device_right(&m, device) < Right::See {
            return None;
        }
        return Some((topic, readings.text().into()));
    }
    // A device the common areas share: its shared parts only.
    let s = crate::building::shared(&m, &p.home, device)?;
    if p.device_right(&m, device) < Right::See {
        return None;
    }
    let text = readings.text_of(|part| s.covers(part));
    (!text.is_empty()).then_some((topic, text.into()))
}

/// The current state of any other topic.
fn tree(core: &Arc<Core>, p: &Principal, topic: &str) -> Result<Json, ApiError> {
    match topic {
        "system" => Ok(crate::api::system_json(
            core,
            crate::api::Asker::of(Some(p)),
            Some(&p.home),
        )),
        "places" => {
            let m = lock(&core.model);
            Ok(json!(
                m.places_sorted()
                    .into_iter()
                    .filter(|x| x.home == p.home)
                    .map(|x| x.json())
                    .collect::<Vec<_>>()
            ))
        }
        "modules" => {
            let mut list = json!(core.host.list_json(core));
            crate::networks::for_asker(core, p, &mut list);
            Ok(list)
        }
        "rules" => Ok(json!(crate::automation::list_for(core, p, "rules"))),
        "activity" => {
            let m = lock(&core.model);
            let h = lock(&core.history);
            let list: Vec<Json> = h
                .recent_activity()
                .filter(|a| {
                    let shared = a
                        .device
                        .as_ref()
                        .is_some_and(|d| crate::building::shared(&m, &p.home, d).is_some());
                    (a.home_now(|d| m.device_home(d)) == p.home || (shared && a.asked_in(&p.home)))
                        && (p.read_all
                            || a.device
                                .as_ref()
                                .is_some_and(|d| p.device_right(&m, d) >= Right::See))
                })
                .take(50)
                .map(|a| a.json_for(&p.home))
                .collect();
            Ok(json!(list))
        }
        t if t.starts_with("list:d_") => {
            let id = &t[5..];
            {
                let m = lock(&core.model);
                if !m.devices.contains_key(id) || p.device_right(&m, id) < Right::See {
                    return Err(ApiError::not_found("list"));
                }
            }
            crate::lists::list_with_items(core, id, crate::lists::more::Reader::Person(p))
                .ok_or_else(|| ApiError::not_found("list"))
        }
        "presence" => {
            let m = lock(&core.model);
            Ok(crate::presence::household_json(&m, &p.home, p))
        }
        "lists" => Ok(crate::lists::todo::today_json(core, p)),
        "groups" => Ok(crate::groups::list_json(&lock(&core.model), p)),
        "map" => Ok(crate::zones::map_json(&lock(&core.model), &p.home, p)),
        "energy" => {
            // As every energy request of a home with energy off (energy/switch.rs).
            crate::energy::switch::need_on(&lock(&core.model), &p.home)?;
            Ok(crate::energy::live::state(core, p))
        }
        "menu" => Ok(crate::menus::menu_json(&lock(&core.model), p)),
        "region" => Ok(crate::region::region_json(&lock(&core.model), &p.person)),
        // Only what changes: a page reads the layers it needs.
        "screens" => Ok(json!({})),
        // Only what changes: the page reads the range it shows.
        "calendar" => Ok(json!({})),
        "room_lighting" => Ok(crate::room_lighting::list_json(
            &lock(&core.model),
            p,
            homesm_base::time::now_ms(),
        )),
        "adaptive_lighting" => Ok(crate::adaptive::answer(
            &lock(&core.model),
            &p.home,
            homesm_base::time::now_ms(),
        )),
        "hunches" if crate::hunches::sees(p) => Ok(crate::hunches::list_json(
            &lock(&core.model),
            &p.home,
            homesm_base::time::now_ms(),
        )),
        "hunches" => Err(ApiError::forbidden(
            "hunches are for a person who may configure the home",
        )),
        "update" if crate::update::administers(p) => Ok(crate::update::json(core)),
        "update" => Err(ApiError::forbidden(
            "HomeSM's own update is for an administrator of the installation",
        )),
        "phones" => Ok(crate::app_link::state_json(core, &p.person)),
        "remote_link" if p.administers_installation() => Ok(crate::remote_link::state_now(core)),
        "remote_link" => Err(ApiError::forbidden(
            "Remote Link is for an administrator of the installation",
        )),
        _ => Err(ApiError::not_found("topic")),
    }
}

/// What a connection with these topics receives for an event, as text.
/// What every connection is sent alike is written once ([`Event::text`]).
pub(crate) fn route(
    core: &Arc<Core>,
    p: &Principal,
    topics: &BTreeSet<String>,
    ev: &Event,
) -> Option<String> {
    let as_it_is = |topic: &str| frame("changed", topic, ev.text());
    let changed = |topic: &str, data: Json| Some(frame("changed", topic, &data.to_string()));
    let message = |kind: &str| format!(r#"{{"type":"{kind}","data":{}}}"#, ev.text());
    match &ev.topic {
        Topic::Notification { person } => (person == &p.person).then(|| message("notification")),
        Topic::Setup { person } => match person {
            Some(x) => (x == &p.person).then(|| message("setup")),
            None => p.is_admin().then(|| message("setup")),
        },
        Topic::Operations { person } => (topics.contains("operations")
            && (p.is_admin() || person.as_deref() == Some(&p.person)))
        .then(|| message("operation")),
        Topic::Phones { person } => {
            (topics.contains("phones") && *person == p.person).then(|| as_it_is("phones"))
        }
        Topic::RemoteLink => {
            (topics.contains("remote_link") && p.administers_installation()).then(|| as_it_is("remote_link"))
        }
        // The installation's settings and the home's name: as this home has them.
        Topic::System => {
            if !topics.contains("system") {
                return None;
            }
            changed(
                "system",
                crate::api::system_json(core, crate::api::Asker::of(Some(p)), Some(&p.home)),
            )
        }
        Topic::Places { home } => (topics.contains("places") && *home == p.home).then(|| as_it_is("places")),
        // Each home sees the networks that serve it.
        Topic::Modules => {
            if !topics.contains("modules") {
                return None;
            }
            let mut data = ev.data.clone();
            crate::networks::for_asker(core, p, &mut data);
            changed("modules", data)
        }
        Topic::Rules { home } => (topics.contains("rules") && *home == p.home).then(|| as_it_is("rules")),
        Topic::Devices { devices } => {
            if !topics.contains("devices") {
                return None;
            }
            if ev.data.get(0).and_then(|d| d.get("removed")).is_some() {
                return Some(as_it_is("devices"));
            }
            let m = lock(&core.model);
            let own = |d: &String| m.device_home(d) == Some(p.home.as_str());
            let sees = |d: &String| p.device_right(&m, d) >= Right::See;
            if devices.iter().all(|d| own(d) && sees(d)) {
                return Some(as_it_is("devices"));
            }
            let data: Vec<Json> = devices
                .iter()
                .zip(ev.data.as_array().into_iter().flatten())
                .filter(|(d, _)| sees(d))
                .map(|(d, shown)| {
                    let mut shown = shown.clone();
                    // One the common areas share, as this home sees it.
                    if !own(d) {
                        crate::building::shared_json(&m, &p.home, d, &mut shown);
                    }
                    shown
                })
                .collect();
            if data.is_empty() {
                return None;
            }
            changed("devices", Json::Array(data))
        }
        Topic::Activity { device, home } => {
            // A flat's own command to what the common areas share is its entry too.
            let from = ev.data["data"]["asked_in"].as_str();
            if !topics.contains("activity") || (*home != p.home && from != Some(p.home.as_str())) {
                return None;
            }
            let ok = match device {
                // A calendar exists for a person only at busy or above,
                // administrators included (api.md, "Owners, levels and rights").
                Some(d) => {
                    let m = lock(&core.model);
                    (p.read_all && !m.calendars.contains_key(d)) || p.device_right(&m, d) >= Right::See
                }
                None => p.read_all,
            };
            if !ok {
                return None;
            }
            if from.is_some_and(|h| h != p.home) {
                let mut data = ev.data.clone();
                data["cause"] = json!({ "by": "building" });
                return changed("activity", json!([data]));
            }
            Some(frame("changed", "activity", &format!("[{}]", ev.text())))
        }
        // Written by the connection itself, joined with others ([`Joined`]).
        Topic::Values {
            device,
            topics: of,
            readings,
        } => shown(core, p, topics, device, of, readings)
            .map(|(topic, text)| frame("changed", topic, &format!("[{text}]"))),
        Topic::Presence { home } => {
            if !topics.contains("presence") {
                return None;
            }
            let m = lock(&core.model);
            let data = crate::presence::household_json(&m, home, p);
            changed("presence", data)
        }
        Topic::Map { home } => {
            if !topics.contains("map") || *home != p.home {
                return None;
            }
            let m = lock(&core.model);
            let data = crate::zones::map_json(&m, home, p);
            changed("map", data)
        }
        Topic::Hunches { home } => {
            if !topics.contains("hunches") || *home != p.home || !crate::hunches::sees(p) {
                return None;
            }
            let data = crate::hunches::list_json(&lock(&core.model), home, homesm_base::time::now_ms());
            changed("hunches", data)
        }
        Topic::Groups { home } => {
            if !topics.contains("groups") {
                return None;
            }
            let m = lock(&core.model);
            if crate::groups::scope(&m, &p.home) != *home {
                return None;
            }
            let data = crate::groups::list_json(&m, p);
            changed("groups", data)
        }
        Topic::Menu { home, person } => {
            if !topics.contains("menu") || person.as_ref().is_some_and(|x| *x != p.person) {
                return None;
            }
            let m = lock(&core.model);
            if home
                .as_ref()
                .is_some_and(|h| crate::groups::scope(&m, &p.home) != *h)
            {
                return None;
            }
            let data = crate::menus::menu_json(&m, p);
            changed("menu", data)
        }
        Topic::Region { person } => {
            if !topics.contains("region") || *person != p.person {
                return None;
            }
            let data = crate::region::region_json(&lock(&core.model), person);
            changed("region", data)
        }
        Topic::AdaptiveLighting { home } => {
            if !topics.contains("adaptive_lighting") || home != &p.home {
                return None;
            }
            let data = crate::adaptive::answer(&lock(&core.model), home, homesm_base::time::now_ms());
            changed("adaptive_lighting", data)
        }
        Topic::Screens { home } => {
            if !topics.contains("screens") || home != &p.home {
                return None;
            }
            Some(as_it_is("screens"))
        }
        Topic::RoomLighting { home } => {
            if !topics.contains("room_lighting") || home != &p.home {
                return None;
            }
            let data = crate::room_lighting::list_json(&lock(&core.model), p, homesm_base::time::now_ms());
            changed("room_lighting", data)
        }
        Topic::List { device } => {
            let topic = format!("list:{device}");
            if !topics.contains(&topic) {
                return None;
            }
            let m = lock(&core.model);
            if p.device_right(&m, device) < Right::See {
                return None;
            }
            // The list without its items is one frame for all: its stars
            // and claims as this person may see them (lists/more.rs).
            let mut data = ev.data.clone();
            crate::lists::more::for_reader(&m, device, crate::lists::more::Reader::Person(p), &mut data);
            changed(&topic, data)
        }
        // Chat's own, before routing (chat/conn.rs).
        Topic::Chat(_) => None,
        // The live topic's own, before routing: a connection sends it only
        // when its person's object changed (energy/live.rs, `Conn`).
        Topic::Energy { .. } => None,
        Topic::Update => {
            if !topics.contains("update") || !crate::update::administers(p) {
                return None;
            }
            changed("update", crate::update::json(core))
        }
        Topic::Calendar { home, calendars } => {
            if !topics.contains("calendar") || *home != p.home {
                return None;
            }
            let m = lock(&core.model);
            let seen: Vec<&String> = calendars
                .iter()
                .filter(|c| c.starts_with("holidays:") || p.device_right(&m, c) >= Right::See)
                .collect();
            let list = ev.data.get("list").is_some();
            if seen.is_empty() && !(list && calendars.is_empty()) {
                return None;
            }
            let mut data = ev.data.clone();
            data["calendars"] = json!(seen);
            changed("calendar", data)
        }
        Topic::Lists { home, device } => {
            if !topics.contains("lists") || *home != p.home {
                return None;
            }
            let data = match device {
                Some(d) if p.device_right(&lock(&core.model), d) >= Right::See => {
                    json!({ "list": d, "items": ev.data })
                }
                Some(_) => return None,
                None => json!({ "lists": crate::lists::todo::lists_of(core, p) }),
            };
            changed("lists", data)
        }
    }
}

#[cfg(test)]
mod values_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The two times: a connection the core heard nothing from for two
    /// minutes is pinged, and ended half a minute after a ping it does not
    /// answer, so that one gone without a word is gone within two and a
    /// half minutes of its last frame.
    #[test]
    fn a_connection_is_pinged_after_120_s_of_silence_and_ended_30_s_after_an_unanswered_ping() {
        let s = std::time::Duration::from_secs;
        assert_eq!(PING, s(120));
        assert_eq!(PONG_WAIT, s(30));
        assert_eq!((PINGS.silence, PINGS.wait), (PING, PONG_WAIT));
        let t = tokio::time::Instant::now();
        let mut h = Heard::new(t, t, PING);
        let pinged = h.at;
        assert!(pinged > t + s(115) && pinged <= t + s(120), "{:?}", pinged - t);
        // No ping out: a frame is written within 30 s of its write's beginning.
        assert_eq!(h.within(PONG_WAIT).by(pinged - s(1)), pinged + s(29));
        assert_eq!(h.due(pinged, PONG_WAIT), Look::Ping);
        assert_eq!(h.at, pinged + s(30), "the end is exact, 30 s after the ping");
        // A ping out: a frame whose write begins 25 s after it is written
        // by the ping's end, not 30 s after its own beginning.
        assert_eq!(h.within(PONG_WAIT).by(pinged + s(25)), pinged + s(30));
        assert_eq!(h.within(PONG_WAIT).by(pinged + s(1)), pinged + s(30));
        assert_eq!(h.due(h.at, PONG_WAIT), Look::End);
        assert!(h.at <= t + s(150), "gone within two and a half minutes");
    }

    /// A connection heard from is pinged after [`PING`] of silence, and
    /// ended when nothing comes for [`PONG_WAIT`] after the ping; anything
    /// it sends, meanwhile or before, puts the ping off. A page that pings
    /// every 110 s is never pinged.
    #[test]
    fn a_silent_connection_is_pinged_and_ended_when_it_answers_nothing() {
        let t = tokio::time::Instant::now();
        let s = std::time::Duration::from_secs;
        let mut h = Heard::new(t, t, PING);
        assert_eq!(h.at, t + PING - s(4), "on the grid's point");
        // A ping from the page every 110 s: each comes before the core's.
        for k in 1..=100 {
            let page = t + s(110 * k);
            assert!(h.at > page, "the core would ping before the page's ping {k}");
            h.heard(page, PING);
            assert!(!h.asked);
        }
        // Heard at 11,000 s: pinged at the grid's first point from 11,116 s.
        assert_eq!(h.at, t + s(11_116));
        // Silent for PING: pinged, and looked at again PONG_WAIT later.
        let pinged = h.at;
        assert_eq!(h.due(pinged, PONG_WAIT), Look::Ping);
        assert_eq!(h.at, pinged + PONG_WAIT);
        // Answered (a pong): as heard.
        h.heard(pinged + s(1), PING);
        assert!(!h.asked);
        assert_eq!(h.due(h.at, PONG_WAIT), Look::Ping);
        // Nothing after the ping: ended, PONG_WAIT after it.
        assert_eq!(h.due(h.at, PONG_WAIT), Look::End);
    }

    /// Connections that fell silent within the same step of the grid (4 s)
    /// are pinged at one instant, one wake of the core for all of them,
    /// each by [`PING`] of silence and not before [`PING`]
    /// less a step; the time is an argument.
    #[test]
    fn connections_silent_within_a_step_are_pinged_together() {
        let o = tokio::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let step = ping_step(PING);
        assert_eq!(step, ms(4_000));
        let at = |heard| Heard::new(o, heard, PING).at;
        // Heard at 2.010, 2.350, 2.990 and 3.999 s: all pinged at 120 s.
        let first = at(o + ms(2_010));
        assert_eq!(first, o + ms(120_000));
        assert_eq!(at(o + ms(2_350)), first);
        assert_eq!(at(o + ms(2_990)), first);
        assert_eq!(at(o + ms(3_999)), first);
        // At 4.000 s, on the point itself: 120 s too; just after it: 124 s.
        assert_eq!(at(o + ms(4_000)), first);
        assert_eq!(at(o + ms(4_001)), o + ms(124_000));
        // Never later than PING of silence, never sooner than a step less.
        for heard in (0..20_000).step_by(37).map(|x| o + ms(x)) {
            let a = at(heard);
            assert!(a <= heard + PING && a >= heard + PING - step, "{:?}", a - heard);
        }
        // The end is exact, PONG_WAIT after the ping: within PING and
        // PONG_WAIT of the last frame.
        let mut h = Heard::new(o, o + ms(2_010), PING);
        assert_eq!(h.due(h.at, PONG_WAIT), Look::Ping);
        assert_eq!(h.at, first + PONG_WAIT);
        assert!(h.at <= o + ms(2_010) + PING + PONG_WAIT);
        // The grid of a test's short ping: its thirtieth, and its wait
        // scaled as PONG_WAIT is to PING.
        assert_eq!(ping_step(TEST_PING), TEST_PING / 30);
        assert_eq!(TEST_PONG_WAIT * 4, TEST_PING);
        assert_eq!(on_grid(o, o, step), o);
    }
}
