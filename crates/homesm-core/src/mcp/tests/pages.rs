//! Drafting pages of the home screen through MCP: the format, what the
//! check finds and where, changing and withdrawing, whose drafts they are,
//! and the limits.

use super::*;
use crate::page_drafts;

/// The home with a garden: a forecast, a sensor, a switch of two with a
/// power meter, a camera and a player.
async fn garden() -> (Home, impl Fn(&str) -> String) {
    let h = home().await;
    let part = |id: &str, kind: &str, caps: &[&str]| {
        let caps = caps.iter().map(|c| proto::PartCapability::new(c)).collect();
        proto::Part::new(id, caps).kind(kind)
    };
    let mut camera = part("main", "camera", &["camera"]);
    camera.capabilities[0].features = vec!["snapshot".into()];
    let device = |id: &str, name: &str, kind: &str, parts: Vec<proto::Part>| {
        proto::Device::new(id, vec![], proto::Availability::Online, parts)
            .kind(kind)
            .suggested_name(name)
    };
    h.core.module_devices(
        "outside",
        vec![
            device(
                "weather",
                "Weather",
                "weather_service",
                vec![part("now", "weather_service", &["weather"])],
            ),
            device(
                "sensor",
                "Garden sensor",
                "climate_sensor",
                vec![part(
                    "main",
                    "climate_sensor",
                    &["temperature_measurement", "humidity_measurement"],
                )],
            ),
            device(
                "pair",
                "Terrace",
                "light",
                vec![
                    part("left", "light", &["onoff"]),
                    part("right", "light", &["onoff"]),
                    part("meter", "sensor", &["power_measurement"]),
                ],
            ),
            device("camera", "Gate camera", "camera", vec![camera]),
            device(
                "radio",
                "Radio",
                "speaker",
                vec![part("main", "speaker", &["media_playback"])],
            ),
        ],
        false,
    );
    let core = h.core.clone();
    let id = move |native: &str| {
        lock(&core.model)
            .device_id_for("outside", native)
            .cloned()
            .unwrap()
    };
    (h, id)
}

fn page(id: &str, cards: Json) -> Json {
    json!({ "format": 1, "type": "page", "id": id, "name": "Garden", "icon": "droplet", "cards": cards })
}

fn args(doc: &Json) -> Json {
    json!({ "document": doc, "why": "What matters in the garden, on one page." })
}

/// What `draft_page` says of one card: where, and with which code.
async fn found(core: &Arc<Core>, token: &str, card: Json) -> Vec<(String, String)> {
    // The check alone is tried here, not how often it may be asked.
    lock(&core.mcp.state).drafting.clear();
    let r = tool(core, token, "draft_page", args(&page("tried", json!([card])))).await;
    if r["isError"] == false {
        let w = json!({ "type": "page", "id": "tried" });
        assert_eq!(tool(core, token, "withdraw_draft", w).await["isError"], false);
        return Vec::new();
    }
    let list = r["structuredContent"]["error"]["problems"].clone();
    assert!(list.as_array().is_some_and(|l| !l.is_empty()), "{r}");
    let word = |p: &Json, k: &str| p[k].as_str().unwrap_or_default().to_owned();
    list.as_array()
        .unwrap()
        .iter()
        .map(|p| (word(p, "at").replacen("/cards/0", "", 1), word(p, "code")))
        .collect()
}

#[test]
fn the_guides_example_is_a_page() {
    let mut found = 0;
    for block in crate::mcp::pages::GUIDE.split("```json").skip(1) {
        let doc: Json = serde_json::from_str(block.split("```").next().unwrap()).unwrap();
        assert_eq!(doc["type"], "page");
        for card in doc["cards"].as_array().unwrap() {
            if let Err(e) = crate::screen::check_card(card) {
                panic!("{}: {}", e.at, e.message);
            }
        }
        found += 1;
    }
    assert_eq!(found, 1);
    // It names every type of card that is drafted.
    for t in crate::screen::CARD_TYPES {
        let by_hand = ["web", "picture", "chat", "marketplace"].contains(&t);
        let told = crate::mcp::pages::GUIDE.contains(&format!("\n- `{t}`:"));
        assert_eq!(told, !by_hand, "{t}");
    }
}

