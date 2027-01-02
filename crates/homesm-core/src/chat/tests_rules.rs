//! The rules' side of chat through the API as the program serves it
//! (docs/contracts/rules.md, "Chat", "Causes and loops", "Words stay where
//! they were written"): a
//! message said to the home runs a rule with its writer as the run's
//! person and gets its mark; commands judged by that person, named or not,
//! protected kinds always by their own right; a step's message with buttons
//! answered by another member, a routine's button, a reply in words; waits
//! that outlive a restart, a message's and a notification's; a saver who
//! left the conversation and Rule health; the home's pace; a message that
//! came too late; chat off; words written nowhere; the three examples.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const HERE: Option<&str> = Some("127.0.0.1");
/// A word no trace, activity entry or kept run may hold.
const SECRET: &str = "xylophone";

struct World {
    h: crate::api::tests::Home,
    lamp: String,
    door: String,
    fam: String,
}

impl World {
    fn core(&self) -> &Arc<Core> {
        &self.h.core
    }
    async fn ask(&self, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
        let s = session(self.core(), who);
        call(self.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
    }
    async fn ok(&self, who: &str, method: &str, path: &str, body: Json) -> Json {
        let r = self.ask(who, method, path, Some(body)).await;
        assert!(r.status.is_success(), "{method} {path}: {} {}", r.status, r.json);
        r.json
    }
    /// Saves a document as `who`; answers the answer.
    async fn save(&self, who: &str, doc: Json) -> Answer {
        let t = format!("{}s", doc["type"].as_str().unwrap());
        let id = doc["id"].as_str().unwrap().to_owned();
        let exists = lock(&self.core().auto)
            .get("p_home", homesm_rules::DocKind::parse(&t).unwrap(), &id)
            .is_some();
        if exists {
            self.ask(who, "PUT", &format!("/automation/{t}/{id}"), Some(doc))
                .await
        } else {
            self.ask(who, "POST", &format!("/automation/{t}"), Some(doc))
                .await
        }
    }
    async fn saved(&self, who: &str, doc: Json) {
        let r = self.save(who, doc).await;
        assert!(r.status.is_success(), "{} {}", r.status, r.json);
    }
    /// Writes "@Home <words>" in a conversation as `who`, from `from`.
    async fn say_from(&self, who: &str, cv: &str, words: &str, from: Option<&str>, extra: Json) -> Answer {
        let mut body = json!({ "client_id": key(), "parts": [{ "kind": "home" }, { "kind": "text", "text": format!(" {words}") }] });
        if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
            b.extend(e.clone());
        }
        let s = session(self.core(), who);
        call(
            self.core(),
            As::Cookie(&s),
            from,
            "POST",
            &format!("/chat/conversations/{cv}/messages"),
            Some(body),
            &[],
        )
        .await
    }
    async fn say(&self, who: &str, cv: &str, words: &str) -> Json {
        let r = self.say_from(who, cv, words, HERE, json!({})).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        r.json["message"].clone()
    }
    async fn message(&self, who: &str, cv: &str, id: &str) -> Json {
        let r = self
            .ask(
                who,
                "GET",
                &format!("/chat/conversations/{cv}/messages/{id}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json["message"].clone()
    }
    /// The mark under a message, once it is set.
    async fn handled(&self, who: &str, cv: &str, id: &str) -> Json {
        for _ in 0..250 {
            let m = self.message(who, cv, id).await;
            if let Some(h) = m.get("handled") {
                return h.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no mark under {id}");
    }
    /// The newest messages of a conversation, oldest first.
    async fn messages(&self, cv: &str) -> Vec<Json> {
        let r = self
            .ask(
                "u_amy",
                "GET",
                &format!("/chat/conversations/{cv}/messages"),
                None,
            )
            .await;
        r.json["messages"].as_array().cloned().unwrap_or_default()
    }
    /// The messages of the home in a conversation, once there are `n`.
    async fn home_messages(&self, cv: &str, n: usize) -> Vec<Json> {
        for _ in 0..250 {
            let list: Vec<Json> = self
                .messages(cv)
                .await
                .into_iter()
                .filter(|m| m["author"]["kind"] == json!("home") && m["kind"] == json!("text"))
                .collect();
            if list.len() >= n {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("fewer than {n} messages of the home in {cv}");
    }
    fn traces(&self, kind: &str, id: &str) -> Vec<homesm_rules::Trace> {
        let k = homesm_rules::DocKind::parse(kind).unwrap();
        lock(&self.core().auto)
            .engine("p_home")
            .map(|e| e.traces(k, id))
            .unwrap_or_default()
    }
    /// The newest trace of a document once it has ended.
    async fn ended(&self, kind: &str, id: &str) -> homesm_rules::Trace {
        for _ in 0..250 {
            if let Some(t) = self
                .traces(kind, id)
                .into_iter()
                .next()
                .filter(|t| t.ended.is_some())
            {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no run of {kind} {id} ended: {:#?}", self.traces(kind, id));
    }
    fn lamp_on(&self) -> Option<bool> {
        let key = (
            self.lamp.clone(),
            "main".to_owned(),
            "onoff".to_owned(),
            "on".to_owned(),
        );
        lock(&self.core().model)
            .values
            .get(&key)
            .and_then(|v| v.data.as_bool())
    }
    async fn health(&self, id: &str) -> Vec<String> {
        let r = self.ask("u_amy", "GET", "/automation/health", None).await;
        r.json["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["id"] == json!(id))
            .flat_map(|d| d["issues"].as_array().cloned().unwrap_or_default())
            .filter_map(|i| i["code"].as_str().map(str::to_owned))
            .collect()
    }
    /// A group conversation `who` starts with these people, the home in it.
    async fn group(&self, who: &str, people: &[&str], name: &str) -> String {
        let members: Vec<Json> = people
            .iter()
            .map(|p| json!({ "kind": "person", "id": p }))
            .collect();
        let r = self
            .ok(
                who,
                "POST",
                "/chat/conversations",
                json!({ "kind": "group", "client_id": key(), "name": name, "members": members }),
            )
            .await;
        let cv = r["id"].as_str().unwrap().to_owned();
        self.ok(
            who,
            "POST",
            &format!("/chat/conversations/{cv}/members"),
            json!({ "members": [{ "kind": "home" }] }),
        )
        .await;
        cv
    }
}

/// A fresh key, as a client makes one.
fn key() -> String {
    let r = homesm_base::ids::random(32);
    r.chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

/// The step of a trace, as text, to read what it says.
fn step_text(t: &homesm_rules::Trace, id: &str) -> String {
    let s = t
        .steps
        .iter()
        .rev()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no step {id} in {t:#?}"));
    serde_json::to_string(s).unwrap()
}

/// A household with chat on: Amy runs it; Bob lives here with no right of
/// his own; Cleo lives here and may configure (so control too), but has no
/// right for protected kinds. The hall lamp is a helper of the core; the
/// front door is a lock whose module does not run, so that a command sent
/// to it fails with "the module fake is not running", and one left out with
/// `not_allowed`.
async fn world() -> World {
    let h = home().await;
    let core = h.core.clone();
    crate::groups::settle(&core).await.unwrap();
    let none = Rights {
        home: Right::None,
        ..Default::default()
    };
    person(&core, "amy", Rights::administrator()).await;
    person(&core, "bob", none).await;
    person(
        &core,
        "cleo",
        Rights {
            home: Right::Configure,
            ..Default::default()
        },
    )
    .await;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let lamp = crate::helpers::add(&core, "p_home", "Hall lamp", Some("p_hall".into()), toggle)
        .await
        .unwrap();
    let mut lock_cap = proto::PartCapability::new("lock");
    lock_cap.values.clear();
    core.module_devices(
        "fake",
        vec![
            proto::Device::new(
                "front",
                vec![],
                proto::Availability::Online,
                vec![proto::Part::new("main", vec![lock_cap]).kind("lock")],
            )
            .kind("lock")
            .suggested_name("Front door"),
        ],
        false,
    );
    let door = lock(&core.model).device_id_for("fake", "front").cloned().unwrap();
    {
        let mut m = lock(&core.model);
        let d = m.devices.get_mut(&door).unwrap();
        d.place = Some("p_hall".into());
        d.name = "Front door".into();
    }
    let mut w = World {
        h,
        lamp,
        door,
        fam: String::new(),
    };
    let flat = w
        .ok(
            "u_amy",
            "POST",
            "/people/groups",
            json!({ "name": "Flatmates", "rights": { "home": "none" }, "role": "resident" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (u, groups) in [
        ("amy", json!(["g_hosts"])),
        ("bob", json!([flat])),
        ("cleo", json!([flat])),
    ] {
        w.ok(
            "u_amy",
            "PATCH",
            &format!("/people/u_{u}"),
            json!({ "groups": groups }),
        )
        .await;
    }
    w.ok("u_amy", "PUT", "/chat", json!({ "on": true })).await;
    let r = w.ask("u_amy", "GET", "/chat/conversations", None).await;
    w.fam = r.json[0]["id"].as_str().unwrap().to_owned();
    let fam = w.message_people().await;
    assert_eq!(
        fam,
        ["u_amy", "u_bob", "u_cleo"],
        "everyone who lives here is in Family"
    );
    w
}

impl World {
    async fn message_people(&self) -> Vec<String> {
        let r = self
            .ask("u_amy", "GET", &format!("/chat/conversations/{}", self.fam), None)
            .await;
        r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    }
    /// The example rule "Good night, Home" with this home's devices, and its
    /// routine Good night, which turns the hall lamp on (to see it sent).
    async fn good_night(&self) {
        self.saved(
            "u_amy",
            json!({ "format": 1, "type": "routine", "id": "good_night", "name": "Good night",
                "steps": [{ "id": "lamp", "do": "command", "target": { "device": self.lamp, "part": "main" },
                            "capability": "onoff", "command": "turn_on" }] }),
        )
        .await;
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/examples/rules/chat-good-night-to-home.rule.json"
        ))
        .unwrap()
        .replace("d_front_door", &self.door);
        self.saved("u_amy", serde_json::from_str(&text).unwrap()).await;
    }
}

#[tokio::test]
async fn good_night_said_to_the_home_runs_as_its_writer_and_is_marked_done() {
    let w = world().await;
    w.good_night().await;
    let m = w.say("u_amy", &w.fam, "Good  NIGHT, all").await;
    let id = m["id"].as_str().unwrap();
    let h = w.handled("u_amy", &w.fam, id).await;
    assert_eq!(h, json!({ "as": "done", "rule": "Good night, Home" }));
    // Bob may not see rules: no name.
    assert_eq!(w.handled("u_bob", &w.fam, id).await, json!({ "as": "done" }));
    let t = w.ended("rule", "good_night_to_home").await;
    assert_eq!(t.trigger.facts["matched"], json!("contains"));
    assert_eq!(t.trigger.facts["person"], json!("u_amy"));
    // Amy may command the lock: it was sent (its module does not run).
    assert!(step_text(&t, "lock").contains("not running"), "{t:#?}");
    let routine = w.ended("routine", "good_night").await;
    assert_eq!(routine.result, "finished", "{routine:#?}");
    assert_eq!(w.lamp_on(), Some(true));
    // The reply is the home's, quiet, to her message, with the count as a value.
    let replies = w.home_messages(&w.fam, 1).await;
    let r = &replies[0];
    assert_eq!(r["reply_to"], json!(id));
    assert_eq!(r["parts"][1]["kind"], json!("value"));
    assert_eq!(r["cause"]["step"], json!("answer"));
    // The home's reply starts nothing: the rule ran once.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(w.traces("rule", "good_night_to_home").len(), 1);
}

#[tokio::test]
async fn what_a_person_stood_behind_is_on_the_disk_at_once_without_an_orderly_stop() {
    let w = world().await;
    w.good_night().await;
    let m = w.say("u_amy", &w.fam, "good night").await;
    w.handled("u_amy", &w.fam, m["id"].as_str().unwrap()).await;
    // The routine turned the lamp on for Amy, and nothing waits for an
    // answer: the lamp's cause, with Amy behind it, is kept all the same, so
    // that a power cut does not make a `for` on it judge as from nobody.
    for _ in 0..250 {
        let kept = w
            .core()
            .db
            .call(|d| {
                Ok(d.state
                    .query_row(
                        "SELECT value FROM automation_state WHERE key = 'causes'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok())
            })
            .await
            .unwrap();
        if kept
            .as_deref()
            .is_some_and(|k| k.contains(&w.lamp) && k.contains(homesm_rules::PERSON_CAUSE_MARK))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the lamp's cause was not written");
}

#[tokio::test]
async fn a_mark_that_comes_after_not_allowed_changes_nothing() {
    let w = world().await;
    let m = w.say("u_bob", &w.fam, "hello").await;
    let id = m["id"].as_str().unwrap().to_owned();
    assert_eq!(w.handled("u_amy", &w.fam, &id).await["as"], json!("nothing"));
    let mark = |kind, rule: Option<(String, String)>| {
        crate::chat::rules::mark(
            w.core().clone(),
            "p_home".into(),
            id.clone(),
            "home".into(),
            kind,
            rule,
        )
    };
    mark(homesm_rules::MarkKind::NotAllowed, None).await;
    assert_eq!(w.handled("u_amy", &w.fam, &id).await["as"], json!("not_allowed"));
    // Marks are set by tasks of their own: "Done" told before a command was
    // left out may reach the file after it, and changes nothing then.
    mark(
        homesm_rules::MarkKind::Done,
        Some(("good_night_to_home".into(), "Good night, Home".into())),
    )
    .await;
    assert_eq!(
        w.handled("u_amy", &w.fam, &id).await,
        json!({ "as": "not_allowed" })
    );
}

#[tokio::test]
async fn only_a_rule_or_a_routine_is_refused_for_a_conversation_its_saver_is_not_in() {
    let w = world().await;
    // Dan may configure and does not live here: he is not in Family.
    person(
        w.core(),
        "dan",
        Rights {
            home: Right::Configure,
            ..Default::default()
        },
    )
    .await;
    assert!(!w.message_people().await.contains(&"u_dan".to_owned()));
    let rule = json!({ "format": 1, "type": "rule", "id": "heard", "name": "Heard", "enabled": true,
        "when": [{ "id": "said", "kind": "message", "in": "home" }],
        "then": [{ "id": "w", "do": "send_message", "to": "reply", "text": [{ "text": "Heard." }] },
                 { "id": "pause", "do": "delay", "for": { "blank": "after" } }] });
    let mut plain = rule.clone();
    plain["then"].as_array_mut().unwrap().pop();
    let r = w.save("u_dan", plain).await;
    assert_eq!(r.json["problems"][0]["code"], json!("not_member"), "{}", r.json);
    assert_eq!(r.json["problems"][0]["at"], json!("/when/0/in"), "{}", r.json);
    // A recipe names no conversation of this home's own and runs nowhere.
    let mut inner = rule;
    inner["id"] = json!("rc");
    w.saved(
        "u_dan",
        json!({ "format": 1, "type": "recipe", "id": "rc", "name": "Rc",
            "blanks": [{ "id": "after", "title": "After", "type": "duration", "default": { "duration": "PT1M" } }],
            "rule": inner }),
    )
    .await;
}

#[tokio::test]
async fn a_person_without_the_right_gets_not_allowed_and_the_command_is_not_sent() {
    let w = world().await;
    w.good_night().await;
    // Bob may control nothing: the routine's lamp is left out, and the lock.
    let m = w.say("u_bob", &w.fam, "good night").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await["as"], json!("not_allowed"));
    let routine = w.ended("routine", "good_night").await;
    assert!(
        step_text(&routine, "lamp").contains("not_allowed: bob may not control Hall lamp"),
        "{routine:#?}"
    );
    assert_ne!(w.lamp_on(), Some(true), "nothing was sent to the lamp");
    let t = w.ended("rule", "good_night_to_home").await;
    assert!(step_text(&t, "lock").contains("not_allowed"), "{t:#?}");
    // Cleo controls the lamp, and has no right for protected kinds.
    let m = w.say("u_cleo", &w.fam, "good night").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await["as"], json!("not_allowed"));
    for _ in 0..100 {
        if w.lamp_on() == Some(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(w.lamp_on(), Some(true), "Cleo's lamp was sent");
    let t = w.ended("rule", "good_night_to_home").await;
    assert!(
        step_text(&t, "lock").contains("not_allowed: cleo may not command Front door, a protected kind"),
        "{t:#?}"
    );
}

#[tokio::test]
async fn a_persons_right_for_a_room_is_judged_as_they_have_it_when_the_command_goes() {
    let w = world().await;
    w.good_night().await;
    // Bob may control the front door, and nothing in the hall.
    let door_only = json!({ "rights": { "home": "none", "devices": { w.door.clone(): "control" } } });
    w.ok("u_amy", "PATCH", "/people/u_bob", door_only).await;
    let m = w.say("u_bob", &w.fam, "good night").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await["as"], json!("not_allowed"));
    let routine = w.ended("routine", "good_night").await;
    assert!(
        step_text(&routine, "lamp").contains("not_allowed: bob may not control Hall lamp"),
        "{routine:#?}"
    );
    assert_ne!(w.lamp_on(), Some(true), "nothing was sent to the lamp");
    // Given the hall, the lamp goes for him; the lock, a protected kind, not.
    let hall = json!({ "rights": { "home": "none", "places": { "p_hall": "control" } } });
    w.ok("u_amy", "PATCH", "/people/u_bob", hall).await;
    let m = w.say("u_bob", &w.fam, "good night again").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await["as"], json!("not_allowed"));
    for _ in 0..100 {
        if w.lamp_on() == Some(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(w.lamp_on(), Some(true), "the hall's lamp was sent for Bob");
    let t = w.ended("rule", "good_night_to_home").await;
    assert!(
        step_text(&t, "lock").contains("not_allowed: bob may not command Front door, a protected kind"),
        "{t:#?}"
    );
}

/// Whether a message's writer is at home is the access check's one answer
/// (`api::peer_of`): through a tunnel module's door they are away, whatever
/// private address the tunnel names, and a later command of the run their
/// message started is judged so; written from the home's network, the same
/// command goes. Amy may command the front door from anywhere when she
/// writes, and only from the home's network by the time the command goes.
#[tokio::test]
async fn a_message_through_a_tunnel_is_away_when_its_runs_later_command_is_judged() {
    let w = world().await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "lock_up", "name": "Lock up", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": "home", "words": { "contains": ["lock up"] } }],
            "then": [
                { "id": "wait", "do": "delay", "for": { "duration": "PT1S" } },
                { "id": "lock", "do": "command", "target": { "device": w.door, "part": "main" },
                  "capability": "lock", "command": "lock" }] }),
    )
    .await;
    let held = |only: bool| {
        let mut m = lock(&w.core().model);
        let amy = m.people.get_mut("u_amy").unwrap();
        amy.rights.home_network_only = only;
        amy.own.home_network_only = only;
    };
    for (n, (from, at_home)) in [("192.168.1.30", true), ("tunnel:192.168.1.30", false)]
        .into_iter()
        .enumerate()
    {
        held(false);
        let r = w
            .say_from("u_amy", &w.fam, "lock up", Some(from), json!({}))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{from}: {}", r.json);
        held(true);
        let mut t = None;
        for _ in 0..250 {
            // The delay ends at the engine's tick, which a test drives.
            crate::automation::tick(w.core());
            let all = w.traces("rule", "lock_up");
            if all.len() == n + 1 && all[0].ended.is_some() {
                t = all.into_iter().next();
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let t =
            t.unwrap_or_else(|| panic!("{from}: the run did not end: {:#?}", w.traces("rule", "lock_up")));
        let lock_step = step_text(&t, "lock");
        if at_home {
            assert!(!lock_step.contains("not_allowed"), "{from}: {lock_step}");
            assert!(lock_step.contains("not running"), "{from}: {lock_step}");
        } else {
            assert!(
                lock_step.contains("not_allowed: amy may command Front door only from the home's network"),
                "{from}: {lock_step}"
            );
        }
    }
}

#[tokio::test]
async fn good_night_written_at_a_wall_panel_starts_nothing_and_gets_no_mark() {
    let w = world().await;
    w.good_night().await;
    let p = w
        .ok("u_amy", "POST", "/panels", json!({ "name": "Kitchen" }))
        .await;
    let panel = p["id"].as_str().unwrap().to_owned();
    w.ok(
        "u_amy",
        "PUT",
        &format!("/panels/{panel}/pin"),
        json!({ "pin": "4711" }),
    )
    .await;
    let r = w
        .say_from(
            "u_amy",
            &w.fam,
            "good night",
            HERE,
            json!({ "via": { "panel": panel, "as": "u_bob" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["message"]["id"].as_str().unwrap().to_owned();
    // The same words said to the home elsewhere are marked at once.
    let other = w.say("u_amy", &w.fam, "good night").await;
    w.handled("u_amy", &w.fam, other["id"].as_str().unwrap()).await;
    assert!(w.message("u_amy", &w.fam, &id).await.get("handled").is_none());
    let runs = w.traces("rule", "good_night_to_home");
    assert_eq!(
        runs.len(),
        1,
        "only the message not written at the panel: {runs:#?}"
    );
}

/// A rule run by hand that asks in Family and, once answered, turns the
/// lamp on and locks the door as whoever answered.
fn asking(answer_from: Option<Json>, reply: bool) -> Json {
    let mut ask = json!({ "id": "ask", "do": "send_message", "to": "home",
        "text": [{ "text": "Lights?" }],
        "actions": [{ "label": "On", "answer": "on" }, { "label": "Lamp", "routine": "lamp_on" }],
        "wait": "PT1H", "answer_into": "answer", "answered_by_into": "who" });
    if let Some(f) = answer_from {
        ask["answer_from"] = f;
    }
    if reply {
        ask["reply_into"] = json!("words");
    }
    json!({ "format": 1, "type": "rule", "id": "lights", "name": "Lights?", "enabled": true,
        "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
        "then": [ask] })
}

impl World {
    async fn lamp_routine(&self) {
        self.saved(
            "u_amy",
            json!({ "format": 1, "type": "routine", "id": "lamp_on", "name": "Lamp on",
                "steps": [{ "id": "lamp", "do": "command", "target": { "device": self.lamp, "part": "main" },
                            "capability": "onoff", "command": "turn_on" }] }),
        )
        .await;
    }
    async fn run(&self, kind: &str, id: &str) {
        self.ok(
            "u_amy",
            "POST",
            &format!("/automation/{kind}s/{id}/run"),
            json!({}),
        )
        .await;
    }
    async fn press(&self, who: &str, cv: &str, m: &str, button: &str) -> Answer {
        self.ask(
            who,
            "POST",
            &format!("/chat/conversations/{cv}/messages/{m}/answer"),
            Some(json!({ "button": button })),
        )
        .await
    }
}

#[tokio::test]
async fn a_named_answerer_s_command_is_sent_and_a_protected_kind_still_needs_their_own_right() {
    let w = world().await;
    w.lamp_routine().await;
    let mut doc = asking(Some(json!(["u_bob"])), false);
    doc["then"].as_array_mut().unwrap().extend([
        json!({ "id": "lamp", "do": "command", "target": { "device": w.lamp, "part": "main" },
                "capability": "onoff", "command": "turn_on" }),
        json!({ "id": "lock", "do": "command", "target": { "device": w.door, "part": "main" },
                "capability": "lock", "command": "lock" }),
    ]);
    w.saved("u_amy", doc).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    assert_eq!(msg["buttons"].as_array().unwrap().len(), 2, "{msg}");
    // Cleo's answer does not count: refused, and the wait goes on.
    let r = w.press("u_cleo", &w.fam, id, "on").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = w.press("u_bob", &w.fam, id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["answers"],
        json!([{ "by": "u_bob", "button": "on", "label": "On" }])
    );
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("by u_bob"), "{t:#?}");
    // Named in answer_from: the lamp goes as any rule's command, though Bob
    // controls nothing; the lock needs his own right, which he has not.
    assert_eq!(w.lamp_on(), Some(true));
    assert!(
        step_text(&t, "lock").contains("not_allowed: bob may not command Front door"),
        "{t:#?}"
    );
    // The buttons that answer went with the wait; the routine's stays.
    for _ in 0..100 {
        let m = w.message("u_amy", &w.fam, id).await;
        if m["buttons"].as_array().is_some_and(|b| b.len() == 1) {
            assert_eq!(m["buttons"][0]["id"], json!("routine.lamp_on"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the answer's button stayed");
}

#[tokio::test]
async fn buttons_answered_by_another_member_and_a_routine_s_button_that_ends_no_wait() {
    let w = world().await;
    w.lamp_routine().await;
    let mut doc = asking(None, false);
    doc["then"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "lock", "do": "command",
        "target": { "device": w.door, "part": "main" }, "capability": "lock", "command": "lock" }));
    w.saved("u_amy", doc).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    // Bob presses the routine's button: the routine runs as Bob, who may
    // not control the lamp; the wait goes on.
    let r = w.press("u_bob", &w.fam, id, "routine.lamp_on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let routine = w.ended("routine", "lamp_on").await;
    assert!(
        step_text(&routine, "lamp").contains("not_allowed"),
        "{routine:#?}"
    );
    assert_ne!(w.lamp_on(), Some(true));
    assert!(
        w.traces("rule", "lights")[0].ended.is_none(),
        "a routine's button ends no wait"
    );
    // Any member's answer counts: Cleo answers, and is the run's person from
    // then on, not named: the lock needs her own right.
    let r = w.press("u_cleo", &w.fam, id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("answer: on, by u_cleo"), "{t:#?}");
    assert!(step_text(&t, "lock").contains("not_allowed: cleo"), "{t:#?}");
}

#[tokio::test]
async fn a_routine_s_button_pressed_first_leaves_the_pressers_answer_to_count() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(Some(json!(["u_bob"])), false)).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    // Bob, whose answer alone counts, presses the routine's button first.
    let r = w.press("u_bob", &w.fam, id, "routine.lamp_on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    w.ended("routine", "lamp_on").await;
    // Pressing it again runs the routine again, with him; the message shows
    // his press once.
    let r = w.press("u_bob", &w.fam, id, "routine.lamp_on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for _ in 0..250 {
        if w.traces("routine", "lamp_on")
            .iter()
            .filter(|t| t.ended.is_some())
            .count()
            == 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(w.traces("routine", "lamp_on").len(), 2, "run again");
    // His answer is no second answer: it counts, and ends the wait.
    let r = w.press("u_bob", &w.fam, id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["answers"],
        json!([{ "by": "u_bob", "button": "routine.lamp_on", "label": "Lamp" },
               { "by": "u_bob", "button": "on", "label": "On" }])
    );
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("answer: on, by u_bob"), "{t:#?}");
    // The routine's button works on after the wait, each press a run.
    let r = w.press("u_bob", &w.fam, id, "routine.lamp_on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["message"]["answers"].as_array().map(Vec::len), Some(2));
    for _ in 0..250 {
        if w.traces("routine", "lamp_on").len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(w.traces("routine", "lamp_on").len(), 3);
}

#[tokio::test]
async fn a_reply_in_words_is_taken_by_reply_into_and_written_back_with_its_source() {
    let w = world().await;
    w.lamp_routine().await;
    let mut doc = asking(None, true);
    doc["then"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "back", "do": "send_message", "to": "home",
        "reply_to": { "step": "ask" }, "text": [{ "text": "You said: " }, { "expr": { "var": "words" } }],
        "quiet": true }));
    w.saved("u_amy", doc).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    let r = w
        .ask(
            "u_bob",
            "POST",
            &format!("/chat/conversations/{}/messages", w.fam),
            Some(json!({ "client_id": key(), "reply_to": id,
                "parts": [{ "kind": "text", "text": format!("tomorrow {SECRET}") }] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let reply = r.json["message"]["id"].as_str().unwrap().to_owned();
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("replied"), "{t:#?}");
    let back = w.home_messages(&w.fam, 2).await[1].clone();
    assert_eq!(back["parts"][1]["text"], json!(format!("tomorrow {SECRET}")));
    assert_eq!(back["source"], json!({ "person": "u_bob", "message": reply }));
    assert_eq!(back["reply_to"], json!(id));
    // The reply a waiting step took gets no mark, and starts nothing.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(w.message("u_amy", &w.fam, &reply).await.get("handled").is_none());
    // The words are in no trace.
    let all = serde_json::to_string(&w.traces("rule", "lights")).unwrap();
    assert!(!all.contains(SECRET), "{all}");
}

#[tokio::test]
async fn a_restart_while_a_message_and_a_notification_wait_lets_their_answers_reach_the_runs() {
    let w = world().await;
    w.lamp_routine().await;
    let mut doc = asking(None, false);
    doc["then"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "lamp", "do": "command",
        "target": { "device": w.lamp, "part": "main" }, "capability": "onoff", "command": "turn_on" }));
    w.saved("u_amy", doc).await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "tell", "name": "Tell", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "n", "do": "notify", "to": ["u_cleo"], "message": [{ "text": "Lamp?" }],
                       "actions": [{ "label": "Yes", "answer": "yes" }], "wait": "PT1H", "answer_into": "a" },
                     { "id": "lamp", "do": "command", "target": { "device": w.lamp, "part": "main" },
                       "capability": "onoff", "command": "turn_off" }] }),
    )
    .await;
    w.run("rule", "lights").await;
    w.run("rule", "tell").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap().to_owned();
    // Both waits were kept when they began, without an orderly stop.
    for _ in 0..100 {
        let saved = w
            .core()
            .db
            .call(|d| {
                d.state
                    .query_row(
                        "SELECT value FROM automation_state WHERE key = 'runs/p_home'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_default();
        if saved.matches("\"answer\"").count() + saved.matches("\"message\"").count() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let note = lock(&w.core().notifications)
        .iter()
        .find(|n| n.person == "u_cleo")
        .map(|n| n.id.clone())
        .unwrap();
    // Another core on the same data, as after a power cut.
    let c = reopen(&w.h.dir).await;
    let s = session(&c, "u_cleo");
    let r = call(
        &c,
        As::Cookie(&s),
        HERE,
        "POST",
        &format!("/chat/conversations/{}/messages/{id}/answer", w.fam),
        Some(json!({ "button": "on" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        &c,
        As::Cookie(&s),
        HERE,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": "yes" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    for (rule, step) in [("lights", "ask"), ("tell", "n")] {
        let mut done = None;
        for _ in 0..250 {
            let t = lock(&c.auto)
                .engine("p_home")
                .and_then(|e| e.traces(homesm_rules::DocKind::Rule, rule).into_iter().next());
            if let Some(t) = t.filter(|t| t.ended.is_some()) {
                done = Some(t);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let t = done.unwrap_or_else(|| panic!("{rule} did not go on after the restart"));
        assert!(step_text(&t, step).contains("u_cleo"), "{t:#?}");
    }
}

#[tokio::test]
async fn an_answered_wait_does_not_come_back_after_a_power_cut() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, false)).await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "tell", "name": "Tell", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "n", "do": "notify", "to": ["u_cleo"], "message": [{ "text": "Lamp?" }],
                       "actions": [{ "label": "Yes", "answer": "yes" }], "wait": "PT1H", "answer_into": "a" }] }),
    )
    .await;
    w.run("rule", "lights").await;
    w.run("rule", "tell").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap().to_owned();
    assert_eq!(running(w.core(), "lights"), Some(1));
    // Both answers end their runs; each is acknowledged once the runs kept
    // say so on the disk.
    let r = w.press("u_bob", &w.fam, &id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let note = lock(&w.core().notifications)
        .iter()
        .find(|n| n.person == "u_cleo")
        .map(|n| n.id.clone())
        .unwrap();
    let r = w
        .ask(
            "u_cleo",
            "POST",
            &format!("/notifications/{note}/answer"),
            Some(json!({ "action": "yes" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(running(w.core(), "lights"), Some(0));
    assert_eq!(running(w.core(), "tell"), Some(0));
    // Another core on the same data at once, as after a power cut: neither
    // wait comes back to run out.
    let c = reopen(&w.h.dir).await;
    assert_eq!(running(&c, "lights"), Some(0), "the message's wait came back");
    assert_eq!(running(&c, "tell"), Some(0), "the notification's wait came back");
}

/// `state.db` refuses what the rules keep: the row itself, or only the end
/// of the transaction it is written in.
const REFUSE_ROW: &str = "CREATE TRIGGER refuse BEFORE INSERT ON automation_state
    BEGIN SELECT RAISE(ABORT, 'refused'); END;";
const REFUSE_COMMIT: &str = "CREATE TABLE parent (id INTEGER PRIMARY KEY);
    CREATE TABLE child (id INTEGER REFERENCES parent (id) DEFERRABLE INITIALLY DEFERRED);
    CREATE TRIGGER refuse AFTER INSERT ON automation_state
    BEGIN INSERT INTO child VALUES (1); END;";

async fn in_state(c: &Arc<Core>, sql: &'static str) {
    c.db.call(move |d| d.state.execute_batch(sql).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

async fn in_home(c: &Arc<Core>, sql: &'static str) {
    c.db.call(move |d| d.home.execute_batch(sql).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

fn running(c: &Arc<Core>, rule: &str) -> Option<u32> {
    lock(&c.auto)
        .engine("p_home")
        .and_then(|e| e.state(homesm_rules::DocKind::Rule, rule))
        .map(|s| s.running)
}

/// How many notifications say `message`.
fn told(c: &Arc<Core>, message: &str) -> usize {
    let n = lock(&c.notifications);
    n.iter().filter(|n| n.body["message"] == message).count()
}

/// A notification's answer as `home.db` has it.
async fn answer_on_disk(c: &Arc<Core>, note: &str) -> Option<String> {
    let id = note.to_owned();
    c.db.call(move |d| {
        d.home
            .query_row("SELECT answered FROM notification WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// Cleo's answer to a notification, on `c`.
async fn cleo_says_yes(c: &Arc<Core>, note: &str) -> Answer {
    let s = session(c, "u_cleo");
    let body = Some(json!({ "action": "yes" }));
    let path = format!("/notifications/{note}/answer");
    call(c, As::Cookie(&s), HERE, "POST", &path, body, &[]).await
}

/// A rule that asks Cleo and then tells her "Went on", run until it waits;
/// answers its question's notification.
async fn cleo_is_asked(w: &World) -> String {
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "tell", "name": "Tell", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [
                { "id": "n", "do": "notify", "to": ["u_cleo"], "message": [{ "text": "Lamp?" }],
                  "actions": [{ "label": "Yes", "answer": "yes" }], "wait": "PT1H", "answer_into": "a" },
                { "id": "on", "do": "notify", "to": ["u_cleo"], "message": [{ "text": "Went on" }] },
            ] }),
    )
    .await;
    w.run("rule", "tell").await;
    assert_eq!(running(w.core(), "tell"), Some(1));
    // The run that waits is on the disk.
    crate::automation::runs_kept(w.core(), "p_home").await.unwrap();
    let n = lock(&w.core().notifications);
    n.iter()
        .find(|n| n.body["message"] == "Lamp?")
        .unwrap()
        .id
        .clone()
}

/// An answer whose run cannot be written is not acknowledged. Sent again
/// once the disk takes it, it is, and no run took it twice.
#[tokio::test]
async fn an_answer_that_could_not_be_written_is_written_when_sent_again_and_taken_once() {
    for refuse in [REFUSE_ROW, REFUSE_COMMIT] {
        let w = world().await;
        let note = cleo_is_asked(&w).await;
        in_state(w.core(), refuse).await;
        for _ in 0..2 {
            let r = cleo_says_yes(w.core(), &note).await;
            assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
            assert_eq!(r.json["error"]["code"], "internal", "{}", r.json);
            assert_eq!(answer_on_disk(w.core(), &note).await, None);
        }
        assert_eq!(running(w.core(), "tell"), Some(0), "the run took it");
        in_state(w.core(), "DROP TRIGGER refuse;").await;
        let r = cleo_says_yes(w.core(), &note).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
        assert_eq!(answer_on_disk(w.core(), &note).await.as_deref(), Some("yes"));
        assert_eq!(told(w.core(), "Went on"), 1);
        let c = reopen(&w.h.dir).await;
        assert_eq!(running(&c, "tell"), Some(0), "the wait came back");
    }
}

/// A power cut after an answer that was refused brings the wait back with
/// its question open, so that it can be answered.
#[tokio::test]
async fn a_power_cut_after_an_answer_that_was_not_written_asks_again() {
    for refuse in [REFUSE_ROW, REFUSE_COMMIT] {
        let w = world().await;
        let note = cleo_is_asked(&w).await;
        in_state(w.core(), refuse).await;
        let r = cleo_says_yes(w.core(), &note).await;
        assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
        let c = reopen(&w.h.dir).await;
        assert_eq!(running(&c, "tell"), Some(1), "it waits again");
        in_state(&c, "DROP TRIGGER refuse;").await;
        let r = cleo_says_yes(&c, &note).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
        assert_eq!(running(&c, "tell"), Some(0));
        assert_eq!(answer_on_disk(&c, &note).await.as_deref(), Some("yes"));
    }
}

/// A stop between the two databases: the run is on the disk as it went on,
/// and its notification still open. The start closes it, as nothing waits
/// for it any more, and the same answer sent again is taken by nothing.
#[tokio::test]
async fn a_power_cut_between_the_run_and_its_notification_repeats_nothing() {
    let w = world().await;
    let note = cleo_is_asked(&w).await;
    in_home(
        w.core(),
        "CREATE TRIGGER refuse BEFORE UPDATE ON notification
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .await;
    let r = cleo_says_yes(w.core(), &note).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(answer_on_disk(w.core(), &note).await, None);
    let c = reopen(&w.h.dir).await;
    assert_eq!(running(&c, "tell"), Some(0), "the run went on");
    assert_eq!(told(&c, "Went on"), 1);
    in_home(&c, "DROP TRIGGER refuse;").await;
    let r = cleo_says_yes(&c, &note).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(answer_on_disk(&c, &note).await.as_deref(), Some("dismissed"));
    assert_eq!(told(&c, "Went on"), 1, "the run went on twice");
}

/// The copy of the runs lost behind a writer too far behind is written
/// again before the answer is acknowledged.
#[tokio::test]
async fn an_answer_whose_write_was_lost_behind_a_full_line_is_written_again() {
    let w = world().await;
    let note = cleo_is_asked(&w).await;
    let (go, held) = std::sync::mpsc::channel::<()>();
    w.core().db.post(move |_| {
        let _ = held.recv();
    });
    // More than the line and what is kept behind it hold.
    for _ in 0..10_000 {
        w.core().db.post(|_| {});
    }
    let (r, ()) = tokio::join!(cleo_says_yes(w.core(), &note), async {
        while running(w.core(), "tell") != Some(0) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        go.send(()).unwrap();
    });
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(answer_on_disk(w.core(), &note).await.as_deref(), Some("yes"));
    let c = reopen(&w.h.dir).await;
    assert_eq!(running(&c, "tell"), Some(0), "the wait came back");
}

/// The same for a press of a message's button: refused while the run that
/// took it cannot be written, answered when the same press comes again.
#[tokio::test]
async fn a_press_whose_run_could_not_be_written_is_answered_when_pressed_again() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, false)).await;
    w.run("rule", "lights").await;
    crate::automation::runs_kept(w.core(), "p_home").await.unwrap();
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap().to_owned();
    in_state(w.core(), REFUSE_ROW).await;
    for _ in 0..2 {
        let r = w.press("u_bob", &w.fam, &id, "on").await;
        assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    }
    assert_eq!(running(w.core(), "lights"), Some(0), "the run took it");
    in_state(w.core(), "DROP TRIGGER refuse;").await;
    let r = w.press("u_bob", &w.fam, &id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["answers"],
        json!([{ "by": "u_bob", "button": "on", "label": "On" }]),
        "stored once"
    );
    let c = reopen(&w.h.dir).await;
    assert_eq!(running(&c, "lights"), Some(0), "the wait came back");
}

#[tokio::test]
async fn an_answer_stored_before_a_stop_that_its_step_did_not_take_is_taken_when_pressed_again() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, false)).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap().to_owned();
    // Cleo's press is on the disk, and the stop came before the run took it.
    let (fam, place) = (w.fam.clone(), super::ids::place_of(&id).unwrap());
    w.core()
        .db
        .call(move |d| {
            let f = d
                .chat(
                    "p_home",
                    crate::db::ChatOpen::Existing,
                    homesm_base::time::now_ms(),
                )?
                .unwrap();
            let b: String = f
                .conn
                .query_row(
                    "SELECT buttons FROM message WHERE conversation = ?1 AND place = ?2",
                    rusqlite::params![fam, place],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let b: Json = serde_json::from_str(&b).unwrap();
            let on = super::buttons::find(&b, "on").unwrap().clone();
            let b = super::buttons::with_answer(&b, "u_cleo", &on).unwrap();
            f.conn
                .execute(
                    "UPDATE message SET buttons = ?3 WHERE conversation = ?1 AND place = ?2",
                    rusqlite::params![fam, place, b.to_string()],
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(w.traces("rule", "lights")[0].ended.is_none());
    // She presses it again, as her page does when it was not answered.
    let r = w.press("u_cleo", &w.fam, &id, "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["message"]["answers"],
        json!([{ "by": "u_cleo", "button": "on", "label": "On" }]),
        "stored once"
    );
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("answer: on, by u_cleo"), "{t:#?}");
}

/// A press whose step is on the disk and whose read for the answer fails
/// after it: the press is answered with the fault, and the answer still
/// reaches the run that waits for it, which ends with it.
#[tokio::test]
async fn an_answer_whose_read_after_its_step_fails_still_reaches_the_waiting_run() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, false)).await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap().to_owned();
    *super::change::FAIL_DONE.lock().unwrap() = Some(w.fam.clone());
    let r = w.press("u_cleo", &w.fam, &id, "on").await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
    assert_eq!(*super::change::FAIL_DONE.lock().unwrap(), None, "the read failed");
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("answer: on, by u_cleo"), "{t:#?}");
    let m = w.message("u_amy", &w.fam, &id).await;
    assert_eq!(
        m["answers"],
        json!([{ "by": "u_cleo", "button": "on", "label": "On" }]),
        "stored once"
    );
}

/// A reply in words that ended a wait, cut off by a power cut before chat
/// wrote that its work was done (the core's minute): the next start hands
/// it over again, and it stays that wait's answer, starting no rule and
/// getting no mark, since the run kept the message its wait took.
#[tokio::test]
async fn a_reply_taken_by_a_wait_is_not_heard_again_after_a_power_cut() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, true)).await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "heard", "name": "Heard", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": "home" }],
            "then": [{ "id": "lamp", "do": "command", "target": { "device": w.lamp, "part": "main" },
                       "capability": "onoff", "command": "turn_on" }] }),
    )
    .await;
    w.run("rule", "lights").await;
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    let r = w
        .ask(
            "u_bob",
            "POST",
            &format!("/chat/conversations/{}/messages", w.fam),
            Some(json!({ "client_id": key(), "reply_to": id,
                "parts": [{ "kind": "text", "text": "tomorrow" }] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let reply = r.json["message"]["id"].as_str().unwrap().to_owned();
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("replied"), "{t:#?}");
    // What the writer was handed is written: the runs kept at the reply.
    w.core().db.call(|_| Ok(())).await.unwrap();
    // A power cut: another core on the same data, its messages' work handed
    // over at the start.
    let c = reopen(&w.h.dir).await;
    super::todo::at_start(&c, homesm_base::time::now_ms()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let heard = lock(&c.auto)
        .engine("p_home")
        .map(|e| e.traces(homesm_rules::DocKind::Rule, "heard"))
        .unwrap_or_default();
    assert!(heard.is_empty(), "the reply started a rule: {heard:#?}");
    let s = session(&c, "u_amy");
    let r = call(
        &c,
        As::Cookie(&s),
        HERE,
        "GET",
        &format!("/chat/conversations/{}/messages/{reply}", w.fam),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["message"].get("handled").is_none(), "no mark: {}", r.json);
}

/// A core of its own on a data folder that exists.
async fn reopen(dir: &std::path::Path) -> Arc<Core> {
    Core::open(crate::core::Config {
        data_dir: dir.to_owned(),
        runtime_dir: dir.join("run2"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_rule_whose_saver_left_the_conversation_hears_nothing_and_rule_health_says_so() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_bob", "u_cleo"], "Trip").await;
    let rule = json!({ "format": 1, "type": "rule", "id": "trip", "name": "Trip", "enabled": true,
        "when": [{ "id": "said", "kind": "message", "in": trip }],
        "then": [{ "id": "w", "do": "send_message", "to": trip, "text": [{ "text": "Heard." }] }] });
    // Bob may not configure; Cleo, a member, saves it.
    w.saved("u_cleo", rule.clone()).await;
    assert!(w.health("trip").await.is_empty(), "{:?}", w.health("trip").await);
    w.ok(
        "u_cleo",
        "POST",
        &format!("/chat/conversations/{trip}/leave"),
        json!({}),
    )
    .await;
    // Rule health shows it at once; a message there is ignored for it.
    let mut issues = Vec::new();
    for _ in 0..100 {
        issues = w.health("trip").await;
        if issues.contains(&"not_member".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(issues.contains(&"not_member".to_owned()), "{issues:?}");
    let m = w.say("u_bob", &trip, "hello").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &trip, id).await["as"], json!("nothing"));
    let t = &w.traces("rule", "trip")[0];
    assert_eq!(t.result, "ignored");
    assert!(
        t.trigger.facts["note"]
            .as_str()
            .unwrap()
            .starts_with("not_member"),
        "{t:#?}"
    );
    // Cleo may not change it any more: she is no member there.
    let mut renamed = rule.clone();
    renamed["name"] = json!("Our trip");
    let r = w.save("u_cleo", renamed.clone()).await;
    assert!(r.status.is_client_error(), "{} {}", r.status, r.json);
    assert_eq!(r.json["problems"][0]["code"], json!("not_member"), "{}", r.json);
    assert_eq!(r.json["problems"][0]["at"], json!("/when/0/in"), "{}", r.json);
    // Turning it off changes nothing else, and keeps who saved it.
    let mut off = rule.clone();
    off["enabled"] = json!(false);
    w.saved("u_amy", off).await;
    let e = w.ask("u_amy", "GET", "/automation/rules/trip", None).await;
    assert_eq!(e.json["state"]["changed_by"], json!("u_cleo"));
    // Amy, a member, changes it: hers now, and Rule health is clear.
    w.saved("u_amy", renamed).await;
    let e = w.ask("u_amy", "GET", "/automation/rules/trip", None).await;
    assert_eq!(e.json["state"]["changed_by"], json!("u_amy"));
    assert!(!w.health("trip").await.contains(&"not_member".to_owned()));
}

/// Rule `b`, which writes into `to` once a day, and rule `a`, run by hand,
/// which switches `b` off.
async fn switching(w: &World, to: &str) {
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "b", "name": "B", "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "lamp", "do": "command", "target": { "device": w.lamp, "part": "main" },
                       "capability": "onoff", "command": "turn_on" },
                     { "id": "w", "do": "send_message", "to": to, "text": [{ "text": "Morning." }] }] }),
    )
    .await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "a", "name": "A", "enabled": true,
            "when": [{ "id": "t", "kind": "time", "at": "08:00" }],
            "then": [{ "id": "sw", "do": "switch_rule", "rule": "b", "on": false }] }),
    )
    .await;
}

impl World {
    /// Whether rule `b` is on, once rule `a` ran and switched it.
    async fn b_on_after_a(&self) -> bool {
        self.run("rule", "a").await;
        self.ended("rule", "a").await;
        for _ in 0..100 {
            let e = self.ask("u_amy", "GET", "/automation/rules/b", None).await;
            if e.json["document"]["enabled"] == json!(false) {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }
}

#[tokio::test]
async fn a_rule_that_uses_chat_is_switched_by_another_while_chat_is_off() {
    let w = world().await;
    switching(&w, "home").await;
    w.ok("u_amy", "PUT", "/chat", json!({ "on": false })).await;
    assert!(w.health("b").await.contains(&"chat_off".to_owned()));
    assert!(!w.b_on_after_a().await, "switch_rule turned it off");
    // Who saved it stays as it was, and the problem with it.
    let e = w.ask("u_amy", "GET", "/automation/rules/b", None).await;
    assert_eq!(e.json["state"]["changed_by"], json!("u_amy"));
    assert!(w.health("b").await.contains(&"chat_off".to_owned()));
}

#[tokio::test]
async fn a_rule_that_writes_where_the_home_was_taken_out_is_switched_by_another() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_bob"], "Trip").await;
    switching(&w, &trip).await;
    let r = w
        .ask(
            "u_amy",
            "DELETE",
            &format!("/chat/conversations/{trip}/members?member=home"),
            None,
        )
        .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let mut issues = Vec::new();
    for _ in 0..100 {
        issues = w.health("b").await;
        if issues.contains(&"not_member".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(issues.contains(&"not_member".to_owned()), "{issues:?}");
    assert!(!w.b_on_after_a().await, "switch_rule turned it off");
}

#[tokio::test]
async fn the_homes_messages_keep_their_pace() {
    let w = world().await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "routine", "id": "chatty", "name": "Chatty",
            "steps": [{ "id": "loop", "do": "repeat", "count": { "number": 11 },
                        "steps": [{ "id": "w", "do": "send_message", "to": "home", "text": [{ "text": "Hello" }],
                                    "quiet": true }] }] }),
    )
    .await;
    w.run("routine", "chatty").await;
    let t = w.ended("routine", "chatty").await;
    assert_eq!(t.result, "finished_with_problems", "{t:#?}");
    assert!(step_text(&t, "w").contains("limit_reached"), "{t:#?}");
    assert_eq!(w.home_messages(&w.fam, 10).await.len(), 10);
    assert!(w.health("chatty").await.contains(&"limit_reached".to_owned()));
}

#[tokio::test]
async fn a_message_that_came_too_late_starts_nothing() {
    let w = world().await;
    w.good_night().await;
    let r = w
        .say_from("u_amy", &w.fam, "good night", HERE, json!({ "waited": "PT11M" }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["message"]["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await, json!({ "as": "too_late" }));
    assert!(w.traces("rule", "good_night_to_home").is_empty());
}

#[tokio::test]
async fn a_home_without_documents_has_nothing_for_what_is_said_to_it() {
    let w = world().await;
    let m = w.say("u_bob", &w.fam, "hello").await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &w.fam, id).await, json!({ "as": "nothing" }));
    // A message not said to the home gets no mark.
    let r = w
        .ask(
            "u_bob",
            "POST",
            &format!("/chat/conversations/{}/messages", w.fam),
            Some(json!({ "client_id": key(), "parts": [{ "kind": "text", "text": "hello all" }] })),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let plain = r.json["message"]["id"].as_str().unwrap();
    assert!(w.message("u_amy", &w.fam, plain).await.get("handled").is_none());
}

#[tokio::test]
async fn with_chat_off_a_rule_that_uses_it_is_only_switched_and_rule_health_says_so() {
    let w = world().await;
    w.good_night().await;
    w.ok("u_amy", "PUT", "/chat", json!({ "on": false })).await;
    assert!(
        w.health("good_night_to_home")
            .await
            .contains(&"chat_off".to_owned())
    );
    let doc = w
        .ask("u_amy", "GET", "/automation/rules/good_night_to_home", None)
        .await
        .json["document"]
        .clone();
    let mut renamed = doc.clone();
    renamed["name"] = json!("Night");
    let r = w.save("u_amy", renamed).await;
    assert_eq!(r.json["problems"][0]["code"], json!("chat_off"), "{}", r.json);
    // Cleo turns it off: accepted, and Amy is still who saved it.
    let mut off = doc.clone();
    off["enabled"] = json!(false);
    w.saved("u_cleo", off).await;
    let e = w
        .ask("u_amy", "GET", "/automation/rules/good_night_to_home", None)
        .await;
    assert_eq!(e.json["document"]["enabled"], json!(false));
    assert_eq!(e.json["state"]["changed_by"], json!("u_amy"));
    // Chat on again: checked again, and no longer chat_off.
    w.ok("u_amy", "PUT", "/chat", json!({ "on": true })).await;
    let state = w
        .ask("u_amy", "GET", "/automation/rules/good_night_to_home", None)
        .await
        .json["state"]
        .clone();
    assert!(!state.to_string().contains("chat_off"), "{state}");
}

#[tokio::test]
async fn with_chat_off_a_wait_that_ends_opens_no_chat_file() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, false)).await;
    w.run("rule", "lights").await;
    let asked = w.home_messages(&w.fam, 1).await[0].clone();
    let id = asked["id"].as_str().unwrap().to_owned();
    w.ok("u_amy", "PUT", "/chat", json!({ "on": false })).await;
    // The run that waits for an answer is stopped while chat is off: its
    // buttons are not settled then, and the file stays closed.
    w.ok("u_amy", "POST", "/automation/rules/lights/stop", json!({}))
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        w.core().db.chat_files_open(),
        0,
        "no chat file is open while chat is off"
    );
    // Chat on again: the answer's button nothing waits for any more is gone
    // before anyone presses it, its routine's button stays, a change of the
    // message with its own number.
    w.ok("u_amy", "PUT", "/chat", json!({ "on": true })).await;
    let now = w.message("u_amy", &w.fam, &id).await;
    assert_eq!(
        now["buttons"],
        json!([{ "id": "routine.lamp_on", "label": "Lamp", "routine": true }]),
        "{now}"
    );
    assert!(
        now["rev"].as_i64().unwrap() > asked["rev"].as_i64().unwrap(),
        "{now}"
    );
}

#[tokio::test]
async fn a_persons_words_are_never_written_into_the_activity_log_a_trace_or_a_kept_run() {
    let w = world().await;
    let shop = w.group("u_amy", &["u_bob"], "Shop").await;
    w.ok(
        "u_amy",
        "PATCH",
        &format!("/chat/conversations/{shop}"),
        json!({ "pass_on": true }),
    )
    .await;
    let list = w
        .ok(
            "u_amy",
            "POST",
            "/lists",
            json!({ "name": "Shopping", "kind": "shopping" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "buy", "name": "Buy", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": shop, "from": ["u_bob"],
                       "words": { "starts_with": ["buy"] } }],
            "then": [{ "id": "add", "do": "command", "target": { "device": list, "part": "main" },
                       "capability": "list", "command": "add", "args": { "text": { "trigger": "text" } } }] }),
    )
    .await;
    let m = w.say("u_bob", &shop, &format!("buy {SECRET} milk")).await;
    let id = m["id"].as_str().unwrap();
    assert_eq!(w.handled("u_amy", &shop, id).await["as"], json!("done"));
    let t = w.ended("rule", "buy").await;
    assert_eq!(t.result, "finished", "{t:#?}");
    // Passed on where the conversation allows it: the list has the words.
    let l = w.ask("u_amy", "GET", &format!("/lists/{list}"), None).await;
    assert!(l.json.to_string().contains(SECRET), "{}", l.json);
    // And nowhere else.
    w.core().flush(true).await;
    let a = w.ask("u_amy", "GET", "/history/activity?limit=500", None).await;
    // The list's own record of its new item is the list's: the words were
    // passed on to it. Everything else holds the placeholder at most.
    let entries: Vec<&Json> = a.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| !(e["what"] == json!("event") && e["value"] == json!("item_added")))
        .collect();
    let log = serde_json::to_string(&entries).unwrap();
    assert!(
        log.contains("‹message, 18 characters›"),
        "the command's argument: {log}"
    );
    assert!(!log.contains(SECRET), "{log}");
    let traces = serde_json::to_string(&w.traces("rule", "buy")).unwrap();
    assert!(traces.contains("‹message, "), "{traces}");
    assert!(!traces.contains(SECRET), "{traces}");
    let kept = lock(&w.core().auto)
        .engine("p_home")
        .unwrap()
        .save_runs()
        .to_string();
    assert!(!kept.contains(SECRET), "{kept}");
    // The command's cause names the run with Bob behind it; the activity
    // log's link names the run itself.
    let command = entries.iter().find(|e| e["what"] == json!("command")).unwrap();
    assert_eq!(command["cause"]["parent"], json!(t.run), "{command}");
}

#[tokio::test]
async fn an_automation_reads_a_message_without_the_things_it_links() {
    let w = world().await;
    let shop = w.group("u_amy", &["u_bob"], "Shop").await;
    let at = format!("/chat/conversations/{shop}");
    w.ok("u_amy", "PATCH", &at, json!({ "pass_on": true })).await;
    let list = async |name: &str| {
        let body = json!({ "name": name, "kind": "shopping" });
        w.ok("u_amy", "POST", "/lists", body).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let shopping = list("Shopping").await;
    let secret = list(SECRET).await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "buy", "name": "Buy", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": shop, "from": ["u_amy"],
                       "words": { "starts_with": ["buy"] } }],
            "then": [{ "id": "add", "do": "command", "target": { "device": shopping, "part": "main" },
                       "capability": "list", "command": "add", "args": { "text": { "trigger": "text" } } }] }),
    )
    .await;
    let parts = json!([
        { "kind": "home" },
        { "kind": "text", "text": " buy milk" },
        { "kind": "ref", "to": "list", "id": secret },
    ]);
    let r = w
        .say_from("u_amy", &shop, "", HERE, json!({ "parts": parts }))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(w.ended("rule", "buy").await.result, "finished");
    // What it passed on to people who may not see the other list.
    let l = w.ask("u_amy", "GET", &format!("/lists/{shopping}"), None).await;
    let said = l.json.to_string();
    assert!(
        said.contains("milk") && !said.contains(SECRET) && !said.contains(&secret),
        "{said}"
    );
}

#[tokio::test]
async fn a_run_is_found_by_its_cause_s_id_and_a_try_out_may_be_told_a_reply() {
    let w = world().await;
    w.lamp_routine().await;
    w.saved("u_amy", asking(None, true)).await;
    w.run("rule", "lights").await;
    w.home_messages(&w.fam, 1).await;
    let run = w.traces("rule", "lights")[0].run.clone();
    // As a command's cause names it while a person stands behind the run.
    let r = w
        .ok(
            "u_amy",
            "POST",
            "/automation/rules/lights/stop",
            json!({ "run": format!("{run}{}", homesm_rules::PERSON_CAUSE_MARK) }),
        )
        .await;
    assert_eq!(r["stopped"], json!(1));
    // A dry run told who answered and a reply in words; a reply too long is refused.
    let dry = |steps: Json| json!({ "dry": true, "pretend_steps": steps });
    let r = w
        .ask(
            "u_amy",
            "POST",
            "/automation/rules/lights/run",
            Some(dry(
                json!([{ "step": "ask", "outcome": "answered", "answer": "on", "by": "u_bob" }]),
            )),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let r = w
        .ask(
            "u_amy",
            "POST",
            "/automation/rules/lights/run",
            Some(dry(
                json!([{ "step": "ask", "outcome": "replied", "reply": "tomorrow" }]),
            )),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    for bad in [
        json!([{ "step": "ask", "outcome": "replied", "reply": "a".repeat(1001) }]),
        json!([{ "step": "ask", "outcome": "replied" }]),
        json!([{ "step": "ask", "outcome": "answered", "answer": "on", "by": "Bob" }]),
        json!([{ "step": "ask", "outcome": "answered", "answer": "on", "by": "u_Bob" }]),
        json!([{ "step": "ask", "outcome": "failed", "reply": "x" }]),
    ] {
        let r = w
            .ask(
                "u_amy",
                "POST",
                "/automation/rules/lights/run",
                Some(dry(bad.clone())),
            )
            .await;
        assert_eq!(
            r.json["error"]["field"],
            json!("/pretend_steps/0"),
            "{bad}: {}",
            r.json
        );
    }
}

#[tokio::test]
async fn the_three_examples_are_saved_and_run() {
    let w = world().await;
    let example = |name: &str| -> String {
        std::fs::read_to_string(format!(
            "{}/../../contracts/examples/rules/{name}.rule.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    };
    // The devices they name, this home's: a washing machine that measures
    // its power, the to-do list, a front door with a lock, a camera and a
    // doorbell's button.
    let power = proto::PartCapability::new("power_measurement");
    let mut lock_cap = proto::PartCapability::new("lock");
    lock_cap.values.clear();
    let mut button = proto::PartCapability::new("button");
    button.values.clear();
    let mut camera = proto::PartCapability::new("camera").with_features(&["snapshot"]);
    camera.values.clear();
    w.core().module_devices(
        "fake",
        vec![
            proto::Device::new(
                "washer",
                vec![],
                proto::Availability::Online,
                vec![proto::Part::new("main", vec![power])],
            )
            .kind("washing_machine")
            .suggested_name("Washing machine"),
            proto::Device::new(
                "door",
                vec![],
                proto::Availability::Online,
                vec![
                    proto::Part::new("main", vec![lock_cap, camera]).kind("lock"),
                    proto::Part::new("doorbell", vec![button]),
                ],
            )
            .kind("doorbell")
            .suggested_name("Front door"),
        ],
        false,
    );
    let (washer, door) = {
        let m = lock(&w.core().model);
        (
            m.device_id_for("fake", "washer").cloned().unwrap(),
            m.device_id_for("fake", "door").cloned().unwrap(),
        )
    };
    let todo = w
        .ok(
            "u_amy",
            "POST",
            "/lists",
            json!({ "name": "To do", "kind": "todo" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.lamp_routine().await;
    for id in ["porch_light_10_min", "good_night"] {
        w.saved(
            "u_amy",
            json!({ "format": 1, "type": "routine", "id": id, "name": id,
                "steps": [{ "id": "lamp", "do": "command", "target": { "device": w.lamp, "part": "main" },
                            "capability": "onoff", "command": "turn_on" }] }),
        )
        .await;
    }
    for name in [
        "chat-washing-who-hangs-it-up",
        "chat-good-night-to-home",
        "chat-doorbell-picture",
    ] {
        let text = example(name)
            .replace("d_washing_machine", &washer)
            .replace("d_to_do", &todo)
            .replace("d_front_door", &door);
        let r = w.save("u_amy", serde_json::from_str(&text).unwrap()).await;
        assert_eq!(r.status, StatusCode::CREATED, "{name}: {}", r.json);
        assert!(
            !r.json["state"].to_string().contains("problems\":[{"),
            "{name}: {}",
            r.json
        );
    }
    // Asks and waits: Bob answers "I will" and is thanked by name.
    w.run("rule", "washing_who_hangs_it_up").await;
    let ask = w.home_messages(&w.fam, 1).await[0].clone();
    let r = w
        .press("u_bob", &w.fam, ask["id"].as_str().unwrap(), "mine")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let thanks = w.home_messages(&w.fam, 2).await[1].clone();
    assert_eq!(thanks["reply_to"], ask["id"]);
    assert!(thanks.to_string().contains("bob"), "{thanks}");
    // Started by a message: done, as Amy.
    let m = w.say("u_amy", &w.fam, "good night").await;
    assert_eq!(
        w.handled("u_amy", &w.fam, m["id"].as_str().unwrap()).await["as"],
        json!("done")
    );
    // A camera's picture: the message is written at once, its picture
    // coming; this camera's module does not run, so the still does not
    // come and the message says so, a change of its own.
    w.run("rule", "doorbell_picture").await;
    let t = w.ended("rule", "doorbell_picture").await;
    assert_eq!(t.result, "finished", "{t:#?}");
    let list = w.home_messages(&w.fam, 4).await;
    let bell = list
        .iter()
        .find(|m| m.get("attachment").is_some())
        .unwrap_or_else(|| panic!("no doorbell message: {list:#?}"))
        .clone();
    let id = bell["id"].as_str().unwrap();
    let place = crate::chat::ids::place_of(id).unwrap();
    let mut m = bell.clone();
    for _ in 0..600 {
        if m["attachment"].get("state") != Some(&json!("coming")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        m = w.message("u_amy", &w.fam, id).await;
    }
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "state": "no_answer" }),
        "{m}"
    );
    assert_eq!(m["rev"].as_i64(), Some(place + 1));
}

// ------------------------------------------------------------------ the joined branch

/// The traces of a rule as `who` reads them through the API.
async fn traces_as(w: &World, who: &str, id: &str) -> Vec<Json> {
    let r = w
        .ask(who, "GET", &format!("/automation/rules/{id}/traces"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json.as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_trace_hides_a_message_from_a_reader_who_is_not_in_its_conversation() {
    let w = world().await;
    // Bob is not in the trip.
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "milk", "name": "Milk", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": trip, "words": { "contains": ["milk"] } }],
            "then": [{ "id": "more", "do": "wait_for", "timeout": "PT1H",
                       "trigger": { "id": "next", "kind": "message", "in": trip } }] }),
    )
    .await;
    w.say("u_cleo", &trip, &format!("buy milk {SECRET}")).await;
    for _ in 0..250 {
        if w.traces("rule", "milk")
            .first()
            .is_some_and(|t| t.steps.iter().any(|s| s.id == "more"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.say("u_cleo", &trip, "and bread").await;
    w.ended("rule", "milk").await;
    // A member reads its facts, the words as the placeholder.
    let t = &traces_as(&w, "u_cleo", "milk").await[0];
    let f = &t["trigger"]["facts"];
    assert_eq!(
        (f["conversation"].clone(), f["person"].clone()),
        (json!(trip), json!("u_cleo")),
        "{t}"
    );
    assert!(f["text"].as_str().unwrap().starts_with("‹message, "), "{t}");
    let waited = t["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!("more"))
        .unwrap();
    assert!(waited["note"].as_str().unwrap().contains(&trip), "{t}");
    // Bob, no member, reads none of either message's facts.
    let t = &traces_as(&w, "u_bob", "milk").await[0];
    let f = t["trigger"]["facts"].as_object().unwrap();
    assert_eq!(f.get("hidden"), Some(&json!(true)), "{t}");
    let mut keys: Vec<&String> = f.keys().collect();
    keys.sort();
    assert_eq!(keys, ["at", "hidden"], "{t}");
    let waited = t["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!("more"))
        .unwrap();
    assert_eq!(waited["note"], json!("{\"hidden\":true}"), "{t}");
    assert_eq!(t["result"], json!("finished"), "the run itself is told");
    // An AI connection is in no conversation.
    let mcp = crate::automation::traces_of(w.core(), "p_home", "rule", "milk", None).unwrap();
    assert_eq!(mcp[0]["trigger"]["facts"]["hidden"], json!(true));
    // And the words are nowhere.
    for who in ["u_cleo", "u_bob"] {
        let all = serde_json::to_string(&traces_as(&w, who, "milk").await).unwrap();
        assert!(!all.contains(SECRET), "{all}");
    }
}

/// A rule of Amy's that listens and writes in `cv`.
fn in_trip(id: &str, cv: &str) -> Json {
    json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true,
        "when": [{ "id": "said", "kind": "message", "in": cv }],
        "then": [{ "id": "w", "do": "send_message", "to": cv, "text": [{ "text": "Heard." }] }] })
}

#[tokio::test]
async fn erasing_the_homes_chat_with_chat_on_checks_the_rules_again_at_once() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved("u_amy", in_trip("trip", &trip)).await;
    assert!(!w.health("trip").await.contains(&"not_member".to_owned()));
    let r = w.ask("u_amy", "POST", "/chat/erase", None).await;
    let at = homesm_base::time::parse_rfc3339(r.json["at"].as_str().unwrap()).unwrap();
    crate::chat::night::run_due(w.core(), "p_home", at, crate::chat::night::steady_ms())
        .await
        .unwrap();
    // At once, before anything uses the new file: every conversation is new.
    let problems = lock(&w.core().auto)
        .engine("p_home")
        .and_then(|e| e.state(homesm_rules::DocKind::Rule, "trip"))
        .map(|s| s.problems)
        .unwrap();
    assert!(
        problems
            .iter()
            .any(|p| p.code == homesm_rules::ProblemCode::NotMember && p.at == "/when/0/in"),
        "{problems:?}"
    );
    assert!(w.health("trip").await.contains(&"not_member".to_owned()));
}

#[tokio::test]
async fn after_a_start_no_document_shows_not_member_before_its_chat_file_is_used() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved("u_amy", in_trip("trip", &trip)).await;
    // Another core on the same data: nothing has asked for the file yet.
    let c = reopen(&w.h.dir).await;
    let problems = lock(&c.auto)
        .engine("p_home")
        .and_then(|e| e.state(homesm_rules::DocKind::Rule, "trip"))
        .map(|s| s.problems)
        .unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let s = session(&c, "u_amy");
    let r = call(&c, As::Cookie(&s), HERE, "GET", "/automation/health", None, &[]).await;
    assert!(!r.json.to_string().contains("not_member"), "{}", r.json);
}

#[tokio::test]
async fn a_reply_to_a_message_of_the_home_older_than_its_key_is_said_to_the_home() {
    let w = world().await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "heard", "name": "Heard", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": "home" }],
            "then": [{ "id": "w", "do": "send_message", "to": "reply", "reply_to": "trigger",
                       "text": [{ "text": "Heard." }], "quiet": true }] }),
    )
    .await;
    let d = super::write::HomeDraft {
        key: homesm_rules::MessageKey {
            run: "op_run_old".into(),
            step: "water".into(),
            pass: 1,
        },
        conversation: "home".into(),
        parts: json!([{ "kind": "text", "text": "Who waters the garden?" }]),
        mention: None,
        reply_to: None,
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: true,
        source: None,
        store_by: homesm_base::time::now_ms() + 8_000,
        saver: Some("u_amy".into()),
    };
    let id = match super::write::submit_home(w.core(), "p_home", d).await.unwrap() {
        super::write::HomeStored::Stored { row, .. } => row.id,
        super::write::HomeStored::Nobody => panic!("nobody"),
    };
    // Written 10 days ago: the night took its key after 8 days.
    let (fam, place) = (w.fam.clone(), super::ids::place_of(&id).unwrap());
    w.core()
        .db
        .call(move |d| {
            let f = d
                .chat(
                    "p_home",
                    crate::db::ChatOpen::Existing,
                    homesm_base::time::now_ms(),
                )?
                .unwrap();
            f.conn
                .execute(
                    "UPDATE message SET at = at - ?3, key = NULL WHERE conversation = ?1 AND place = ?2",
                    rusqlite::params![fam, place, 10 * homesm_base::time::DAY],
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    // Family hears what is said to the home: a reply to the home's message is.
    let r = w
        .ask(
            "u_bob",
            "POST",
            &format!("/chat/conversations/{}/messages", w.fam),
            Some(json!({ "client_id": key(), "reply_to": id,
                "parts": [{ "kind": "text", "text": "done, watered" }] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let reply = r.json["message"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w.handled("u_amy", &w.fam, &reply).await["as"], json!("done"));
    let t = w.ended("rule", "heard").await;
    assert_eq!(t.trigger.facts["person"], json!("u_bob"), "{t:#?}");
}

#[tokio::test]
async fn a_wait_whose_answerers_group_lost_its_last_member_ends_nobody() {
    let w = world().await;
    w.lamp_routine().await;
    let flat = w.ask("u_amy", "GET", "/people/u_bob", None).await.json["groups"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let gardeners = w
        .ok(
            "u_amy",
            "POST",
            "/people/groups",
            json!({ "name": "Gardeners", "rights": { "home": "none" }, "role": "resident" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for u in ["u_bob", "u_cleo"] {
        w.ok(
            "u_amy",
            "PATCH",
            &format!("/people/{u}"),
            json!({ "groups": [flat, gardeners] }),
        )
        .await;
    }
    w.saved("u_amy", asking(Some(json!([gardeners])), false)).await;
    w.run("rule", "lights").await;
    w.home_messages(&w.fam, 1).await;
    assert!(w.traces("rule", "lights")[0].ended.is_none(), "it waits");
    // Both leave the group; Family's people stay as they are.
    for u in ["u_bob", "u_cleo"] {
        w.ok(
            "u_amy",
            "PATCH",
            &format!("/people/{u}"),
            json!({ "groups": [flat] }),
        )
        .await;
    }
    assert_eq!(w.message_people().await, ["u_amy", "u_bob", "u_cleo"]);
    let t = w.ended("rule", "lights").await;
    let s = step_text(&t, "ask");
    assert!(s.contains("\"nobody\""), "{t:#?}");
}

#[tokio::test]
async fn a_question_nobody_may_answer_is_written_with_its_answers_settled() {
    let w = world().await;
    w.lamp_routine().await;
    // Guests may answer, and no guest is in Family: the wait ends nobody.
    w.saved("u_amy", asking(Some(json!(["g_guests"])), false)).await;
    w.run("rule", "lights").await;
    let t = w.ended("rule", "lights").await;
    assert!(step_text(&t, "ask").contains("\"nobody\""), "{t:#?}");
    let msg = w.home_messages(&w.fam, 1).await[0].clone();
    // Written so at once: the answer's button never offered, the routine's
    // working on.
    assert_eq!(msg["no_longer_asked"], json!(true), "{msg}");
    assert_eq!(
        msg["buttons"],
        json!([{ "id": "routine.lamp_on", "label": "Lamp", "routine": true }]),
        "{msg}"
    );
    assert_eq!(msg["rev"], msg["place"], "no change of it followed: {msg}");
    let id = msg["id"].as_str().unwrap();
    let r = w.press("u_bob", &w.fam, id, "on").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
}

#[tokio::test]
async fn a_press_whose_step_no_longer_waits_settles_its_buttons_as_no_longer_asked() {
    let w = world().await;
    w.lamp_routine().await;
    // A question whose run did not survive a restart: the engine has none
    // with its key. Nothing looked for it at start.
    let d = super::write::HomeDraft {
        key: homesm_rules::MessageKey {
            run: "op_run_gone".into(),
            step: "ask".into(),
            pass: 1,
        },
        conversation: "home".into(),
        parts: json!([{ "kind": "text", "text": "Lights?" }]),
        mention: None,
        reply_to: None,
        still: None,
        buttons: vec![
            homesm_rules::NotifyAction {
                id: "on".into(),
                label: "On".into(),
                link: None,
            },
            homesm_rules::NotifyAction {
                id: "routine.lamp_on".into(),
                label: "Lamp".into(),
                link: None,
            },
        ],
        wait_until: Some(homesm_base::time::now_ms() + 3_600_000),
        quiet: true,
        source: None,
        store_by: homesm_base::time::now_ms() + 8_000,
        saver: Some("u_amy".into()),
    };
    let id = match super::write::submit_home(w.core(), "p_home", d).await.unwrap() {
        super::write::HomeStored::Stored { row, .. } => row.id,
        super::write::HomeStored::Nobody => panic!("nobody"),
    };
    let before = w.message("u_amy", &w.fam, &id).await;
    assert_eq!(before["buttons"].as_array().unwrap().len(), 2);
    // Its step no longer waits: refused as a conflict, and the buttons are
    // settled then and there, with their own number.
    let r = w.press("u_bob", &w.fam, &id, "on").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    let now = &r.json["error"]["current"];
    assert_eq!(now["no_longer_asked"], json!(true), "{}", r.json);
    assert_eq!(now["rev"], json!(before["rev"].as_i64().unwrap() + 1));
    assert!(now.get("answers").is_none(), "no answer is stored");
    assert_eq!(
        now["buttons"],
        json!([{ "id": "routine.lamp_on", "label": "Lamp", "routine": true }])
    );
    // So everyone reads it.
    let m = w.message("u_cleo", &w.fam, &id).await;
    assert_eq!(
        (m["no_longer_asked"].clone(), m["rev"].clone()),
        (json!(true), now["rev"].clone())
    );
    // Its answer pressed again: its buttons work no more, nothing changes.
    let r = w.press("u_cleo", &w.fam, &id, "on").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    assert_eq!(w.message("u_amy", &w.fam, &id).await["rev"], now["rev"]);
    // The routine's button works on, as on a message nothing waits for.
    let r = w.press("u_bob", &w.fam, &id, "routine.lamp_on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    w.ended("routine", "lamp_on").await;
}

/// An AI assistant's connection drafting for `person`.
fn assistant(person: &str) -> crate::mcp::Caller {
    crate::mcp::Caller {
        conn: "t_assistant".into(),
        conn_name: "Assistant".into(),
        person: person.into(),
        person_name: person.into(),
        level: Right::Control,
        rights: Rights::administrator(),
        read_all: false,
        peer: None,
        building: false,
        home: "p_home".into(),
        away: false,
    }
}

/// A routine that writes into `cv`.
fn writes(id: &str, cv: &str) -> Json {
    json!({ "format": 1, "type": "routine", "id": id, "name": id,
        "steps": [{ "id": "w", "do": "send_message", "to": cv, "text": [{ "text": "Hello." }] }] })
}

impl World {
    async fn automations(&self, cv: &str) -> Json {
        self.ask("u_amy", "GET", &format!("/chat/conversations/{cv}"), None)
            .await
            .json["automations"]
            .clone()
    }
}

#[tokio::test]
async fn a_draft_is_checked_for_its_person_and_left_out_of_who_reads_this_and_rule_health() {
    let w = world().await;
    let core = w.core();
    // Cleo is not in the second conversation.
    let trip = w.group("u_amy", &["u_bob", "u_cleo"], "Trip").await;
    let two = w.group("u_amy", &["u_bob"], "Two").await;
    let e = crate::drafts::put(
        core,
        &assistant("u_cleo"),
        writes("hello_two", &two),
        Some("Say hello"),
        None,
    )
    .await
    .unwrap_err();
    let p = e.problems.as_deref().cloned().unwrap_or_default();
    assert_eq!(
        (p[0]["code"].clone(), p[0]["at"].clone()),
        (json!("not_member"), json!("/steps/0/to")),
        "{p}"
    );
    // A draft of Amy's rule in the trip: not among who reads it.
    let mut rule = in_trip("amy_draft", &trip);
    crate::drafts::put(core, &assistant("u_amy"), rule.clone(), Some("Answer"), None)
        .await
        .unwrap();
    assert_eq!(w.automations(&trip).await["count"], json!(0));
    // Cleo approves it by switching it on: it stays Amy's, and counts.
    rule["enabled"] = json!(true);
    w.saved("u_cleo", rule).await;
    let saver = lock(&core.auto)
        .changed
        .get(&(
            "p_home".to_owned(),
            homesm_rules::DocKind::Rule,
            "amy_draft".to_owned(),
        ))
        .and_then(|(_, by)| by.clone());
    assert_eq!(saver.as_deref(), Some("u_amy"), "the drafter's document");
    assert_eq!(w.automations(&trip).await["count"], json!(1));
    // Cleo's own routine and a draft for her in the trip; she leaves it.
    w.saved("u_cleo", writes("cleo_own", &trip)).await;
    crate::drafts::put(
        core,
        &assistant("u_cleo"),
        writes("cleo_draft", &trip),
        Some("Hello"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        w.automations(&trip).await["count"],
        json!(2),
        "a draft is not counted"
    );
    w.ok(
        "u_cleo",
        "POST",
        &format!("/chat/conversations/{trip}/leave"),
        json!({}),
    )
    .await;
    let mut own = Vec::new();
    for _ in 0..100 {
        own = w.health("cleo_own").await;
        if own.contains(&"not_member".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(own.contains(&"not_member".to_owned()), "{own:?}");
    assert!(!w.health("cleo_draft").await.contains(&"not_member".to_owned()));
}

#[tokio::test]
async fn a_reply_in_words_a_step_took_is_hidden_from_a_reader_who_is_not_in_its_conversation() {
    let w = world().await;
    // Bob is not in the trip; the rule asks there and takes a reply.
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "ask_trip", "name": "Ask", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "ask", "do": "send_message", "to": trip, "text": [{ "text": "When?" }],
                       "wait": "PT1H", "reply_into": "words" }] }),
    )
    .await;
    w.run("rule", "ask_trip").await;
    let msg = w.home_messages(&trip, 1).await[0].clone();
    let id = msg["id"].as_str().unwrap();
    let r = w
        .ask(
            "u_cleo",
            "POST",
            &format!("/chat/conversations/{trip}/messages"),
            Some(json!({ "client_id": key(), "reply_to": id,
                "parts": [{ "kind": "text", "text": format!("tomorrow {SECRET}") }] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    w.ended("rule", "ask_trip").await;
    let note = |t: &Json| {
        t["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == json!("ask"))
            .and_then(|s| s["note"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    // A member reads who replied; the step's note also names its message.
    let n = note(&traces_as(&w, "u_cleo", "ask_trip").await[0]);
    assert!(n.contains("replied by u_cleo"), "{n}");
    // Bob, no member, reads nothing of the reply, nor does an AI connection.
    let n = note(&traces_as(&w, "u_bob", "ask_trip").await[0]);
    assert_eq!(n, "{\"hidden\":true}");
    let mcp = crate::automation::traces_of(w.core(), "p_home", "rule", "ask_trip", None).unwrap();
    assert_eq!(note(&mcp[0]), "{\"hidden\":true}");
}

#[tokio::test]
async fn a_hidden_message_leaves_no_count_of_its_words_nor_its_conversation_in_later_steps() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "keep", "name": "Keep", "enabled": true,
            "variables": [{ "name": "x", "type": "text" }],
            "when": [{ "id": "said", "kind": "message", "in": trip }],
            "then": [{ "id": "x", "do": "set", "variable": "x", "value": { "trigger": "text" } },
                     { "id": "back", "do": "send_message", "to": "reply", "text": [{ "text": "Heard." }] }] }),
    )
    .await;
    w.say("u_cleo", &trip, &format!("buy milk {SECRET}")).await;
    w.ended("rule", "keep").await;
    let note = |t: &Json, id: &str| {
        t["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == json!(id))
            .and_then(|s| s["note"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    // A member reads the count and where the reply went.
    let t = &traces_as(&w, "u_cleo", "keep").await[0];
    assert!(note(t, "x").contains("‹message, "), "{t}");
    assert!(note(t, "back").contains("Trip"), "{t}");
    // Bob, no member, reads neither.
    let t = &traces_as(&w, "u_bob", "keep").await[0];
    for id in ["x", "back"] {
        assert_eq!(note(t, id), "{\"hidden\":true}", "{id}: {t}");
    }
    let all = t.to_string();
    assert!(!all.contains("Trip") && !all.contains("‹message"), "{all}");
}

#[tokio::test]
async fn an_administrator_outside_the_conversation_reads_a_trace_without_its_message() {
    let w = world().await;
    // Cleo, who may configure, runs a conversation with Bob; Amy, the
    // administrator, is not in it.
    let ours = w.group("u_cleo", &["u_bob"], "Ours").await;
    w.saved(
        "u_cleo",
        json!({ "format": 1, "type": "rule", "id": "ours", "name": "Ours", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": ours }],
            "then": [{ "id": "back", "do": "send_message", "to": ours, "text": [{ "text": "Heard." }] }] }),
    )
    .await;
    w.say("u_bob", &ours, &format!("buy milk {SECRET}")).await;
    w.ended("rule", "ours").await;
    let t = &traces_as(&w, "u_cleo", "ours").await[0];
    assert_eq!(t["trigger"]["facts"]["person"], json!("u_bob"), "{t}");
    let t = &traces_as(&w, "u_amy", "ours").await[0];
    let f = t["trigger"]["facts"].as_object().unwrap();
    assert_eq!(f.get("hidden"), Some(&json!(true)), "{t}");
    assert!(
        f.get("person").is_none() && f.get("conversation").is_none(),
        "{t}"
    );
}

#[tokio::test]
async fn a_steps_message_in_a_conversation_the_reader_is_not_in_shows_neither_its_name_nor_who_answered() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "ask_on", "name": "Ask", "enabled": true,
            "variables": [{ "name": "a", "type": "text" }],
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "ask", "do": "send_message", "to": trip, "text": [{ "text": "On?" }],
                       "actions": [{ "label": "On", "answer": "on" }], "wait": "PT1H", "answer_into": "a" }] }),
    )
    .await;
    w.run("rule", "ask_on").await;
    let msg = w.home_messages(&trip, 1).await[0].clone();
    let r = w.press("u_cleo", &trip, msg["id"].as_str().unwrap(), "on").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    w.ended("rule", "ask_on").await;
    let note = |t: &Json| {
        t["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == json!("ask"))
            .and_then(|s| s["note"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let n = note(&traces_as(&w, "u_cleo", "ask_on").await[0]);
    assert!(n.contains("Trip") && n.contains("by u_cleo"), "{n}");
    let t = &traces_as(&w, "u_bob", "ask_on").await[0];
    assert_eq!(note(t), "{\"hidden\":true}", "{t}");
    assert!(!t.to_string().contains("u_cleo"), "{t}");
}

/// A step of a trace as the API answers it.
fn api_step<'a>(t: &'a Json, id: &str) -> &'a Json {
    t["steps"]
        .as_array()
        .and_then(|l| l.iter().find(|s| s["id"] == json!(id)))
        .unwrap_or_else(|| panic!("no step {id} in {t}"))
}

#[tokio::test]
async fn a_hidden_message_leaves_whether_the_condition_held_and_which_branch_ran_and_nothing_more() {
    let w = world().await;
    // Bob is not in the trip; the condition and a branch read the words.
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    let words = |t: &str| json!({ "op": "contains", "args": [{ "trigger": "text" }, { "text": t }] });
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "which", "name": "Which", "enabled": true,
            "variables": [{ "name": "n", "type": "number" }],
            "when": [{ "id": "said", "kind": "message", "in": trip }],
            "if": words("milk"),
            "then": [{ "id": "pick", "do": "if", "branches": [
                { "when": words("bread"), "then": [{ "id": "one", "do": "set", "variable": "n", "value": { "number": 1 } }] },
                { "when": words(SECRET), "then": [{ "id": "two", "do": "set", "variable": "n", "value": { "number": 2 } }] }] }] }),
    )
    .await;
    w.say("u_cleo", &trip, &format!("buy milk {SECRET}")).await;
    w.ended("rule", "which").await;
    // A member reads what the condition read, as the placeholder.
    let t = &traces_as(&w, "u_cleo", "which").await[0];
    assert_eq!(t["condition"]["result"], json!(true), "{t}");
    assert!(
        t["condition"]["values"]
            .as_object()
            .is_some_and(|v| !v.is_empty()),
        "{t}"
    );
    assert_eq!(api_step(t, "pick")["result"], json!("branch_2"), "{t}");
    // Bob reads whether it held and which branch ran, the step's own note
    // that counts nothing, and nothing of the message.
    let t = &traces_as(&w, "u_bob", "which").await[0];
    assert_eq!(t["condition"]["result"], json!(true), "{t}");
    assert!(t["condition"].get("values").is_none(), "{t}");
    assert_eq!(api_step(t, "pick")["result"], json!("branch_2"), "{t}");
    let two = api_step(t, "two");
    assert_eq!(two["result"], json!("done"), "{t}");
    assert_ne!(two["note"], json!("{\"hidden\":true}"), "{t}");
    assert_eq!(t["result"], json!("finished"), "{t}");
    let all = t.to_string();
    assert!(
        !all.contains(SECRET) && !all.contains("‹message") && !all.contains(&trip),
        "{all}"
    );
}

#[tokio::test]
async fn a_reply_in_a_run_that_no_message_started_keeps_its_note_for_every_reader() {
    let w = world().await;
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "back", "name": "Back", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": trip }],
            "then": [{ "id": "w", "do": "send_message", "to": "reply", "text": [{ "text": "Heard." }] }] }),
    )
    .await;
    // Run now: no message started it, so the step wrote nowhere.
    w.run("rule", "back").await;
    w.ended("rule", "back").await;
    for who in ["u_cleo", "u_bob"] {
        let t = &traces_as(&w, who, "back").await[0];
        let s = api_step(t, "w");
        assert_eq!(
            (s["result"].clone(), s["note"].clone()),
            (json!("no_message"), json!("no message started this run")),
            "{who}: {t}"
        );
    }
}

#[tokio::test]
async fn a_steps_message_is_judged_by_the_conversation_its_step_recorded_whatever_its_to_became() {
    let w = world().await;
    // Bob is not in the trip; everyone is in Family.
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    let doc = |to: &str| {
        json!({ "format": 1, "type": "rule", "id": "tell", "name": "Tell", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "w", "do": "send_message", "to": to, "text": [{ "text": "Heard." }] }] })
    };
    w.saved("u_amy", doc(&trip)).await;
    w.run("rule", "tell").await;
    w.ended("rule", "tell").await;
    // The step recorded where it wrote: a member reads it.
    let t = &traces_as(&w, "u_cleo", "tell").await[0];
    let s = api_step(t, "w");
    assert_eq!(s["conversation"], json!(trip), "{t}");
    assert!(s["note"].as_str().unwrap().contains("Trip"), "{t}");
    // The rule now writes in Family, where Bob is: the trace of the run
    // that wrote in the trip still hides its note from him, and the
    // conversation it names.
    w.saved("u_amy", doc("home")).await;
    let t = &traces_as(&w, "u_bob", "tell").await[0];
    let s = api_step(t, "w");
    assert_eq!(s["note"], json!("{\"hidden\":true}"), "{t}");
    assert!(s.get("conversation").is_none(), "{t}");
    assert!(!t.to_string().contains(&trip), "{t}");
    let t = &traces_as(&w, "u_cleo", "tell").await[0];
    assert_eq!(api_step(t, "w")["conversation"], json!(trip), "{t}");
    // A run of it now writes in Family: Bob reads that one; turned back to
    // the trip, the rule leaves the Family run shown to him.
    w.run("rule", "tell").await;
    w.ended("rule", "tell").await;
    w.saved("u_amy", doc(&trip)).await;
    let t = &traces_as(&w, "u_bob", "tell").await[0];
    let s = api_step(t, "w");
    assert_eq!(s["conversation"], json!("home"), "{t}");
    assert!(s["note"].as_str().unwrap().starts_with("writing in "), "{t}");
}

#[tokio::test]
async fn a_steps_message_of_a_trace_that_recorded_none_is_hidden_from_every_reader() {
    // Traces written before steps recorded their conversation: the
    // document names the step a `send_message`, so nobody reads its note,
    // a member neither; one that wrote nowhere and a step of another kind
    // stay as they are.
    let w = world().await;
    let doc = json!({ "format": 1, "type": "rule", "id": "old", "name": "Old", "enabled": true,
        "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "w", "do": "send_message", "to": "home", "text": [{ "text": "Heard." }] },
                 { "id": "x", "do": "send_message", "to": "reply", "text": [{ "text": "Back." }] },
                 { "id": "n", "do": "set", "variable": "n", "value": { "number": 2 } }] });
    let trace = json!([{ "run": "op_run_x", "started": "2026-11-24T07:00:00Z", "result": "finished",
        "trigger": { "id": "seven", "facts": { "at": "2026-11-24T07:00:00Z" } },
        "steps": [
            { "id": "w", "started": "2026-11-24T07:00:00Z", "result": "sent", "note": "writing in Family; message m_1" },
            { "id": "x", "started": "2026-11-24T07:00:00Z", "result": "no_message", "note": "no message started this run" },
            { "id": "n", "started": "2026-11-24T07:00:00Z", "result": "done", "note": "n = 2" }
        ] }]);
    let m = lock(&w.core().model);
    // Amy and Bob are in Family: what hides the step from them is that it
    // recorded none, not where its document writes.
    assert!(super::rules::is_member(&m, "p_home", "home", "u_amy"));
    assert!(super::rules::is_member(&m, "p_home", "home", "u_bob"));
    let mut recorded = trace.clone();
    recorded[0]["steps"][0]["conversation"] = json!("home");
    super::rules::hide_traces(&m, "p_home", Some("u_amy"), Some(&doc), &mut recorded);
    assert_eq!(
        recorded[0]["steps"][0]["note"],
        json!("writing in Family; message m_1")
    );
    assert_eq!(recorded[0]["steps"][0]["conversation"], json!("home"));
    for reader in [Some("u_amy"), Some("u_bob"), None] {
        let mut t = trace.clone();
        super::rules::hide_traces(&m, "p_home", reader, Some(&doc), &mut t);
        let notes: Vec<Json> = t[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["note"].clone())
            .collect();
        assert_eq!(
            notes,
            [
                json!("{\"hidden\":true}"),
                json!("no message started this run"),
                json!("n = 2")
            ],
            "{reader:?}"
        );
    }
    // A step the document no longer has is not judged as one.
    let mut t = trace.clone();
    super::rules::hide_traces(&m, "p_home", Some("u_amy"), Some(&json!({})), &mut t);
    assert_eq!(t[0]["steps"][0]["note"], json!("writing in Family; message m_1"));
}

#[tokio::test]
async fn rule_health_gives_a_failed_steps_message_note_only_to_who_may_read_its_trace() {
    let w = world().await;
    // Bob is not in the trip; Cleo is.
    let trip = w.group("u_amy", &["u_cleo"], "Trip").await;
    w.saved(
        "u_amy",
        json!({ "format": 1, "type": "rule", "id": "tell", "name": "Tell", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [{ "id": "w", "do": "send_message", "to": trip, "text": [{ "text": "Heard." }],
                       "on_failure": "stop" }] }),
    )
    .await;
    // Amy leaves the trip: the step fails naming it, and the run ends in
    // an error.
    w.ok(
        "u_amy",
        "POST",
        &format!("/chat/conversations/{trip}/leave"),
        json!({}),
    )
    .await;
    w.run("rule", "tell").await;
    let t = w.ended("rule", "tell").await;
    assert_eq!(t.result, "error", "{t:#?}");
    assert!(step_text(&t, "w").contains("Trip"), "{t:#?}");
    async fn reason(core: &Arc<Core>, who: As<'_>) -> Json {
        let r = call(core, who, HERE, "GET", "/automation/health", None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["id"] == json!("tell"))
            .flat_map(|d| d["issues"].as_array().cloned().unwrap_or_default())
            .find(|i| i["code"] == json!("errors"))
            .unwrap_or_else(|| panic!("no errors in {}", r.json))["text"]
            .clone()
    }
    // Cleo, in the trip, reads why, as her trace says it.
    let cleo = session(w.core(), "u_cleo");
    let text = reason(w.core(), As::Cookie(&cleo)).await;
    assert!(text.as_str().is_some_and(|s| s.contains("Trip")), "{text}");
    // Bob, and a tool's token, read that it ended in an error, not why:
    // the trace hides that note from them.
    let bob = session(w.core(), "u_bob");
    let tool = crate::api::tests::token(w.core(), "u_amy", "tool", Rights::administrator());
    for who in [As::Cookie(&bob), As::Bearer(&tool)] {
        let text = reason(w.core(), who).await;
        assert!(text.is_null(), "{text}");
    }
}
