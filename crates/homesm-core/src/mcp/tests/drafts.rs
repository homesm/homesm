//! Drafting rules, routines and scenes through MCP: the format, a draft
//! with problems and one that passes, changing and withdrawing, the rights
//! and limits, and that a draft never switches itself on.

use homesm_rules::DocKind;

use super::*;

fn rule(id: &str, switch: &str) -> Json {
    json!({
        "format": 1, "type": "rule", "id": id, "name": "Kitchen light at seven", "enabled": true,
        "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "on", "do": "command", "target": { "device": switch, "part": "main" }, "capability": "onoff", "command": "turn_on" }],
    })
}

fn routine(id: &str, switch: &str) -> Json {
    json!({
        "format": 1, "type": "routine", "id": id, "name": "Kitchen on",
        "steps": [{ "id": "on", "do": "command", "target": { "device": switch, "part": "main" }, "capability": "onoff", "command": "turn_on" }],
    })
}

fn draft_rows(core: &Arc<Core>) -> i64 {
    let dir = core.cfg.data_dir.clone();
    let conn = rusqlite::Connection::open(dir.join("home.db")).unwrap();
    conn.query_row("SELECT count(*) FROM automation_draft", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn the_guide_examples_have_the_rule_format() {
    let mut found = 0;
    for block in drafting::GUIDE.split("```json").skip(1) {
        let src = block.split("```").next().unwrap();
        let doc: Json = serde_json::from_str(src).unwrap();
        homesm_rules::doc::parse(&doc).unwrap();
        found += 1;
    }
    assert!(found >= 1);
}

#[tokio::test]
async fn the_format_names_the_home() {
    let h = home().await;
    let (_, see) = connect(&h.core, "u_amy", Right::See).await;
    // Reading the format is offered to a connection that only reads, too.
    let r = tool(&h.core, &see, "read_rule_format", json!({})).await;
    assert_eq!(r["isError"], false, "{r}");
    let t = text(&r);
    assert!(t.starts_with("# Writing rules, routines and scenes"), "{t}");
    assert!(t.contains("Kitchen [p_kitchen], room"), "{t}");
    assert!(t.contains(&format!("Kitchen light [{}]", h.switch)), "{t}");
    assert!(t.contains("part main (lock, protected): lock"), "{t}");
    assert!(t.contains("Lights off [lights_off]"), "{t}");
    assert!(
        t.contains("- onoff: Values on (boolean). Commands turn_on(), turn_off(), toggle()."),
        "{t}"
    );
    assert!(t.contains("temperature: celsius, fahrenheit"), "{t}");
    assert!(t.contains("Amy [u_amy], Bo [u_bo], Cy [u_cy]"), "{t}");
    let s = &r["structuredContent"];
    assert_eq!(s["format"], 1);
    assert_eq!(s["guide"], drafting::GUIDE);
    assert!(s["capabilities"]["onoff"]["commands"].as_array().unwrap().len() >= 2);
    assert!(s["home"]["devices_total"].as_u64().unwrap() >= 3);
    assert_eq!(s["home"]["location"], false);
    // A connection of someone who is not an administrator names only its person.
    let (_, bo) = connect(&h.core, "u_bo", Right::Control).await;
    let r = tool(&h.core, &bo, "read_rule_format", json!({})).await;
    assert_eq!(
        r["structuredContent"]["home"]["people"],
        json!([{ "id": "u_bo", "name": "Bo" }])
    );
}

#[tokio::test]
async fn a_draft_with_problems_is_answered_in_plain_words() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    let mut doc = rule("kitchen_at_seven", "d_nowhere");
    doc["then"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "boom", "do": "command", "target": { "device": h.switch, "part": "main" }, "capability": "onoff", "command": "explode" }));
    let r = tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": doc, "why": "The kitchen light at seven" }),
    )
    .await;
    assert_eq!(r["isError"], true, "{r}");
    let t = text(&r);
    assert!(t.starts_with("Not stored: the rule has 2 problems."), "{t}");
    assert!(t.contains("- at /then/0/target"), "{t}");
    assert!(
        t.contains("there is no device d_nowhere (it names something this home does not have)"),
        "{t}"
    );
    assert!(
        t.contains("onoff has no command explode (the target has no such command)"),
        "{t}"
    );
    let e = &r["structuredContent"]["error"];
    assert_eq!(e["code"], "invalid");
    assert_eq!(e["problems"].as_array().unwrap().len(), 2);
    assert!(crate::automation::entry_of(&h.core, "p_home", "rule", "kitchen_at_seven").is_none());
    assert_eq!(draft_rows(&h.core), 0);
    // A document of the wrong shape: every shape problem at its place.
    let r = tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": { "format": 1, "type": "rule", "id": "x", "name": "X", "when": [], "then": [] }, "why": "x" }),
    )
    .await;
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("(the document's shape is wrong)"), "{r}");
    // Not a rule, routine or scene.
    let r = tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": { "format": 1, "type": "recipe", "id": "x", "name": "X" }, "why": "x" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["field"], "/document/type", "{r}");
}

