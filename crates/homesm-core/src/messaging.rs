//! Notifications that also go to channels outside HomeSM (rules.md, "Then:
//! steps"; capabilities.md, "Messages").
//!
//! Each person chooses device parts with the capability `messaging` (a
//! Telegram chat, a Slack channel, a mailbox) that their notifications also
//! go to. The choice is the core's, kept in `home.db` (`person_channel`) and
//! in memory; the module behind a channel knows nothing of people. A
//! notification goes to each channel as the command `send` on the one
//! command path, with the notification's id as its `reference` and the run
//! as its cause. An `answered` event from one of the person's channels that
//! names an open notification and one of its buttons answers it, as a press
//! in the browser does.
//!
//! A notification with a picture (a rule's `notify` with `picture`) asks
//! the camera for a still picture once, with `camera.snapshot` on the same
//! path, when one of its people's channels attaches pictures (the feature
//! `pictures`); those channels get the picture's address as `picture`. A
//! picture that is not taken within [`PICTURE_DEADLINE_MS`] leaves the
//! messages without it, and the camera's command in the activity log says
//! why.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::{Cause, Data};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal};
use crate::commands::{self, Who};
use crate::core::{Core, NotificationRec, lock};
use crate::model::Right;
use crate::ops::Op;

pub const CAPABILITY: &str = "messaging";
/// Channels one person's notifications also go to.
pub const MAX_CHANNELS: usize = 8;
/// The deadline of a notification's message: the module tries again within it.
const DEADLINE_MS: u64 = 60_000;
/// The longest text, title and button label a channel is given, in characters.
const MAX_TEXT: usize = 4000;
const MAX_TITLE: usize = 200;
const MAX_LABEL: usize = 40;
/// A channel with this feature attaches a still picture.
const PICTURES: &str = "pictures";
/// The capability a notification's picture comes from.
const CAMERA: &str = "camera";
/// How long a camera has to take a notification's picture; the messages
/// wait for it that long at most.
pub const PICTURE_DEADLINE_MS: u64 = 10_000;
/// Notifications waiting for their picture at once; one more goes without.
const MAX_PICTURE_WAITS: usize = 16;

/// Each person's channels: (device, part), in the order chosen.
#[derive(Debug, Default)]
pub struct Channels {
    by_person: HashMap<String, Vec<(String, String)>>,
    /// The camera commands whose picture notifications wait for, by
    /// operation.
    waits: HashMap<String, tokio::sync::oneshot::Sender<Option<String>>>,
}

impl Channels {
    pub fn of(&self, person: &str) -> Vec<(String, String)> {
        self.by_person.get(person).cloned().unwrap_or_default()
    }
    /// Every person with their channels.
    pub fn all(&self) -> impl Iterator<Item = (&String, &Vec<(String, String)>)> {
        self.by_person.iter()
    }
    /// A person's channels, for a test without their devices.
    #[cfg(test)]
    pub(crate) fn set(&mut self, person: &str, channels: Vec<(String, String)>) {
        self.by_person.insert(person.to_owned(), channels);
    }
}

/// Reads every person's channels from `home.db`.
pub async fn start(core: &Arc<Core>) {
    let rows: Vec<(String, String, String)> = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT person, device, part FROM person_channel ORDER BY person, ord")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("reading the people's channels: {e}");
            Vec::new()
        });
    let mut c = lock(&core.channels);
    for (person, device, part) in rows {
        c.by_person.entry(person).or_default().push((device, part));
    }
}

/// Whether a device part is a channel (it has the capability `messaging`),
/// and whether it attaches pictures.
fn channel(core: &Core, device: &str, part: &str) -> Option<bool> {
    lock(&core.model)
        .devices
        .get(device)
        .and_then(|d| d.part_capability(part, CAPABILITY))
        .map(|c| c.features.iter().any(|f| f == PICTURES))
}

