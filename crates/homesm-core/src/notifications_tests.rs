//! A rule's question to two people (docs/contracts/rules.md, "Then: steps",
//! "Notifications"): however its wait ends, the copy nobody answered closes;
//! after a start too; a notification no run waits for stays open for each.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_rules::DocKind;
use serde_json::{Value as Json, json};

use crate::api::tests::{Answer, As, Home, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

async fn req(c: &Arc<Core>, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(c, who);
    call(c, As::Cookie(&s), Some("127.0.0.1"), method, path, body, &[]).await
}

/// Two people who live here, and a routine.
async fn two() -> Home {
    let h = home().await;
    for who in ["amy", "ben"] {
        person(&h.core, who, Rights::administrator()).await;
    }
    save(
        &h.core,
        "routines",
        json!({ "format": 1, "type": "routine", "id": "quiet", "name": "Quiet",
        "steps": [{ "id": "w", "do": "delay", "for": { "duration": "PT1S" } }] }),
    )
    .await;
    h
}

async fn save(c: &Arc<Core>, kind: &str, doc: Json) {
    let r = req(c, "u_amy", "POST", &format!("/automation/{kind}"), Some(doc)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

/// The rule that asks both; it waits so long, or not at all.
fn asking(wait: Option<&str>) -> Json {
    let mut step = json!({ "id": "ask", "do": "notify", "to": ["u_amy", "u_ben"],
        "message": [{ "text": "The washing is done. Remind me later?" }],
        "actions": [{ "label": "Later", "answer": "later" }, { "label": "Quiet", "routine": "quiet" }] });
    if let Some(w) = wait {
        step["wait"] = json!(w);
        step["answer_into"] = json!("said");
    }
    json!({ "format": 1, "type": "rule", "id": "washing", "name": "Washing", "enabled": true,
        "variables": [{ "name": "said", "type": "text" }],
        "when": [{ "id": "t", "kind": "time", "at": "04:44" }], "then": [step] })
}

/// Runs the rule; the ids of Amy's and Ben's copies.
async fn asked(c: &Arc<Core>) -> (String, String) {
    let before = lock(&c.notifications).len();
    let r = req(
        c,
        "u_amy",
        "POST",
        "/automation/rules/washing/run",
        Some(json!({})),
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let of = |who: &str| {
        lock(&c.notifications)
            .iter()
            .skip(before)
            .find(|n| n.person == who)
            .map(|n| n.id.clone())
    };
    for _ in 0..250 {
        if let (Some(a), Some(b)) = (of("u_amy"), of("u_ben")) {
            return (a, b);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("nobody was asked");
}

async fn house(wait: Option<&str>) -> (Home, String, String) {
    let h = two().await;
    save(&h.core, "rules", asking(wait)).await;
    let (a, b) = asked(&h.core).await;
    assert_eq!(answered(&h.core, &a), None);
    assert_eq!(answered(&h.core, &b), None);
    (h, a, b)
}

fn answered(c: &Core, id: &str) -> Option<String> {
    lock(&c.notifications)
        .iter()
        .find(|n| n.id == id)
        .unwrap()
        .answered
        .clone()
}

/// What the store holds of it, once what was posted is written.
async fn kept(c: &Core, id: &str) -> Option<String> {
    let id = id.to_owned();
    c.db.call(move |dbs| {
        dbs.home
            .query_row("SELECT answered FROM notification WHERE id = ?1", [&id], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// Waits until the store holds it as answered so.
async fn written(c: &Core, id: &str, answer: &str) {
    for _ in 0..250 {
        if kept(c, id).await.as_deref() == Some(answer) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{id} was not written as {answer}");
}

async fn in_state(c: &Core, sql: &'static str) {
    c.db.call(move |d| d.state.execute_batch(sql).map_err(|e| e.to_string()))
        .await
        .unwrap();
}

async fn answer(c: &Arc<Core>, who: &str, id: &str, body: Json) {
    let r = req(c, who, "POST", &format!("/notifications/{id}/answer"), Some(body)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
}

fn waiting(c: &Core) -> bool {
    lock(&c.auto).engine("p_home").is_some_and(|e| {
        e.traces(DocKind::Rule, "washing")
            .iter()
            .any(|t| t.ended.is_none())
    })
}

#[tokio::test]
async fn one_answer_closes_the_question_for_the_other_too() {
    let (h, a, b) = house(Some("PT1H")).await;
    let c = &h.core;
    let mut sees = c.bus.subscribe();
    answer(c, "u_ben", &b, json!({ "action": "later" })).await;
    assert_eq!(answered(c, &a).as_deref(), Some("later"));
    assert_eq!(kept(c, &b).await.as_deref(), Some("later"));
    written(c, &a, "later").await;
    // Both are told, so that an open page takes the buttons away.
    let mut told = Vec::new();
    while let Ok(e) = sees.try_recv() {
        if let crate::events::Topic::Notification { person } = &e.topic {
            told.push(person.clone());
        }
    }
    told.sort();
    assert_eq!(told, ["u_amy", "u_ben"]);
    // The core's own marks of it are in no answer.
    let r = req(c, "u_amy", "GET", "/notifications", None).await;
    let text = r.json.to_string();
    assert!(
        !text.contains("rule_note") && !text.contains("rule_waits"),
        "{text}"
    );
    // Too late: nothing changes.
    answer(c, "u_amy", &a, json!({})).await;
    assert_eq!(answered(c, &a).as_deref(), Some("later"));
}

#[tokio::test]
async fn an_answer_through_a_channel_closes_it_for_the_other() {
    let (h, a, b) = house(Some("PT1H")).await;
    let c = &h.core;
    lock(&c.channels).set("u_amy", vec![("d_chat".into(), "main".into())]);
    let data = BTreeMap::from([
        ("reference".to_owned(), Data::Text(a.clone())),
        ("button".to_owned(), Data::Number(1.0)),
    ]);
    crate::messaging::on_event(c, "d_chat", "main", "messaging", "answered", &data);
    assert_eq!(answered(c, &a).as_deref(), Some("later"));
    assert_eq!(answered(c, &b).as_deref(), Some("later"));
    // No one waits for what a channel brought: both are written on their own.
    for id in [&a, &b] {
        written(c, id, "later").await;
    }
}

/// While the run that took an answer cannot be written, no copy of its
/// question is written as answered, whether it came from a page or a
/// channel: after a power cut both are asked again, and one answer settles
/// it.
#[tokio::test]
async fn a_question_is_written_closed_only_after_its_run() {
    for channel in [false, true] {
        let (h, a, b) = house(Some("PT1H")).await;
        let c = &h.core;
        in_state(
            c,
            "CREATE TRIGGER refuse BEFORE INSERT ON automation_state
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .await;
        if channel {
            lock(&c.channels).set("u_amy", vec![("d_chat".into(), "main".into())]);
            let data = BTreeMap::from([
                ("reference".to_owned(), Data::Text(a.clone())),
                ("button".to_owned(), Data::Number(1.0)),
            ]);
            crate::messaging::on_event(c, "d_chat", "main", "messaging", "answered", &data);
        } else {
            let r = req(
                c,
                "u_amy",
                "POST",
                &format!("/notifications/{a}/answer"),
                Some(json!({ "action": "later" })),
            )
            .await;
            assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.json);
        }
        // The home goes on: the run took it, and both screens say so.
        assert!(!waiting(c));
        assert_eq!(answered(c, &b).as_deref(), Some("later"));
        // More jobs of the writer than an answer takes, so that a write on
        // its way would be seen.
        for _ in 0..10 {
            assert_eq!(kept(c, &a).await, None, "channel: {channel}");
            assert_eq!(kept(c, &b).await, None, "channel: {channel}");
        }
        let c = reopen(&h).await;
        assert!(waiting(&c), "it waits again");
        assert_eq!(answered(&c, &a), None);
        assert_eq!(answered(&c, &b), None);
        in_state(&c, "DROP TRIGGER refuse;").await;
        answer(&c, "u_ben", &b, json!({ "action": "later" })).await;
        assert!(!waiting(&c));
        written(&c, &a, "later").await;
        written(&c, &b, "later").await;
    }
}

#[tokio::test]
async fn dismissed_or_a_routines_button_ends_the_question_for_both() {
    let (h, a, b) = house(Some("PT1H")).await;
    let c = &h.core;
    answer(c, "u_amy", &a, json!({})).await;
    assert_eq!(answered(c, &b).as_deref(), Some("dismissed"));
    let (a, b) = asked(c).await;
    answer(c, "u_amy", &a, json!({ "action": "routine.quiet" })).await;
    assert_eq!(answered(c, &a).as_deref(), Some("routine.quiet"));
    assert_eq!(answered(c, &b).as_deref(), Some("routine.quiet"));
}

#[tokio::test]
async fn a_question_out_of_time_closes_for_both() {
    let (h, a, b) = house(Some("PT1S")).await;
    let c = &h.core;
    for _ in 0..250 {
        // The engine's tick, which a test drives.
        crate::automation::tick(c);
        if answered(c, &a).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(answered(c, &a).as_deref(), Some("dismissed"));
    assert_eq!(answered(c, &b).as_deref(), Some("dismissed"));
}

#[tokio::test]
async fn a_run_stopped_and_a_rule_changed_or_removed_close_its_question() {
    let (h, a, b) = house(Some("PT1H")).await;
    let c = &h.core;
    let both = |a: &str, b: &str, how: &str| {
        assert!(!waiting(c), "{how}");
        assert_eq!(answered(c, a).as_deref(), Some("dismissed"), "{how}");
        assert_eq!(answered(c, b).as_deref(), Some("dismissed"), "{how}");
    };
    let r = req(
        c,
        "u_amy",
        "POST",
        "/automation/rules/washing/stop",
        Some(json!({})),
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    both(&a, &b, "stopped");
    let (a, b) = asked(c).await;
    let mut doc = asking(Some("PT2H"));
    doc["name"] = json!("The washing");
    let r = req(c, "u_amy", "PUT", "/automation/rules/washing", Some(doc)).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    both(&a, &b, "changed");
    let (a, b) = asked(c).await;
    let r = req(c, "u_amy", "DELETE", "/automation/rules/washing", None).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    both(&a, &b, "removed");
}

#[tokio::test]
async fn one_that_no_run_waits_for_stays_open_for_each() {
    let (h, a, b) = house(None).await;
    let c = &h.core;
    assert!(!waiting(c));
    answer(c, "u_amy", &a, json!({ "action": "routine.quiet" })).await;
    assert_eq!(answered(c, &b), None);
    let r = req(
        c,
        "u_amy",
        "POST",
        "/automation/rules/washing/stop",
        Some(json!({})),
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    assert_eq!(answered(c, &b), None);
    // After a start too.
    let c = reopen(&h).await;
    assert_eq!(answered(&c, &b), None);
    answer(&c, "u_ben", &b, json!({ "action": "routine.quiet" })).await;
    assert_eq!(answered(&c, &b).as_deref(), Some("routine.quiet"));
}

#[tokio::test]
async fn after_a_start_a_question_waits_on_or_closes_when_its_wait_is_gone() {
    let (h, a, b) = house(Some("PT1H")).await;
    // The run was kept as it began to wait: one answer still closes both.
    let c = reopen(&h).await;
    assert!(waiting(&c));
    assert_eq!(answered(&c, &a), None);
    answer(&c, "u_amy", &a, json!({ "action": "later" })).await;
    assert_eq!(answered(&c, &b).as_deref(), Some("later"));
    // Its rule changed on the disk while the program was stopped.
    let (a, b) = asked(&c).await;
    c.db.call(|dbs| {
        dbs.home
            .execute(
                "UPDATE automation SET document = replace(document, 'Remind me later?', 'Shall I?') WHERE id = 'washing'",
                [],
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let c = reopen(&h).await;
    assert!(!waiting(&c));
    assert_eq!(answered(&c, &a).as_deref(), Some("dismissed"));
    assert_eq!(answered(&c, &b).as_deref(), Some("dismissed"));
    assert_eq!(kept(&c, &b).await.as_deref(), Some("dismissed"));
}

/// Another core on the same data, as after a power cut.
async fn reopen(h: &Home) -> Arc<Core> {
    h.core.db.call(|_| Ok(())).await.unwrap();
    Core::open(crate::core::Config {
        data_dir: h.dir.clone(),
        runtime_dir: h.dir.join("run2"),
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