/// A webhook's id is its secret: whoever may not change automations reads
/// `hidden` in its place, over the API, on the event connection and through
/// an assistant, and a draft copied from what was read so is refused, not
/// stored with an id everyone knows. An assistant reads its own draft whole.
#[tokio::test]
async fn a_webhooks_id_is_read_only_by_who_may_change_automations() {
    use crate::api::tests::{As, call, events, next_json, session};
    use futures_util::SinkExt;
    const SECRET: &str = "w_the_garage_bell_4711";
    let h = home().await;
    let c = &h.core;
    let mut doc = rule("bell", &h.switch);
    doc["when"] = json!([{ "id": "rings", "kind": "webhook", "webhook": SECRET }]);
    doc["then"].as_array_mut().unwrap().insert(
        0,
        json!({ "id": "again", "do": "wait_for", "trigger": { "id": "twice", "kind": "webhook", "webhook": SECRET }, "timeout": "PT10S" }),
    );
    let (amy, bo) = (session(c, "u_amy"), session(c, "u_bo"));
    let r = call(
        c,
        As::Cookie(&amy),
        None,
        "POST",
        "/automation/rules",
        Some(doc.clone()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let holds = |j: &Json| {
        (
            j.to_string().contains(SECRET),
            j.to_string().contains("\"hidden\""),
        )
    };
    for (who, seen) in [(&amy, (true, false)), (&bo, (false, true))] {
        for path in ["/automation/rules", "/automation/rules/bell"] {
            let r = call(c, As::Cookie(who), None, "GET", path, None, &[]).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            assert_eq!(holds(&r.json), seen, "{path}: {}", r.json);
        }
        let mut ws = events(c, who).await;
        let ask = json!({ "op": "sub", "topics": ["rules"] });
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            ask.to_string().into(),
        ))
        .await
        .unwrap();
        let told = loop {
            let j = next_json(&mut ws).await;
            if j.to_string().contains("bell") {
                break j;
            }
        };
        assert_eq!(holds(&told), seen, "{told}");
    }

    // An administrator's assistant changes no automation either.
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    let read = json!({ "type": "rule", "id": "bell" });
    let r = tool(c, &token, "read_automation", read).await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(holds(&r), (false, true), "{r}");
    // What it read, copied into a draft, names no webhook.
    let mut copy = r["structuredContent"]["document"].clone();
    copy["id"] = json!("bell_too");
    let draft = |doc: &Json| json!({ "document": doc, "why": "The bell again" });
    let r = tool(c, &token, "draft_automation", draft(&copy)).await;
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("- at /when/0/webhook"), "{r}");
    assert_eq!(draft_rows(c), 0, "nothing is stored");
    // With an id of its own it is a draft, which it reads whole.
    let own = "w_made_by_the_assistant";
    copy["when"][0]["webhook"] = json!(own);
    copy["then"].as_array_mut().unwrap().remove(0);
    let r = tool(c, &token, "draft_automation", draft(&copy)).await;
    assert_eq!(r["isError"], false, "{r}");
    let read = json!({ "type": "rule", "id": "bell_too" });
    let r = tool(c, &token, "read_automation", read.clone()).await;
    assert_eq!(r["structuredContent"]["document"]["when"][0]["webhook"], own);
    // Another connection does not.
    let (_, other) = connect(c, "u_bo", Right::Control).await;
    let r = tool(c, &other, "read_automation", read).await;
    assert_eq!(
        r["structuredContent"]["document"]["when"][0]["webhook"],
        crate::automation::HIDDEN_WEBHOOK
    );
}