/// At most `max` characters, with an ellipsis where it was cut.
fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The command `send` for a notification.
fn message_args(rec: &NotificationRec) -> Map<String, Json> {
    let mut args = Map::new();
    let body = &rec.body;
    let text = body["message"].as_str().unwrap_or_default();
    args.insert("text".into(), json!(shorten(text, MAX_TEXT)));
    if let Some(t) = body["title"].as_str().filter(|t| !t.is_empty()) {
        args.insert("title".into(), json!(shorten(t, MAX_TITLE)));
    }
    if let Some(i) = body["importance"].as_str() {
        args.insert("importance".into(), json!(i));
    }
    for (i, a) in body["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(3)
        .enumerate()
    {
        if let Some(label) = a["label"].as_str() {
            args.insert(format!("button_{}", i + 1), json!(shorten(label, MAX_LABEL)));
        }
    }
    args.insert("reference".into(), json!(rec.id));
    args
}

/// Sends a person's new notification to the channels they chose. The
/// commands go out beside the rule; their outcomes are in the activity log.
/// `words`: its title or message holds a person's words, passed on where a
/// conversation allows it: the channel is given them, and the activity log
/// writes the placeholder in their place (docs/contracts/rules.md, "Saved
/// nowhere").
pub fn fan_out(core: &Arc<Core>, person: &str, rec: &NotificationRec, cause: &Cause, words: bool) {
    send(core, person, rec, cause, To::All, words);
}

/// The arguments of the command `send` that hold a notification's title
/// and message, when they hold a person's words.
fn words_of(words: bool) -> Vec<String> {
    if words {
        vec!["text".to_owned(), "title".to_owned()]
    } else {
        Vec::new()
    }
}

/// Which of a person's channels a notification goes to.
#[derive(Clone, Copy)]
enum To<'a> {
    All,
    /// Those that attach no pictures.
    Plain,
    /// Those that attach pictures, with the picture's address when it was taken.
    Pictures(Option<&'a str>),
}

/// Sends notifications that go with a still picture from `camera` (device,
/// part): the channels that attach no pictures at once; the camera takes
/// the picture once, when a channel of their people attaches pictures, and
/// those channels get its address.
pub fn fan_out_with_picture(
    core: &Arc<Core>,
    home: &str,
    recs: Vec<(String, NotificationRec)>,
    cause: &Cause,
    camera: (String, String),
    words: bool,
) {
    let wanted = recs.iter().any(|(person, _)| {
        let chosen = lock(&core.channels).of(person);
        chosen.iter().any(|(d, p)| channel(core, d, p) == Some(true))
    });
    for (person, rec) in &recs {
        send(
            core,
            person,
            rec,
            cause,
            if wanted { To::Plain } else { To::All },
            words,
        );
    }
    if !wanted {
        return;
    }
    let (core2, home, cause) = (core.clone(), home.to_owned(), cause.clone());
    tokio::spawn(async move {
        let picture = take_picture(&core2, &home, &camera.0, &camera.1, &cause).await;
        for (person, rec) in &recs {
            send(
                &core2,
                person,
                rec,
                &cause,
                To::Pictures(picture.as_deref()),
                words,
            );
        }
    });
}

/// Asks the camera for a still picture and waits for it, at most
/// [`PICTURE_DEADLINE_MS`] and a second: its address, or `None`. Chat's
/// camera stills take theirs the same way (chat/pictures.rs).
pub(crate) async fn take_picture(
    core: &Arc<Core>,
    home: &str,
    device: &str,
    part: &str,
    cause: &Cause,
) -> Option<String> {
    let r = commands::command(
        core,
        &Who::home(home),
        device,
        part,
        CAMERA,
        "snapshot",
        &Map::new(),
        PICTURE_DEADLINE_MS,
        cause.clone(),
        None,
    )
    .await;
    let op = match r {
        Ok(j) => j["id"].as_str()?.to_owned(),
        Err(e) => {
            core.activity(
                "command",
                Some(device),
                Some(part),
                Some(CAMERA),
                Some("snapshot"),
                Some(&json!({ "command": "snapshot", "error": e.message })),
                Some("failed"),
                Some(cause),
                None,
            );
            return None;
        }
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut c = lock(&core.channels);
        if c.waits.len() >= MAX_PICTURE_WAITS {
            tracing::warn!(
                "{MAX_PICTURE_WAITS} notifications wait for pictures already: this one goes without"
            );
            return None;
        }
        c.waits.insert(op.clone(), tx);
    }
    // It may have ended before the wait was set.
    let ended = lock(&core.ops).get(&op).filter(|o| o.is_final()).map(picture_of);
    if let Some(p) = ended {
        lock(&core.channels).waits.remove(&op);
        return p;
    }
    let got = tokio::time::timeout(Duration::from_millis(PICTURE_DEADLINE_MS + 1000), rx).await;
    lock(&core.channels).waits.remove(&op);
    got.ok()?.ok()?
}

/// The picture's address a camera's command gave back.
fn picture_of(op: &Op) -> Option<String> {
    if op.state != "confirmed" {
        return None;
    }
    op.result.as_ref()?.get("picture")?.as_str().map(str::to_owned)
}

/// A command ended: a notification waiting for its picture gets it.
pub fn picture_taken(core: &Arc<Core>, op: &Op) {
    if op.capability.as_deref() != Some(CAMERA) {
        return;
    }
    let wait = lock(&core.channels).waits.remove(&op.id);
    if let Some(tx) = wait {
        let _ = tx.send(picture_of(op));
    }
}

/// Sends a notification to the person's channels, or some of them; with
/// the picture's address to those that attach one.
fn send(core: &Arc<Core>, person: &str, rec: &NotificationRec, cause: &Cause, to: To<'_>, words: bool) {
    let channels = lock(&core.channels).of(person);
    if channels.is_empty() {
        return;
    }
    let plain = message_args(rec);
    for (device, part) in channels {
        let Some(pictures) = channel(core, &device, &part) else {
            continue;
        };
        let mut args = plain.clone();
        match to {
            To::Plain if pictures => continue,
            To::Pictures(_) if !pictures => continue,
            To::Pictures(Some(p)) => {
                args.insert("picture".into(), json!(p));
            }
            _ => {}
        }
        command(core, device, part, args, cause, words_of(words));
    }
}

/// The command `send` to one channel, beside its caller, at the channel's
/// pace; its outcome is in the activity log (chat's line excepted,
/// `commands::unlogged`), with the placeholder for the arguments `words`
/// names.
fn command(
    core: &Arc<Core>,
    device: String,
    part: String,
    args: Map<String, Json>,
    cause: &Cause,
    words: Vec<String>,
) {
    let (core2, cause) = (core.clone(), cause.clone());
    tokio::spawn(async move {
        let who = Who {
            words: words.clone(),
            ..Who::system()
        };
        let r = commands::command(
            &core2,
            &who,
            &device,
            &part,
            CAPABILITY,
            "send",
            &args,
            DEADLINE_MS,
            cause.clone(),
            None,
        )
        .await;
        // A command that could not even start (the module is off, the
        // channel offline) leaves no operation: the log says so, except of
        // what stays out of it (chat's line, which names a conversation).
        if let Err(e) = r {
            if commands::unlogged(&cause) {
                tracing::info!("an outside channel was not told: {}", e.message);
                return;
            }
            core2.activity(
                "command",
                Some(&device),
                Some(&part),
                Some(CAPABILITY),
                Some("send"),
                Some(&json!({ "command": "send", "args": commands::logged(&args, &words), "error": e.message })),
                Some("failed"),
                Some(&cause),
                None,
            );
        }
    });
}

/// Tells one of a person's channels a line of the core's own and nothing
/// else (docs/modules/messages.md, "Told from Chat"): chat's "Amy wrote to
/// you in Family", never what was written. The caller has checked that it
/// is one of the person's channels and that they may be told now. With
/// chat's cause it is in no activity entry, and its operation carries no
/// `text`; the channel gets the whole line.
pub fn tell(core: &Arc<Core>, device: &str, part: &str, text: &str, cause: &Cause) {
    let mut args = Map::new();
    args.insert("text".into(), json!(shorten(text, MAX_TEXT)));
    command(core, device.to_owned(), part.to_owned(), args, cause, Vec::new());
}

/// An event of a channel: an answer to an open notification of the
/// person whose channel it is answers the notification.
pub fn on_event(
    core: &Arc<Core>,
    device: &str,
    part: &str,
    capability: &str,
    event: &str,
    data: &BTreeMap<String, Data>,
) {
    if capability != CAPABILITY || event != "answered" {
        return;
    }
    let Some(reference) = data.get("reference").and_then(Data::as_str) else {
        return;
    };
    let button = data.get("button").and_then(Data::as_f64).unwrap_or(0.0);
    if !reference.starts_with("n_") || !(1.0..=3.0).contains(&button) {
        return;
    }
    let person = {
        let n = lock(&core.notifications);
        match n.iter().find(|x| x.id == reference && x.answered.is_none()) {
            Some(rec) => rec.person.clone(),
            None => return,
        }
    };
    if !lock(&core.channels)
        .of(&person)
        .iter()
        .any(|(d, p)| d == device && p == part)
    {
        return;
    }
    let rec = {
        let mut n = lock(&core.notifications);
        let Some(rec) = n.iter_mut().find(|x| x.id == reference && x.answered.is_none()) else {
            return;
        };
        let Some(action) = rec.body["actions"]
            .get(button as usize - 1)
            .and_then(|a| a["id"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        rec.answered = Some(action);
        rec.clone()
    };
    let Some(action) = rec.answered.clone() else {
        return;
    };
    // An answer through an outside channel is from away (A6).
    let by = homesm_rules::Answerer {
        person: rec.person.clone(),
        at_home: false,
    };
    crate::automation::answer_by(core, &rec.id, &action, Some(by));
    crate::notifications::tell(core, &rec);
    let core = core.clone();
    tokio::spawn(async move {
        let home = rec.body["home"].as_str().unwrap_or(crate::model::FIRST_HOME);
        if let Err(e) = crate::automation::answer_kept(&core, home, vec![rec.id.clone()], &action).await {
            tracing::warn!("the answer to {} was taken but not saved: {e}", rec.id);
        }
    });
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/people/{id}/channels", get(channels_get).put(channels_put))
}

/// A person's outside channels as `GET /people/{id}/channels` answers them:
/// those chosen whose device part is still there.
pub fn channels_of(core: &Core, person: &str) -> Vec<(String, String)> {
    let chosen = lock(&core.channels).of(person);
    chosen
        .into_iter()
        .filter(|(d, part)| channel(core, d, part).is_some())
        .collect()
}

fn may_choose(p: &Principal, person: &str) -> Result<(), ApiError> {
    if p.person == person || p.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "you may choose only your own notifications' channels",
        ))
    }
}