#[tokio::test]
async fn the_page_format_names_the_home() {
    let (h, id) = garden().await;
    let (_, see) = connect(&h.core, "u_amy", Right::See).await;
    let r = tool(&h.core, &see, "read_page_format", json!({})).await;
    assert_eq!(r["isError"], false, "{r}");
    let t = text(&r);
    assert!(t.starts_with("# Writing a page of the home screen"), "{t}");
    assert!(t.contains("Kitchen [p_kitchen], room\n"), "{t}");
    assert!(t.contains(&format!("Garden sensor [{}]", id("sensor"))), "{t}");
    assert!(
        t.contains("Routines: Let in [let_in], Lights off [lights_off]."),
        "{t}"
    );
    assert!(t.contains("- onoff: on (boolean).\n"), "{t}");
    assert!(
        t.contains("- temperature_measurement: temperature (number in celsius"),
        "{t}"
    );
    assert!(t.contains("so a radar card is refused"), "{t}");
    let s = &r["structuredContent"];
    assert_eq!(s["format"], 1);
    assert_eq!(s["home"]["location"], false);
    assert_eq!(
        s["home"]["routines"][1],
        json!({ "id": "lights_off", "name": "Lights off" })
    );
    assert_eq!(
        s["capabilities"]["onoff"],
        json!({ "values": [{ "id": "on", "type": "boolean" }] })
    );
    // No more than the person sees: nothing of the hall, nor of no room.
    let (_, cy) = connect(&h.core, "u_cy", Right::See).await;
    let r = tool(&h.core, &cy, "read_page_format", json!({})).await;
    assert_eq!(r["structuredContent"]["home"]["devices_total"], 1, "{r}");
    assert!(!text(&r).contains("Front door"));
}