#[tokio::test]
async fn a_valid_draft_is_stored_switched_off_and_marked() {
    let h = home().await;
    let (conn, token) = connect(&h.core, "u_amy", Right::Control).await;
    let r = tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": rule("kitchen_at_seven", &h.switch), "why": "  Turns the kitchen light on\nat seven, as you asked " }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    let t = text(&r);
    assert!(
        t.starts_with(
            "Stored the rule “Kitchen light at seven” [kitchen_at_seven] as a draft, switched off."
        ),
        "{t}"
    );
    let e = crate::automation::entry_of(&h.core, "p_home", "rule", "kitchen_at_seven").unwrap();
    assert_eq!(e["document"]["enabled"], false, "{e}");
    let d = &e["state"]["draft"];
    assert_eq!(d["connection"], conn.as_str());
    assert_eq!(d["assistant"], "Claude on the laptop");
    assert_eq!(d["person"], "u_amy");
    assert_eq!(d["why"], "Turns the kitchen light on at seven, as you asked");
    assert_eq!(r["structuredContent"]["draft"], *d);
    assert_eq!(draft_rows(&h.core), 1);
    // The automation list says it is a draft; the drafts list names it.
    let r = tool(&h.core, &token, "list_automations", json!({ "type": "rule" })).await;
    assert!(
        text(&r).contains("a draft of the AI assistant “Claude on the laptop”"),
        "{r}"
    );
    let r = tool(&h.core, &token, "list_drafts", json!({})).await;
    let list = r["structuredContent"]["drafts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{r}");
    assert_eq!(list[0]["id"], "kitchen_at_seven");
    assert!(
        text(&r).contains("- rule “Kitchen light at seven” [kitchen_at_seven], drafted "),
        "{r}"
    );
    // Another connection has none, and cannot change this one.
    let (_, other) = connect(&h.core, "u_amy", Right::Control).await;
    let r = tool(&h.core, &other, "list_drafts", json!({})).await;
    assert_eq!(r["structuredContent"]["drafts"], json!([]));
    let r = tool(
        &h.core,
        &other,
        "withdraw_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    // A draft and its record survive a restart of the core.
    let dir = h.dir.clone();
    let again = Core::open(Config {
        data_dir: dir.clone(),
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
    .unwrap();
    let e = crate::automation::entry_of(&again, "p_home", "rule", "kitchen_at_seven").unwrap();
    assert_eq!(
        e["state"]["draft"]["why"],
        "Turns the kitchen light on at seven, as you asked"
    );
}

#[tokio::test]
async fn a_draft_is_changed_and_withdrawn() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": rule("kitchen_at_seven", &h.switch), "why": "At seven" }),
    )
    .await;
    // A change that fails the check leaves the draft as it was.
    let mut bad = rule("kitchen_at_seven", &h.switch);
    bad["then"][0]["command"] = json!("explode");
    let r = tool(
        &h.core,
        &token,
        "change_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven", "document": bad }),
    )
    .await;
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("call change_draft again"), "{r}");
    let e = crate::automation::entry_of(&h.core, "p_home", "rule", "kitchen_at_seven").unwrap();
    assert_eq!(e["document"]["then"][0]["command"], "turn_on");
    // A good change, without its id and with enabled true: kept off, why kept.
    let mut good = rule("kitchen_at_seven", &h.switch);
    good["name"] = json!("Kitchen light at seven, off at eight");
    good.as_object_mut().unwrap().remove("id");
    good["then"].as_array_mut().unwrap().extend([
        json!({ "id": "wait", "do": "delay", "for": { "duration": "PT1H" } }),
        json!({ "id": "off", "do": "command", "target": { "device": h.switch, "part": "main" }, "capability": "onoff", "command": "turn_off" }),
    ]);
    let r = tool(
        &h.core,
        &token,
        "change_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven", "document": good }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(
        text(&r).starts_with("Changed the draft rule “Kitchen light at seven, off at eight” [kitchen_at_seven]; it stays switched off."),
        "{r}"
    );
    let e = crate::automation::entry_of(&h.core, "p_home", "rule", "kitchen_at_seven").unwrap();
    assert_eq!(e["document"]["enabled"], false);
    assert_eq!(e["document"]["then"].as_array().unwrap().len(), 3);
    assert_eq!(e["state"]["draft"]["why"], "At seven");
    // Its id and type stay.
    let r = tool(
        &h.core,
        &token,
        "change_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven", "document": rule("elsewhere", &h.switch) }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["field"], "/document/id", "{r}");
    let r = tool(
        &h.core,
        &token,
        "change_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven", "document": routine("kitchen_at_seven", &h.switch) }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["field"], "/document/type", "{r}");
    // Withdrawn: gone from the engine, the database and the list.
    let r = tool(
        &h.core,
        &token,
        "withdraw_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven" }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(
        text(&r).starts_with("Withdrew the draft rule “Kitchen light at seven, off at eight”"),
        "{r}"
    );
    assert!(crate::automation::entry_of(&h.core, "p_home", "rule", "kitchen_at_seven").is_none());
    assert_eq!(draft_rows(&h.core), 0);
    let r = tool(&h.core, &token, "list_drafts", json!({})).await;
    assert_eq!(r["structuredContent"]["drafts"], json!([]));
    let r = tool(
        &h.core,
        &token,
        "withdraw_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found", "{r}");
    // A drafted routine that a drafted rule uses is withdrawn after the rule.
    tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": routine("kitchen_on", &h.switch), "why": "Kitchen on" }),
    )
    .await;
    let mut uses = rule("kitchen_at_seven", &h.switch);
    uses["then"] = json!([{ "id": "run", "do": "run_routine", "routine": "kitchen_on" }]);
    let r = tool(
        &h.core,
        &token,
        "draft_automation",
        json!({ "document": uses, "why": "At seven" }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    let r = tool(
        &h.core,
        &token,
        "withdraw_draft",
        json!({ "type": "routine", "id": "kitchen_on" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "conflict", "{r}");
    assert!(text(&r).contains("rules/kitchen_at_seven uses it"), "{r}");
}

#[tokio::test]
async fn drafting_needs_control_and_the_right_to_change_automations() {
    let h = home().await;
    let c = &h.core;
    let args = json!({ "document": rule("kitchen_at_seven", &h.switch), "why": "At seven" });
    // A connection that only reads is not offered the drafting tools.
    let (_, see) = connect(c, "u_amy", Right::See).await;
    let (_, j) = modern_call(c, &see, "tools/list", json!({}), false).await;
    let names: Vec<&str> = j["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"read_rule_format") && !names.contains(&"draft_automation"));
    let r = tool(c, &see, "draft_automation", args.clone()).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    assert!(text(&r).contains("may only read"), "{r}");
    // Bo controls the kitchen but may not change automations.
    let (_, bo) = connect(c, "u_bo", Right::Control).await;
    let r = tool(c, &bo, "draft_automation", args.clone()).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    assert!(
        text(&r).contains("needs the right to change automations, which Bo does not have"),
        "{r}"
    );
    assert!(crate::automation::entry_of(c, "p_home", "rule", "kitchen_at_seven").is_none());
    // Narrowing the person's rights takes effect at the next call.
    let (_, amy) = connect(c, "u_amy", Right::Control).await;
    lock(&c.model).people.get_mut("u_amy").unwrap().rights.home = Right::Control;
    let r = tool(c, &amy, "draft_automation", args.clone()).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    lock(&c.model).people.get_mut("u_amy").unwrap().rights.home = Right::Administer;
    let r = tool(c, &amy, "draft_automation", args).await;
    assert_eq!(r["isError"], false, "{r}");
}

#[tokio::test]
async fn the_limits_of_drafting() {
    let h = home().await;
    let c = &h.core;
    let (conn, token) = connect(c, "u_amy", Right::Control).await;
    // A document over 32 KiB.
    let mut big = rule("big", &h.switch);
    big["description"] = json!("x".repeat(40_000));
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": big, "why": "Big" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["field"], "/document", "{r}");
    assert!(text(&r).contains("at most 32 KiB"), "{r}");
    // The line on why.
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": rule("a", &h.switch), "why": "y".repeat(201) }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["field"], "/why", "{r}");
    // An id that a document has, or that a document names.
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": routine("lights_off", &h.switch), "why": "Again" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "conflict", "{r}");
    assert!(
        text(&r).contains("there is already a routine “Lights off” with the id lights_off"),
        "{r}"
    );
    // 20 drafts per connection.
    let caller = caller(c, &headers(&token, &[])).unwrap();
    assert_eq!(caller.conn, conn);
    for i in 0..crate::drafts::MAX_PER_CONNECTION {
        crate::drafts::put(
            c,
            &caller,
            rule(&format!("r{i}"), &h.switch),
            Some("one of many"),
            None,
        )
        .await
        .unwrap();
    }
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": rule("one_more", &h.switch), "why": "One more" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "limit_reached", "{r}");
    assert!(text(&r).contains("20 drafts"), "{r}");
    // 10 drafting calls a minute.
    let now = 1_000 * MINUTE + 5_000;
    for _ in 0..DRAFTS_PER_MINUTE {
        assert_eq!(c.mcp.count_drafting("t_x", now), None);
    }
    assert_eq!(c.mcp.count_drafting("t_x", now), Some(55));
    assert_eq!(c.mcp.count_drafting("t_y", now), None);
    assert_eq!(c.mcp.count_drafting("t_x", now + MINUTE), None);
}

#[tokio::test]
async fn an_id_a_document_names_is_not_a_drafts() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    // A person's rule that runs a routine that is gone: it is broken, and a
    // draft with that id would make it work again.
    let mut evening = rule("evening", &h.switch);
    evening["then"] = json!([{ "id": "run", "do": "run_routine", "routine": "gone" }]);
    crate::automation::load_documents(
        c,
        vec![(
            "p_home".into(),
            "rule".into(),
            "evening".into(),
            evening.to_string(),
            0,
            Some("u_amy".into()),
        )],
    );
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": routine("gone", &h.switch), "why": "Back" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "conflict", "{r}");
    assert!(
        text(&r).contains("names a routine gone: choose another id"),
        "{r}"
    );
}

#[tokio::test]
async fn a_draft_never_switches_itself_on() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": routine("kitchen_on", &h.switch), "why": "Kitchen on" }),
    )
    .await;
    tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": rule("kitchen_at_seven", &h.switch), "why": "At seven" }),
    )
    .await;
    // A drafted rule is off whatever it said; a change cannot switch it on.
    let mut on = rule("kitchen_at_seven", &h.switch);
    on["enabled"] = json!(true);
    tool(
        c,
        &token,
        "change_draft",
        json!({ "type": "rule", "id": "kitchen_at_seven", "document": on }),
    )
    .await;
    let e = crate::automation::entry_of(c, "p_home", "rule", "kitchen_at_seven").unwrap();
    assert_eq!(e["document"]["enabled"], false);
    // A drafted routine runs only dry, through MCP and through the API.
    let r = tool(
        c,
        &token,
        "run_automation",
        json!({ "type": "routine", "id": "kitchen_on" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "conflict", "{r}");
    assert!(text(&r).contains("it runs only dry"), "{r}");
    let r = tool(
        c,
        &token,
        "run_automation",
        json!({ "type": "routine", "id": "kitchen_on", "dry": true }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(crate::drafts::refuse_run(c, "p_home", DocKind::Routine, "kitchen_on", false).is_err());
    assert!(crate::drafts::refuse_run(c, "p_home", DocKind::Rule, "kitchen_at_seven", false).is_err());
    assert!(crate::drafts::refuse_run(c, "p_home", DocKind::Routine, "kitchen_on", true).is_ok());
    assert!(crate::drafts::refuse_run(c, "p_home", DocKind::Routine, "lights_off", false).is_ok());
    // No document of a person's may use a draft: it is refused at its place.
    let mut mine = rule("mine", &h.switch);
    mine["then"] = json!([
        { "id": "a", "do": "command", "target": { "device": h.switch, "part": "main" }, "capability": "onoff", "command": "turn_off" },
        { "id": "b", "do": "run_routine", "routine": "kitchen_on" },
    ]);
    let e = crate::drafts::refuse_use(c, "p_home", &mine, DocKind::Rule, "mine").unwrap_err();
    let p = e.problems.unwrap();
    assert_eq!(p[0]["at"], "/then/1/routine", "{p}");
    assert_eq!(p[0]["code"], "unknown_id");
    assert!(
        p[0]["message"].as_str().unwrap().contains(
            "the routine “Kitchen on” (kitchen_on) is a draft of the AI assistant “Claude on the laptop”"
        ),
        "{p}"
    );
    // A draft may use another draft; the rule that uses it is approved after it.
    let mut uses = rule("at_eight", &h.switch);
    uses["then"] = json!([{ "id": "run", "do": "run_routine", "routine": "kitchen_on" }]);
    let r = tool(
        c,
        &token,
        "draft_automation",
        json!({ "document": uses.clone(), "why": "At eight" }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(crate::drafts::refuse_use(c, "p_home", &uses, DocKind::Rule, "at_eight").is_err());
    // Once a person saves the routine, it is theirs: no longer a draft, and
    // the assistant can no longer change or withdraw it.
    crate::drafts::forget(c, "p_home", DocKind::Routine, "kitchen_on");
    assert!(crate::drafts::refuse_use(c, "p_home", &uses, DocKind::Rule, "at_eight").is_ok());
    let e = crate::automation::entry_of(c, "p_home", "routine", "kitchen_on").unwrap();
    assert!(e["state"].get("draft").is_none(), "{e}");
    let r = tool(
        c,
        &token,
        "withdraw_draft",
        json!({ "type": "routine", "id": "kitchen_on" }),
    )
    .await;
    assert!(text(&r).contains("is not a draft: a person has saved it"), "{r}");
    // Nothing a draft did ran: the kitchen light was never switched.
    let runs = crate::automation::traces_of(c, "p_home", "rule", "kitchen_at_seven", None).unwrap();
    assert!(
        runs.as_array().unwrap().iter().all(|t| t["dry"] == true),
        "{runs}"
    );
}