fn answer(list: &[(String, String)]) -> Response {
    let channels: Vec<Json> = list
        .iter()
        .map(|(d, p)| json!({ "device": d, "part": p }))
        .collect();
    axum::Json(json!({ "channels": channels })).into_response()
}

async fn channels_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    may_choose(&p, &id)?;
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    let list: Vec<(String, String)> = lock(&core.channels)
        .of(&id)
        .into_iter()
        .filter(|(d, part)| channel(&core, d, part).is_some())
        .collect();
    Ok(answer(&list))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelRef {
    device: String,
    part: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelsBody {
    channels: Vec<ChannelRef>,
}

async fn channels_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ChannelsBody>,
) -> Result<Response, ApiError> {
    may_choose(&p, &id)?;
    if b.channels.len() > MAX_CHANNELS {
        return Err(ApiError::invalid(
            "/channels",
            format!("at most {MAX_CHANNELS} channels"),
        ));
    }
    let mut list: Vec<(String, String)> = Vec::new();
    {
        let m = lock(&core.model);
        let person = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        for (i, c) in b.channels.iter().enumerate() {
            let at = format!("/channels/{i}");
            let d = m
                .devices
                .get(&c.device)
                .filter(|_| m.right_of(Some(&p.person), &p.rights, &c.device) >= Right::See)
                .ok_or_else(|| ApiError::invalid(format!("{at}/device"), "no such device"))?;
            if d.part_capability(&c.part, CAPABILITY).is_none() {
                return Err(ApiError::invalid(
                    format!("{at}/part"),
                    "this part is not a channel for messages",
                ));
            }
            if m.right_of(Some(&person.id), &person.rights, &c.device) < Right::Control {
                return Err(ApiError::invalid(
                    format!("{at}/device"),
                    "this person may not control this channel",
                ));
            }
            let pair = (c.device.clone(), c.part.clone());
            if list.contains(&pair) {
                return Err(ApiError::invalid(at, "this channel is named twice"));
            }
            list.push(pair);
        }
    }
    let (person, rows) = (id.clone(), list.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM person_channel WHERE person = ?1", params![person])
                .map_err(|e| e.to_string())?;
            for (i, (d, part)) in rows.iter().enumerate() {
                tx.execute(
                    "INSERT INTO person_channel (person, device, part, ord) VALUES (?1, ?2, ?3, ?4)",
                    params![person, d, part, i as i64],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.channels).by_person.insert(id, list.clone());
    Ok(answer(&list))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_notification_becomes_a_message() {
        let rec = NotificationRec {
            id: "n_abc".into(),
            person: "u_amy".into(),
            at: 0,
            body: json!({ "message": "x".repeat(5000), "title": "The washing", "importance": "high",
                "actions": [{ "id": "done", "label": "Done" }, { "id": "routine.later", "label": "Later" }] }),
            answered: None,
        };
        let a = message_args(&rec);
        assert_eq!(a["text"].as_str().unwrap().chars().count(), MAX_TEXT);
        assert!(a["text"].as_str().unwrap().ends_with('…'));
        assert_eq!(a["title"], "The washing");
        assert_eq!(a["importance"], "high");
        assert_eq!(a["button_1"], "Done");
        assert_eq!(a["button_2"], "Later");
        assert!(!a.contains_key("button_3"));
        assert_eq!(a["reference"], "n_abc");
        assert_eq!(shorten("short", 10), "short");
    }

    use std::sync::Mutex;

    use futures_util::{SinkExt, StreamExt};
    use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
    use homesm_protocol::{Incoming, method, rpc};
    use tokio_tungstenite::tungstenite::Message;

    use crate::core::Config;
    use crate::host::Host;

    const ADDRESS: &str = "http://127.0.0.1:41873/p/q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s.jpg";

    /// A module the service manager would run, faked: it has `devices`,
    /// keeps every command it is sent and confirms it; a camera's picture
    /// with its address, except the camera `cam_gone`'s, which fails.
    async fn fake_module(
        mut listener: Listener,
        id: &'static str,
        devices: Json,
        log: Arc<Mutex<Vec<Json>>>,
    ) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({"session": "s1", "seq": 1});
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request {
                id: rid,
                method,
                params,
            }) = Incoming::parse(text.as_str())
            else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => {
                    json!({"protocol": 1, "module": {"id": id, "name": id, "version": "1", "offers": []}})
                }
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": devices}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(rid, &result))).await.unwrap();
            if method == method::COMMAND {
                log.lock().unwrap().push(params.clone());
                let mut op = json!({"op": params["op"], "state": "confirmed", "evidence": "Done.", "at": 1});
                if params["device"] == "cam_gone" {
                    op = json!({"op": params["op"], "state": "failed", "error": "the camera cannot be reached", "at": 1});
                } else if params["command"] == "snapshot" {
                    op["result"] = json!({ "picture": ADDRESS });
                }
                ws.send(Message::text(rpc::notification(method::OPERATION_UPDATED, &op)))
                    .await
                    .unwrap();
            }
        }
    }

    fn device(id: &str, kind: &str, capability: &str, features: &[&str]) -> Json {
        json!({"device": id, "identifiers": [{"scheme": "vendor", "value": id}], "availability": "online",
            "kind": kind, "parts": [{"part": "main", "capabilities": [{"capability": capability, "features": features}]}]})
    }

    async fn until(what: &str, f: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(tokio::time::Instant::now() < deadline, "never: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A notification with a picture: the camera takes one, once, when a
    /// channel attaches pictures; that channel gets its address, the
    /// others the message alone; a picture not taken leaves it out.
    #[tokio::test]
    async fn a_picture_goes_to_the_channels_that_attach_one() {
        let dir = std::env::temp_dir().join(format!("homesm-pictures-{}", homesm_base::ids::random(8)));
        let run_dir = dir.join("run");
        let core = Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: run_dir.clone(),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: dir.join("no such program"),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: vec!["camera".into(), "messages".into()],
            developer: Default::default(),
            beside: Default::default(),
        })
        .await
        .unwrap();
        std::fs::create_dir_all(&run_dir).unwrap();
        let cameras = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let modules = [
            (
                "camera",
                json!([
                    device("cam_door", "camera", "camera", &["snapshot"]),
                    device("cam_gone", "camera", "camera", &["snapshot"])
                ]),
                cameras.clone(),
            ),
            (
                "messages",
                json!([
                    device(
                        "tg",
                        "message_channel",
                        "messaging",
                        &["buttons", "replies", "pictures"]
                    ),
                    device("slack", "message_channel", "messaging", &["buttons"])
                ]),
                sent.clone(),
            ),
        ];
        for (id, devices, log) in modules {
            let listener = Listener::bind(&endpoint_for(&run_dir, id)).unwrap();
            tokio::spawn(fake_module(listener, id, devices, log));
            Host::start(&core, id);
        }
        let did = |module: &str, d: &str| {
            lock(&core.model)
                .by_module
                .get(&(module.to_owned(), d.to_owned()))
                .cloned()
        };
        until("the devices", || {
            ["cam_door", "cam_gone"]
                .iter()
                .all(|d| did("camera", d).is_some())
                && ["tg", "slack"].iter().all(|d| did("messages", d).is_some())
                && core.host.is_running("camera")
                && core.host.is_running("messages")
        })
        .await;
        let (door, gone, tg, slack) = (
            did("camera", "cam_door").unwrap(),
            did("camera", "cam_gone").unwrap(),
            did("messages", "tg").unwrap(),
            did("messages", "slack").unwrap(),
        );
        let home = lock(&core.model).device_home(&door).unwrap().to_owned();
        let main = |d: &str| (d.to_owned(), "main".to_owned());
        lock(&core.channels)
            .by_person
            .insert("u_amy".into(), vec![main(&tg), main(&slack)]);
        lock(&core.channels)
            .by_person
            .insert("u_bo".into(), vec![main(&slack)]);
        let rec = |id: &str, person: &str| NotificationRec {
            id: id.into(),
            person: person.into(),
            at: 0,
            body: json!({ "message": "Someone is at the door.", "importance": "normal", "actions": [] }),
            answered: None,
        };
        let cause = Cause::new(homesm_base::CauseBy::Rule, "someone_at_the_door");
        let args_to = |device: &str| -> Vec<Json> {
            sent.lock()
                .unwrap()
                .iter()
                .filter(|c| c["device"] == device)
                .map(|c| c["args"].clone())
                .collect()
        };

        // Amy's Telegram attaches pictures: one is taken for both of them.
        fan_out_with_picture(
            &core,
            &home,
            vec![
                ("u_amy".into(), rec("n_1", "u_amy")),
                ("u_bo".into(), rec("n_2", "u_bo")),
            ],
            &cause,
            main(&door),
            false,
        );
        until("three messages", || sent.lock().unwrap().len() == 3).await;
        {
            let c = cameras.lock().unwrap();
            assert_eq!(c.len(), 1, "one picture: {c:#?}");
            assert_eq!(
                (&c[0]["command"], &c[0]["deadline_ms"], &c[0]["cause"]["id"]),
                (
                    &json!("snapshot"),
                    &json!(PICTURE_DEADLINE_MS),
                    &json!("someone_at_the_door")
                )
            );
        }
        let to_tg = args_to("tg");
        assert_eq!(to_tg.len(), 1);
        assert_eq!(to_tg[0]["picture"], ADDRESS);
        assert_eq!(to_tg[0]["reference"], "n_1");
        let to_slack = args_to("slack");
        assert_eq!(to_slack.len(), 2);
        assert!(
            to_slack.iter().all(|a| a.get("picture").is_none()),
            "{to_slack:#?}"
        );
        assert!(lock(&core.channels).waits.is_empty(), "the wait is gone");

        // Only channels without pictures: no picture is taken.
        fan_out_with_picture(
            &core,
            &home,
            vec![("u_bo".into(), rec("n_3", "u_bo"))],
            &cause,
            main(&door),
            false,
        );
        until("the fourth message", || sent.lock().unwrap().len() == 4).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(cameras.lock().unwrap().len(), 1);

        // A camera that cannot be reached: the message goes without the picture.
        fan_out_with_picture(
            &core,
            &home,
            vec![("u_amy".into(), rec("n_4", "u_amy"))],
            &cause,
            main(&gone),
            false,
        );
        until("the sixth message", || sent.lock().unwrap().len() == 6).await;
        assert_eq!(cameras.lock().unwrap().len(), 2);
        let to_tg = args_to("tg");
        assert_eq!(to_tg[1]["reference"], "n_4");
        assert!(to_tg[1].get("picture").is_none(), "{to_tg:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