#[tokio::test]
async fn a_page_waits_for_its_person_until_it_is_withdrawn() {
    let (h, id) = garden().await;
    let core = &h.core;
    let (conn, amy) = connect(core, "u_amy", Right::Control).await;
    let doc = page(
        "garden",
        json!([
            { "type": "forecast", "device": id("weather"), "options": { "view": "days" } },
            { "type": "device", "device": id("sensor"), "part": "main" },
            { "type": "device", "device": id("pair"), "part": "left",
              "options": { "show": [{ "part": "meter", "capability": "power_measurement", "value": "power" }] } },
            { "type": "button", "options": { "routine": "lights_off" } },
        ]),
    );
    let r = tool(core, &amy, "draft_page", args(&doc)).await;
    assert_eq!(r["isError"], false, "{r}");
    let s = &r["structuredContent"];
    assert_eq!((&s["type"], &s["id"]), (&json!("page"), &json!("garden")));
    assert_eq!(s["draft"]["connection"], conn);
    // The one card of a device shows all of it, so its part is left out; a
    // switch of several names its own.
    assert!(s["document"]["cards"][1].get("part").is_none(), "{s}");
    assert_eq!(s["document"]["cards"][2]["part"], "left");
    let t = text(&r);
    assert!(t.contains("waits on the person's home screen"), "{t}");

    // The same id again is another draft's: it is changed instead.
    let r = tool(core, &amy, "draft_page", args(&doc)).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "conflict", "{r}");
    let mut other = doc.clone();
    other["name"] = json!("The garden");
    other.as_object_mut().unwrap().remove("id");
    let r = tool(
        core,
        &amy,
        "change_draft",
        json!({ "type": "page", "id": "garden", "document": other }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(text(&r).starts_with("Changed the draft page “The garden” [garden]."));
    // The line on why stays when none is given.
    assert_eq!(
        r["structuredContent"]["draft"]["why"],
        "What matters in the garden, on one page."
    );
    other["id"] = json!("yard");
    let r = tool(
        core,
        &amy,
        "change_draft",
        json!({ "type": "page", "id": "garden", "document": other }),
    )
    .await;
    assert!(text(&r).contains("draft_page drafts a new one"), "{r}");

    let r = tool(core, &amy, "list_drafts", json!({})).await;
    let d = &r["structuredContent"]["drafts"][0];
    assert_eq!((&d["type"], &d["name"]), (&json!("page"), &json!("The garden")));
    assert_eq!(d["broken"], false, "{r}");
    assert_eq!(d["document"]["cards"].as_array().unwrap().len(), 4);
    assert_eq!(r["structuredContent"]["pages_limit"], 10);
    assert!(text(&r).contains("Its document: {"), "{r}");

    // Another connection of the same person neither lists nor changes it.
    let (_, second) = connect(core, "u_amy", Right::Control).await;
    let r = tool(core, &second, "list_drafts", json!({})).await;
    assert_eq!(r["structuredContent"]["drafts"], json!([]));
    let one = json!({ "type": "page", "id": "garden" });
    let r = tool(core, &second, "withdraw_draft", one.clone()).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");

    // What it names may go: the assistant is told.
    let radio = page("radio", json!([{ "type": "media", "device": id("radio") }]));
    tool(core, &amy, "draft_page", args(&radio)).await;
    let gone = id("radio");
    lock(&core.model).devices.remove(&gone);
    let r = tool(core, &amy, "list_drafts", json!({})).await;
    let d = &r["structuredContent"]["drafts"][1];
    assert_eq!(d["broken"], true, "{r}");
    assert_eq!(d["problems"][0]["at"], "/cards/0/device");

    let r = tool(core, &amy, "withdraw_draft", one.clone()).await;
    assert_eq!(r["structuredContent"]["withdrawn"], true, "{r}");
    let r = tool(core, &amy, "withdraw_draft", one).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found", "{r}");
}

#[tokio::test]
async fn anyone_who_may_control_drafts_for_themselves() {
    let h = home().await;
    let core = &h.core;
    let doc = page("mine", json!([{ "type": "device", "device": h.switch }]));
    // Bo may not change automations, and arranges their own home screen.
    let (_, bo) = connect(core, "u_bo", Right::Control).await;
    let r = tool(core, &bo, "draft_page", args(&doc)).await;
    assert_eq!(r["isError"], false, "{r}");
    // The same id for another person is another page.
    let (_, amy) = connect(core, "u_amy", Right::Control).await;
    let r = tool(core, &amy, "draft_page", args(&doc)).await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(page_drafts::count(core, "p_home", "u_bo").await.unwrap(), 1);
    // One that only reads is not offered the tool, and is refused.
    let (_, see) = connect(core, "u_amy", Right::See).await;
    let (_, j) = modern_call(
        core,
        &see,
        "tools/call",
        json!({ "name": "draft_page", "arguments": args(&doc) }),
        false,
    )
    .await;
    assert!(j["error"].is_object() || j["result"]["isError"] == true, "{j}");
    assert_eq!(page_drafts::count(core, "p_home", "u_amy").await.unwrap(), 1);
}

#[tokio::test]
async fn every_card_says_its_problems() {
    let (h, id) = garden().await;
    let core = &h.core;
    let (_, amy) = connect(core, "u_amy", Right::Control).await;
    let doc = page(
        "Garden",
        json!([
            { "type": "device", "device": "d_nowhere" },
            { "type": "device", "device": h.switch },
            { "type": "device", "device": h.switch },
            { "type": "gauge", "device": id("sensor"), "part": "main", "options": { "capability": "humidity_measurement", "value": "wet" } },
            { "type": "web", "options": { "url": "https://example.org" } },
        ]),
    );
    let r = tool(core, &amy, "draft_page", args(&doc)).await;
    assert_eq!(r["isError"], true, "{r}");
    let at: Vec<&str> = r["structuredContent"]["error"]["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["at"].as_str().unwrap())
        .collect();
    assert_eq!(
        at,
        [
            "/id",
            "/cards/0/device",
            "/cards/2",
            "/cards/3/options/value",
            "/cards/4/type"
        ]
    );
    let t = text(&r);
    assert!(t.starts_with("Not stored: the page has 5 problems."), "{t}");
    assert!(t.contains("it has: humidity"), "{t}");
    assert!(t.contains("call draft_page again"), "{t}");
    assert_eq!(page_drafts::count(core, "p_home", "u_amy").await.unwrap(), 0);
}

#[tokio::test]
async fn a_card_fits_what_it_names() {
    let (h, id) = garden().await;
    let core = &h.core;
    let (_, amy) = connect(core, "u_amy", Right::Control).await;
    let (sensor, pair, camera, radio) = (id("sensor"), id("pair"), id("camera"), id("radio"));
    let warm = json!({ "capability": "temperature_measurement", "value": "temperature" });
    let with = |mut a: Json, b: Json| {
        for (k, v) in b.as_object().unwrap() {
            a[k] = v.clone();
        }
        a
    };
    let tests = |k: &str, v: Json| {
        let t = with(
            json!({ "device": sensor, "part": "main" }),
            with(warm.clone(), json!({ k: v })),
        );
        json!({ "type": "text", "options": { "text": "Cold" }, "when": { "value": t } })
    };
    let good = [
        json!({ "type": "room", "place": "p_kitchen" }),
        json!({ "type": "group", "place": "p_home", "options": { "kind": "light" } }),
        json!({ "type": "graph", "device": sensor, "part": "main", "options": warm }),
        json!({ "type": "camera", "device": camera }),
        json!({ "type": "media", "device": radio }),
        json!({ "type": "filter", "options": { "kind": "light", "state": "on" } }),
        json!({ "type": "activity", "place": "p_hall" }),
        json!({ "type": "agenda" }),
        json!({ "type": "map" }),
        tests("below", json!(2)),
        json!({ "type": "media", "device": radio, "tap": { "action": "run", "routine": "lights_off" } }),
    ];
    for card in good {
        // The group's kind is the kitchen light's.
        let card = if card["type"] == "group" {
            let kind = {
                let m = lock(&core.model);
                m.devices[&h.switch].part_kind("main")
            };
            with(card, json!({ "options": { "kind": kind } }))
        } else {
            card
        };
        assert_eq!(found(core, &amy, card.clone()).await, [], "{card}");
    }
    let bad = [
        (json!({ "type": "room" }), "/place", "missing_argument"),
        (
            json!({ "type": "room", "place": "p_moon" }),
            "/place",
            "unknown_id",
        ),
        (
            json!({ "type": "group", "place": "p_hall", "options": { "kind": "light" } }),
            "/options/kind",
            "unknown_id",
        ),
        (
            json!({ "type": "device", "device": pair }),
            "/part",
            "missing_argument",
        ),
        (
            json!({ "type": "device", "device": pair, "part": "meter" }),
            "/part",
            "unknown_id",
        ),
        (
            json!({ "type": "device", "device": sensor, "part": "attic" }),
            "/part",
            "unknown_id",
        ),
        (
            json!({ "type": "media", "device": sensor }),
            "/device",
            "wrong_type",
        ),
        (
            json!({ "type": "thermostat", "device": sensor }),
            "/device",
            "wrong_type",
        ),
        (
            json!({ "type": "camera", "device": sensor }),
            "/device",
            "wrong_type",
        ),
        (
            json!({ "type": "graph", "device": radio, "part": "main", "options": { "capability": "media_playback", "value": "state" } }),
            "/options/value",
            "wrong_type",
        ),
        (
            json!({ "type": "gauge", "device": radio, "part": "main", "options": { "capability": "media_playback", "value": "state" } }),
            "/options/value",
            "wrong_type",
        ),
        (
            json!({ "type": "graph", "device": sensor, "part": "main", "options": with(warm.clone(), json!({ "more": [
            { "device": sensor, "part": "main", "capability": "humidity_measurement", "value": "humidity" }] })) }),
            "/options/more/0/value",
            "wrong_unit",
        ),
        (
            json!({ "type": "button", "options": { "routine": "dance" } }),
            "/options/routine",
            "unknown_id",
        ),
        (
            json!({ "type": "button", "options": { "scene": "lights_off" } }),
            "/options/scene",
            "unknown_id",
        ),
        (
            json!({ "type": "filter", "options": { "kind": "dragon" } }),
            "/options/kind",
            "unknown_id",
        ),
        (json!({ "type": "energy" }), "/type", "unknown_id"),
        (json!({ "type": "plan" }), "/type", "unknown_id"),
        (
            json!({ "type": "plan", "place": "p_home" }),
            "/place",
            "unknown_id",
        ),
        (json!({ "type": "radar" }), "/type", "unknown_id"),
        (
            json!({ "type": "agenda", "options": { "calendars": [sensor] } }),
            "/options/calendars/0",
            "unknown_id",
        ),
        (
            json!({ "type": "agenda", "options": { "set": "kids" } }),
            "/options/set",
            "shape",
        ),
        (
            json!({ "type": "chat", "options": { "conversation": "cv_1" } }),
            "/type",
            "shape",
        ),
        (json!({ "type": "dance" }), "/type", "shape"),
        (
            json!({ "type": "text", "options": { "text": "Hi" }, "when": { "person": "u_bo" } }),
            "/when/person",
            "shape",
        ),
        (
            json!({ "type": "media", "device": radio, "tap": { "action": "page", "page": "attic" } }),
            "/tap/action",
            "shape",
        ),
        (
            json!({ "type": "media", "device": radio, "hold": { "action": "run", "scene": "dance" } }),
            "/hold/scene",
            "unknown_id",
        ),
        (
            json!({ "type": "text", "options": { "text": "Hi" }, "name": " two\nlines" }),
            "/name",
            "shape",
        ),
        (tests("equals", json!(true)), "/when/value/equals", "wrong_type"),
    ];
    for (card, at, code) in bad {
        assert_eq!(
            found(core, &amy, card.clone()).await,
            [(at.to_owned(), code.to_owned())],
            "{card}"
        );
    }
    // A camera is looked through by who may control it, as its card asks.
    place_device(core, &camera, "p_hall");
    let (_, bo) = connect(core, "u_bo", Right::Control).await;
    let card = json!({ "type": "camera", "device": camera });
    assert_eq!(
        found(core, &bo, card).await,
        [("/device".to_owned(), "unknown_id".to_owned())]
    );
    // What the person does not see is not there.
    let kitchen = Rights {
        home: Right::None,
        places: [("p_kitchen".to_owned(), Right::Control)].into(),
        ..Default::default()
    };
    person(core, "u_dee", "Dee", kitchen).await;
    let (_, dee) = connect(core, "u_dee", Right::Control).await;
    let card = json!({ "type": "device", "device": h.lock });
    assert_eq!(
        found(core, &dee, card).await,
        [("/device".to_owned(), "unknown_id".to_owned())]
    );
}

fn place_device(core: &Arc<Core>, device: &str, place: &str) {
    lock(&core.model).devices.get_mut(device).unwrap().place = Some(place.into());
}

#[tokio::test]
async fn so_many_pages_wait_and_no_more() {
    let h = home().await;
    let core = &h.core;
    let (_, amy) = connect(core, "u_amy", Right::Control).await;
    let (_, second) = connect(core, "u_amy", Right::Control).await;
    let card = json!([{ "type": "clock" }]);
    for i in 0..page_drafts::MAX_WAITING {
        let doc = page(&format!("p{i}"), card.clone());
        let r = tool(core, &amy, "draft_page", args(&doc)).await;
        assert_eq!(r["isError"], false, "{r}");
    }
    // The person's, whichever of their assistants asks.
    let r = tool(core, &second, "draft_page", args(&page("more", card.clone()))).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "limit_reached", "{r}");
    // Calls that draft are counted for pages and rules together.
    let r = tool(core, &amy, "draft_page", args(&page("more", card))).await;
    assert!(text(&r).contains("at most 10 calls a minute"), "{r}");
    // A page is not as large as it likes.
    let note = json!({ "type": "text", "options": { "text": "x".repeat(500) } });
    let r = tool(
        core,
        &second,
        "draft_page",
        args(&page("long", json!(vec![note; 40]))),
    )
    .await;
    assert!(text(&r).contains("at most 16 KiB"), "{r}");
}
