//! The check of a layer of format 2: every card type and option, card ids,
//! changes, moves, pages, the limits, and where a refusal points.

use super::*;
use serde_json::json;

fn refused(doc: Json) -> Problem {
    check(&doc).expect_err("refused")
}

fn added(c: Json) -> Json {
    let mut c = c;
    if c.get("id").is_none() {
        c["id"] = json!("c_one");
    }
    json!({ "format": 2, "places": { "p_living": { "add": [c] } } })
}

fn card_refused(c: Json) -> Problem {
    refused(added(c))
}

#[test]
fn an_empty_layer_and_the_contracts_examples_are_taken() {
    assert!(check(&json!({ "format": 2 })).is_ok());
    let doc = json!({
        "format": 2,
        "favourites": ["d_hall_lamp", "d_desk/plug_2", { "id": "c_fav1", "type": "button", "options": { "scene": "film_night" } }],
        "status_lines": false,
        "badges": ["weather", "people", "alerts"],
        "rooms": { "move": [{ "id": "p_kitchen" }, { "id": "p_upstairs", "after": "p_ground" }], "hide": ["p_cellar"], "show": ["p_attic"] },
        "places": { "p_living": {
            "add": [{ "id": "c_k3m9q2rt", "type": "graph", "device": "d_climate", "part": "main", "options": { "capability": "temperature_measurement", "value": "temperature" } }],
            "change": {
                "d_ceiling": { "type": "device", "device": "d_ceiling", "size": "wide", "name": "Ceiling" },
                "d_desk/plug_2": { "type": "device", "device": "d_desk", "part": "plug_2", "options": { "controls": false } },
                "d_weather": { "type": "forecast", "device": "d_weather", "options": { "view": "days" } },
                "c_frommehome": { "id": "c_frommehome", "type": "text", "options": { "text": "Mine" } }
            },
            "hide": ["d_strip", "c_homes1"],
            "show": ["d_tv"],
            "move": [{ "id": "c_k3m9q2rt" }, { "id": "d_tv", "after": "d_ceiling" }]
        } },
        "pages": [
            { "id": "bedtime", "name": "Bedtime", "icon": "moon", "add": [{ "id": "c_p2x8h4wn", "type": "device", "device": "d_bedroom_lamp" }] },
            { "id": "morning", "name": "Good morning", "hide": ["c_kettle1"] }
        ],
        "page_order": { "move": [{ "id": "morning" }], "hide": ["garden"] }
    });
    let stored = check(&doc).unwrap();
    // Kept as it was sent.
    assert_eq!(serde_json::from_str::<Json>(&stored).unwrap(), doc);
}

#[test]
fn every_card_type_is_taken() {
    let cards = vec![
        json!({ "type": "text", "size": "full", "options": { "text": "Living room", "style": "heading" } }),
        json!({ "type": "device", "device": "d_ceiling", "size": "wide", "name": "Ceiling" }),
        json!({ "type": "device", "device": "d_climate", "options": { "show": [
            { "capability": "temperature_measurement", "value": "temperature" },
            { "part": "main", "capability": "humidity_measurement", "value": "humidity" }
        ], "controls": false } }),
        json!({ "type": "device", "device": "d_meter", "options": { "show": [
            { "capability": "power_measurement", "value": "power" },
            { "part": "meter", "capability": "energy_meter", "value": "imported", "total": "today" }
        ] } }),
        json!({ "type": "room", "place": "p_living", "options": { "show": ["temperature", "lights"] } }),
        json!({ "type": "group", "options": { "kind": "light" } }),
        json!({ "type": "graph", "device": "d_climate", "part": "main", "options": { "capability": "temperature_measurement", "value": "temperature", "period": "P3D" } }),
        json!({ "type": "gauge", "device": "d_air", "part": "main", "options": { "capability": "co2_measurement", "value": "co2", "min": 400, "max": 2000 } }),
        json!({ "type": "forecast", "size": "large", "device": "d_weather", "options": { "view": "days", "count": 7 } }),
        json!({ "type": "button", "options": { "scene": "film_night" } }),
        json!({ "type": "button", "size": "wide", "name": "Morning", "options": { "routine": "good_morning" } }),
        json!({ "type": "media", "device": "d_speaker", "options": { "volume": false } }),
        json!({ "type": "thermostat", "device": "d_radiator", "options": { "modes": true } }),
        json!({ "type": "list", "device": "d_shopping", "options": { "items": 20 } }),
        json!({ "type": "text", "options": { "text": "Ž".repeat(500) } }),
        json!({ "type": "device", "device": "d_lamp", "when": { "sun": "down" } }),
        json!({ "type": "text", "options": { "text": "Away" }, "when": { "people": "nobody_home" } }),
        json!({ "type": "device", "device": "d_door", "when": { "value": { "device": "d_door", "part": "main", "capability": "contact", "value": "open", "equals": true } } }),
        json!({ "type": "device", "device": "d_washer", "when": { "value": { "device": "d_washer", "part": "main", "capability": "choice", "value": "option", "equals": "spin" } } }),
        json!({ "type": "gauge", "device": "d_air", "part": "main", "options": { "capability": "co2_measurement", "value": "co2" }, "when": { "value": { "device": "d_air", "part": "main", "capability": "co2_measurement", "value": "co2", "above": 1000 } } }),
    ];
    let add: Vec<Json> = cards
        .into_iter()
        .enumerate()
        .map(|(i, mut c)| {
            c["id"] = json!(format!("c_{i}x"));
            c
        })
        .collect();
    let doc = json!({ "format": 2, "places": { "p_living": { "add": add.clone() } }, "pages": [{ "id": "all", "name": "All", "add": add[..10].iter().map(|c| { let mut c = c.clone(); c["id"] = json!(format!("{}p", c["id"].as_str().unwrap())); c }).collect::<Vec<_>>() }] });
    assert!(check(&doc).is_ok(), "{:?}", check(&doc));
}

#[test]
fn a_map_card_names_nothing_and_needs_room() {
    for c in [
        json!({ "type": "map" }),
        json!({ "type": "map", "size": "wide", "name": "Everyone", "options": {} }),
        json!({ "type": "map", "size": "full", "when": { "people": "nobody_home" } }),
    ] {
        assert!(check(&added(c.clone())).is_ok(), "{c}");
    }
    for (c, field) in [
        (json!({ "type": "map", "size": "small" }), "size"),
        (json!({ "type": "map", "device": "d_car" }), "device"),
        (json!({ "type": "map", "place": "p_hall" }), "place"),
        (json!({ "type": "map", "tap": { "action": "open" } }), "tap"),
        (
            json!({ "type": "map", "options": { "people": [] } }),
            "options/people",
        ),
    ] {
        assert_eq!(
            card_refused(c.clone()).at,
            format!("/places/p_living/add/0/{field}"),
            "{c}"
        );
    }
}

#[test]
fn the_cards_at_a_glance_take_only_what_they_show() {
    for c in [
        json!({ "type": "energy" }),
        json!({ "type": "energy", "size": "large", "name": "Power" }),
        json!({ "type": "energy", "device": "d_washer" }),
        json!({ "type": "energy", "device": "d_washer", "part": "plug", "options": {} }),
        json!({ "type": "clock", "size": "wide" }),
        json!({ "type": "clock", "size": "full", "options": {
            "zones": [
                { "zone": "home", "label": "Home" },
                { "zone": "Europe/London", "label": "BLN:" },
                { "zone": "America/Argentina/Buenos_Aires" },
                { "zone": "Etc/GMT+5" }
            ],
            "date": false, "seconds": true, "offsets": false
        } }),
        json!({ "type": "activity" }),
        json!({ "type": "activity", "size": "full", "place": "p_hall", "options": { "items": 20 } }),
        json!({ "type": "clock", "when": { "people": "someone_home" } }),
    ] {
        assert!(
            check(&added(c.clone())).is_ok(),
            "{c} {:?}",
            check(&added(c.clone()))
        );
    }
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    assert_eq!(
        at(json!({ "type": "energy", "place": "p_hall" })),
        format!("{p}/place")
    );
    assert_eq!(
        at(json!({ "type": "energy", "part": "plug" })),
        format!("{p}/device")
    );
    assert_eq!(
        at(json!({ "type": "energy", "options": { "cost": false } })),
        format!("{p}/options/cost")
    );
    assert_eq!(
        at(json!({ "type": "clock", "device": "d_x" })),
        format!("{p}/device")
    );
    assert_eq!(
        at(json!({ "type": "clock", "place": "p_x" })),
        format!("{p}/place")
    );
    assert_eq!(
        at(json!({ "type": "clock", "options": { "analog": true } })),
        format!("{p}/options/analog")
    );
    assert_eq!(
        at(json!({ "type": "clock", "options": { "zones": [] } })),
        format!("{p}/options/zones")
    );
    assert_eq!(
        at(
            json!({ "type": "clock", "options": { "zones": [{ "zone": "home" }, { "zone": "London time" }] } })
        ),
        format!("{p}/options/zones/1/zone")
    );
    assert_eq!(
        at(json!({ "type": "clock", "options": { "zones": [{ "zone": "Europe/London", "label": "" }] } })),
        format!("{p}/options/zones/0/label")
    );
    assert_eq!(
        at(json!({ "type": "clock", "options": { "zones": [{ "label": "BLN:" }] } })),
        format!("{p}/options/zones/0/zone")
    );
    assert_eq!(
        at(json!({ "type": "clock", "options": { "seconds": "yes" } })),
        format!("{p}/options/seconds")
    );
    assert_eq!(
        at(json!({ "type": "activity", "device": "d_x" })),
        format!("{p}/device")
    );
    assert_eq!(
        at(json!({ "type": "activity", "options": { "items": 0 } })),
        format!("{p}/options/items")
    );
    assert_eq!(
        at(json!({ "type": "activity", "options": { "items": 21 } })),
        format!("{p}/options/items")
    );
    // Among the favourites too, at any size.
    let fav = json!({ "format": 2, "favourites": [
        "d_lamp",
        { "id": "c_f1", "type": "energy", "size": "large" },
        { "id": "c_f2", "type": "thermostat", "size": "large", "device": "d_radiator" },
        { "id": "c_f3", "type": "clock" },
        { "id": "c_f4", "type": "device", "device": "d_lamp2", "size": "wide", "options": { "controls": false } }
    ] });
    assert!(check(&fav).is_ok(), "{:?}", check(&fav));
}

#[test]
fn often_used_and_rooms_as_cards_are_a_choice() {
    assert!(check(&json!({ "format": 2, "often_used": true, "room_cards": false })).is_ok());
    assert_eq!(
        refused(json!({ "format": 2, "often_used": "yes" })).at,
        "/often_used"
    );
    assert_eq!(refused(json!({ "format": 2, "room_cards": 1 })).at, "/room_cards");
}

#[test]
fn card_ids_are_their_own_and_once_in_a_document() {
    assert_eq!(
        card_refused(json!({ "id": "x_1", "type": "button", "options": { "scene": "a" } })).at,
        "/places/p_living/add/0/id"
    );
    assert_eq!(
        card_refused(json!({ "id": "d_lamp", "type": "button", "options": { "scene": "a" } })).at,
        "/places/p_living/add/0/id"
    );
    assert_eq!(
        card_refused(json!({ "id": "c_UP", "type": "button", "options": { "scene": "a" } })).at,
        "/places/p_living/add/0/id"
    );
    let mut no_id = added(json!({ "type": "button", "options": { "scene": "a" } }));
    no_id["places"]["p_living"]["add"][0]
        .as_object_mut()
        .unwrap()
        .remove("id");
    assert_eq!(refused(no_id).at, "/places/p_living/add/0/id");
    let twice = json!({ "format": 2,
        "places": { "p_a": { "add": [{ "id": "c_same", "type": "text", "options": { "text": "a" } }] } },
        "pages": [{ "id": "p", "name": "P", "add": [{ "id": "c_same", "type": "text", "options": { "text": "b" } }] }] });
    assert_eq!(refused(twice).at, "/pages/0/add/0/id");
    let fav = json!({ "format": 2, "favourites": [{ "id": "c_same", "type": "text", "options": { "text": "a" } }],
        "places": { "p_a": { "add": [{ "id": "c_same", "type": "text", "options": { "text": "b" } }] } } });
    assert_eq!(refused(fav).at, "/places/p_a/add/0/id");
    assert_eq!(
        refused(json!({ "format": 2, "favourites": ["c_card"] })).at,
        "/favourites/0"
    );
    assert_eq!(
        refused(json!({ "format": 2, "favourites": ["lamp"] })).at,
        "/favourites/0"
    );
}

#[test]
fn a_change_keeps_its_device_and_its_id() {
    let at =
        |k: &str, c: Json| refused(json!({ "format": 2, "places": { "p_a": { "change": { k: c } } } })).at;
    // A device's card stays a card of that device, of a type that is a device's own.
    assert_eq!(
        at(
            "d_lamp",
            json!({ "type": "graph", "device": "d_lamp", "part": "main", "options": { "capability": "a", "value": "b" } })
        ),
        "/places/p_a/change/d_lamp/type"
    );
    assert_eq!(
        at("d_lamp", json!({ "type": "device", "device": "d_other" })),
        "/places/p_a/change/d_lamp/device"
    );
    assert_eq!(
        at(
            "d_desk/plug_2",
            json!({ "type": "device", "device": "d_desk", "part": "plug_1" })
        ),
        "/places/p_a/change/d_desk~1plug_2/device"
    );
    assert_eq!(
        at(
            "c_one",
            json!({ "id": "c_two", "type": "text", "options": { "text": "x" } })
        ),
        "/places/p_a/change/c_one/id"
    );
    assert_eq!(
        at("lamp", json!({ "type": "device", "device": "d_lamp" })),
        "/places/p_a/change/lamp"
    );
    assert_eq!(
        at("c_one", json!({ "type": "hologram" })),
        "/places/p_a/change/c_one/type"
    );
}

#[test]
fn bad_moves_hides_and_orders_are_refused() {
    let place = |ch: Json| refused(json!({ "format": 2, "places": { "p_a": ch } })).at;
    assert_eq!(
        place(json!({ "move": [{ "after": "d_lamp" }] })),
        "/places/p_a/move/0/id"
    );
    assert_eq!(
        place(json!({ "move": [{ "id": "d_lamp", "after": "d_lamp" }] })),
        "/places/p_a/move/0/after"
    );
    assert_eq!(
        place(json!({ "move": [{ "id": "d_lamp", "before": "d_tv" }] })),
        "/places/p_a/move/0/before"
    );
    assert_eq!(
        place(json!({ "move": [{ "id": "lamp" }] })),
        "/places/p_a/move/0/id"
    );
    assert_eq!(
        place(json!({ "hide": ["d_lamp", "d_lamp"] })),
        "/places/p_a/hide/1"
    );
    assert_eq!(place(json!({ "show": [3] })), "/places/p_a/show/0");
    assert_eq!(place(json!({ "order": [] })), "/places/p_a/order");
    assert_eq!(
        refused(json!({ "format": 2, "rooms": { "move": [{ "id": "" }] } })).at,
        "/rooms/move/0/id"
    );
    assert_eq!(
        refused(json!({ "format": 2, "rooms": { "hidden": [] } })).at,
        "/rooms/hidden"
    );
    assert_eq!(
        refused(json!({ "format": 2, "page_order": { "hide": ["Bed Time"] } })).at,
        "/page_order/hide/0"
    );
}

#[test]
fn the_top_and_conditions_are_checked() {
    assert_eq!(
        refused(json!({ "format": 2, "status_lines": "no" })).at,
        "/status_lines"
    );
    assert_eq!(
        refused(json!({ "format": 2, "badges": ["clock"] })).at,
        "/badges/0"
    );
    assert_eq!(
        refused(json!({ "format": 2, "badges": ["people", "people"] })).at,
        "/badges/1"
    );
    assert!(check(&json!({ "format": 2, "badges": [] })).is_ok());
    let at = |w: Json| card_refused(json!({ "type": "device", "device": "d_x", "when": w })).at;
    assert_eq!(at(json!({})), "/places/p_living/add/0/when");
    assert_eq!(
        at(json!({ "sun": "down", "people": "nobody_home" })),
        "/places/p_living/add/0/when"
    );
    assert_eq!(at(json!({ "sun": "noon" })), "/places/p_living/add/0/when/sun");
    assert_eq!(
        at(json!({ "people": "everyone" })),
        "/places/p_living/add/0/when/people"
    );
    assert_eq!(at(json!({ "moon": "full" })), "/places/p_living/add/0/when/moon");
    let v = |extra: Json| {
        let mut t = json!({ "device": "d_x", "part": "main", "capability": "a", "value": "b" });
        for (k, x) in extra.as_object().unwrap() {
            t[k] = x.clone();
        }
        json!({ "value": t })
    };
    assert_eq!(at(v(json!({}))), "/places/p_living/add/0/when/value");
    assert_eq!(
        at(v(json!({ "above": 1, "below": 2 }))),
        "/places/p_living/add/0/when/value"
    );
    assert_eq!(
        at(v(json!({ "above": "high" }))),
        "/places/p_living/add/0/when/value/above"
    );
    assert_eq!(
        at(v(json!({ "equals": 3 }))),
        "/places/p_living/add/0/when/value/equals"
    );
    assert_eq!(
        at(json!({ "value": { "device": "d_x", "capability": "a", "value": "b", "above": 1 } })),
        "/places/p_living/add/0/when/value/part"
    );
}

#[test]
fn the_format_and_unknown_fields_are_refused() {
    assert_eq!(refused(json!({ "format": 1 })).at, "/format");
    assert_eq!(refused(json!({ "format": 3 })).at, "/format");
    assert_eq!(refused(json!({})).at, "/format");
    assert_eq!(refused(json!({ "format": 2, "widgets": [] })).at, "/widgets");
    assert_eq!(
        refused(json!({ "format": 2, "room_order": [] })).at,
        "/room_order"
    );
    assert_eq!(
        refused(json!({ "format": 2, "places": { "p_x": { "tiles": [] } } })).at,
        "/places/p_x/tiles"
    );
    assert_eq!(
        refused(json!({ "format": 2, "pages": [{ "id": "a", "tiles": [] }] })).at,
        "/pages/0/tiles"
    );
    assert_eq!(refused(json!([1])).at, "");
}

#[test]
fn bad_cards_are_refused_with_their_place() {
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    assert_eq!(at(json!({ "type": "hologram" })), format!("{p}/type"));
    assert_eq!(at(json!({ "type": "acme.clock" })), format!("{p}/type"));
    assert_eq!(at(json!({ "size": "small" })), format!("{p}/type"));
    assert_eq!(at(json!({ "type": "device" })), format!("{p}/device"));
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "size": "huge" })),
        format!("{p}/size")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "colour": "red" })),
        format!("{p}/colour")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "options": [] })),
        format!("{p}/options")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "options": { "show": [] } })),
        format!("{p}/options/show")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "options": { "show": [{ "capability": "onoff" }] } })),
        format!("{p}/options/show/0/value")
    );
    assert_eq!(
        at(
            json!({ "type": "device", "device": "d_x", "options": { "show": [{ "capability": "energy_meter", "value": "imported", "total": "week" }] } })
        ),
        format!("{p}/options/show/0/total")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "d_x", "options": { "controls": "yes" } })),
        format!("{p}/options/controls")
    );
    assert_eq!(
        at(json!({ "type": "graph", "device": "d_x", "options": { "capability": "a", "value": "b" } })),
        format!("{p}/part")
    );
    assert_eq!(
        at(json!({ "type": "graph", "device": "d_x", "part": "main" })),
        format!("{p}/options")
    );
    assert_eq!(
        at(
            json!({ "type": "graph", "device": "d_x", "part": "main", "options": { "capability": "a", "value": "b", "period": "P30D" } })
        ),
        format!("{p}/options/period")
    );
    assert_eq!(
        at(
            json!({ "type": "gauge", "device": "d_x", "part": "main", "options": { "capability": "a", "value": "b", "min": 10, "max": 10 } })
        ),
        format!("{p}/options/max")
    );
    assert_eq!(
        at(json!({ "type": "group", "options": {} })),
        format!("{p}/options/kind")
    );
    assert_eq!(
        at(json!({ "type": "group", "options": { "kind": "Lights!" } })),
        format!("{p}/options/kind")
    );
    assert_eq!(
        at(json!({ "type": "room", "options": { "show": ["lights", "lights"] } })),
        format!("{p}/options/show/1")
    );
    assert_eq!(
        at(json!({ "type": "button", "options": { "routine": "a", "scene": "b" } })),
        format!("{p}/options")
    );
    assert_eq!(
        at(json!({ "type": "button", "options": {} })),
        format!("{p}/options")
    );
    assert_eq!(
        at(json!({ "type": "text", "options": { "text": "" } })),
        format!("{p}/options/text")
    );
    assert_eq!(
        at(json!({ "type": "text", "options": { "text": "x", "style": "shout" } })),
        format!("{p}/options/style")
    );
    assert_eq!(
        at(json!({ "type": "media", "device": "d_x", "options": { "volume": 1 } })),
        format!("{p}/options/volume")
    );
    assert_eq!(
        at(json!({ "type": "thermostat", "device": "d_x", "options": { "fan": true } })),
        format!("{p}/options/fan")
    );
    assert_eq!(
        at(json!({ "type": "list", "device": "d_x", "options": { "items": 2.5 } })),
        format!("{p}/options/items")
    );
    assert_eq!(
        at(json!({ "type": "forecast", "device": "d_x", "options": { "view": "weeks" } })),
        format!("{p}/options/view")
    );
    assert_eq!(
        at(json!({ "type": "device", "device": "", "name": "x" })),
        format!("{p}/device")
    );
}

#[test]
fn a_device_card_is_added_once() {
    let p = refused(json!({ "format": 2, "places": { "p_living": { "add": [
        { "id": "c_a", "type": "device", "device": "d_x" },
        { "id": "c_b", "type": "graph", "device": "d_x", "part": "main", "options": { "capability": "a", "value": "b" } },
        { "id": "c_c", "type": "device", "device": "d_x", "size": "wide" }
    ] } } }));
    assert_eq!(p.at, "/places/p_living/add/2");
    // One card per part is fine.
    assert!(
        check(&json!({ "format": 2, "pages": [{ "id": "p", "name": "P", "add": [
            { "id": "c_a", "type": "device", "device": "d_x", "part": "a" },
            { "id": "c_b", "type": "device", "device": "d_x", "part": "b" }
        ] }] }))
        .is_ok()
    );
}

#[test]
fn the_limits_hold() {
    let many = |n: usize, f: &dyn Fn(usize) -> Json| Json::Array((0..n).map(f).collect());
    let fav = |i: usize| json!(format!("d_x{i}"));
    assert!(check(&json!({ "format": 2, "favourites": many(MAX_FAVOURITES, &fav) })).is_ok());
    assert_eq!(
        refused(json!({ "format": 2, "favourites": many(MAX_FAVOURITES + 1, &fav) })).at,
        "/favourites"
    );
    let page = |i: usize| json!({ "id": format!("p{i}"), "name": "P" });
    assert_eq!(
        refused(json!({ "format": 2, "pages": many(MAX_PAGES + 1, &page) })).at,
        "/pages"
    );
    assert_eq!(
        refused(json!({ "format": 2, "pages": [page(1), page(1)] })).at,
        "/pages/1/id"
    );
    let note = |i: usize| json!({ "id": format!("c_{i}n"), "type": "text", "options": { "text": "x" } });
    assert!(
        check(
            &json!({ "format": 2, "pages": [{ "id": "a", "name": "A", "add": many(MAX_PAGE_CARDS, &note) }] })
        )
        .is_ok()
    );
    assert_eq!(
        refused(json!({ "format": 2, "pages": [{ "id": "a", "name": "A", "add": many(MAX_PAGE_CARDS + 1, &note) }] })).at,
        "/pages/0/add"
    );
    let hide = |i: usize| json!(format!("d_x{i}"));
    assert_eq!(
        refused(json!({ "format": 2, "places": { "p_a": { "hide": many(MAX_ROOM_CARDS + 1, &hide) } } })).at,
        "/places/p_a/hide"
    );
    let mv = |i: usize| json!({ "id": format!("p_{i}") });
    assert_eq!(
        refused(json!({ "format": 2, "rooms": { "move": many(MAX_ROOMS + 1, &mv) } })).at,
        "/rooms/move"
    );
    assert_eq!(
        card_refused(json!({ "type": "text", "options": { "text": "x".repeat(MAX_TEXT + 1) } })).at,
        "/places/p_living/add/0/options/text"
    );
    assert_eq!(
        card_refused(json!({ "type": "text", "name": "n".repeat(MAX_NAME + 1), "options": { "text": "x" } }))
            .at,
        "/places/p_living/add/0/name"
    );
    let value = |_: usize| json!({ "capability": "a", "value": "b" });
    assert_eq!(
        card_refused(
            json!({ "type": "device", "device": "d_x", "options": { "show": many(MAX_SHOWN + 1, &value) } })
        )
        .at,
        "/places/p_living/add/0/options/show"
    );
    assert_eq!(
        card_refused(json!({ "type": "forecast", "device": "d_w", "options": { "count": 13 } })).at,
        "/places/p_living/add/0/options/count"
    );
    assert_eq!(
        card_refused(json!({ "type": "list", "device": "d_l", "options": { "items": 0 } })).at,
        "/places/p_living/add/0/options/items"
    );
    assert_eq!(
        card_refused(json!({ "type": "device", "device": "d".repeat(MAX_ID + 1) })).at,
        "/places/p_living/add/0/device"
    );
    // The whole document: 64 KiB, however it is made up.
    let long = |i: usize| json!({ "id": format!("c_{i}l"), "type": "text", "options": { "text": "x".repeat(MAX_TEXT) } });
    let places: Map<String, Json> = (0..2)
        .map(|r| {
            (
                format!("p_{r}"),
                json!({ "add": many(80, &|i| long(r * 100 + i)) }),
            )
        })
        .collect();
    assert_eq!(refused(json!({ "format": 2, "places": places })).at, "");
    let too_many: Map<String, Json> = (0..=MAX_ROOMS).map(|i| (format!("p_{i}"), json!({}))).collect();
    assert_eq!(refused(json!({ "format": 2, "places": too_many })).at, "/places");
}

#[test]
fn places_are_named_as_json_pointers() {
    let p =
        refused(json!({ "format": 2, "places": { "a/b~c": { "add": [{ "id": "c_x", "type": "nope" }] } } }));
    assert_eq!(p.at, "/places/a~1b~0c/add/0/type");
}

#[test]
fn format_1_is_still_checked_before_it_is_converted() {
    let g = Generated::default();
    assert!(
        check_any(
            &json!({ "format": 1, "rooms": { "p_x": { "cards": [{ "type": "hologram" }] } } }),
            &[],
            &g,
            true
        )
        .is_err()
    );
    let p = check_any(
        &json!({ "format": 1, "favourites": [{ "device": "d_x", "size": "wide" }] }),
        &[],
        &g,
        true,
    )
    .unwrap_err();
    assert_eq!(p.at, "/favourites/0/size");
    let (doc, _) = check_any(&json!({ "format": 1 }), &[], &g, true).unwrap();
    assert_eq!(doc, json!({ "format": 2 }));
}

// ---- more options: conditions that combine, tap and hold, the filter card,
// a place's status line, graphs of several values

#[test]
fn conditions_combine_two_levels_deep_and_five_tests_at_most() {
    let ok = |w: Json| check(&added(json!({ "type": "device", "device": "d_x", "when": w })));
    let at = |w: Json| card_refused(json!({ "type": "device", "device": "d_x", "when": w })).at;
    let w = "/places/p_living/add/0/when";
    for good in [
        json!({ "time": { "from": "07:00", "to": "09:00", "days": ["mon", "tue", "wed", "thu", "fri"] } }),
        json!({ "time": { "from": "22:00", "to": "06:00" } }),
        json!({ "time": { "days": ["sat", "sun"] } }),
        json!({ "mode": "night" }),
        json!({ "person": "u_amy" }),
        json!({ "group": "g_children" }),
        json!({ "screen": "panel" }),
        json!({ "all": [{ "sun": "down" }] }),
        json!({ "any": [{ "people": "someone_home" }, { "people": "visitors_home" }] }),
        json!({ "all": [{ "time": { "days": ["sat"] } }, { "any": [{ "mode": "home" }, { "person": "u_bo" }] }, { "screen": "wide" }, { "sun": "up" }] }),
    ] {
        assert!(ok(good.clone()).is_ok(), "{good}: {:?}", ok(good.clone()));
    }
    assert_eq!(at(json!({ "all": [] })), format!("{w}/all"));
    let six: Vec<Json> = (0..6).map(|_| json!({ "sun": "up" })).collect();
    assert_eq!(at(json!({ "any": six })), format!("{w}/any"));
    // An all or any inside another holds tests only.
    assert_eq!(
        at(json!({ "all": [{ "any": [{ "all": [{ "sun": "up" }] }] }] })),
        format!("{w}/all/0/any/0/all")
    );
    // Five tests in all, counted through the levels.
    let five = json!({ "all": [{ "sun": "up" }, { "any": [{ "mode": "home" }, { "mode": "away" }] }, { "screen": "phone" }, { "person": "u_amy" }] });
    assert!(ok(five).is_ok());
    assert_eq!(
        at(
            json!({ "all": [{ "sun": "up" }, { "any": [{ "mode": "home" }, { "mode": "away" }, { "mode": "night" }] }, { "screen": "phone" }, { "person": "u_amy" }] })
        ),
        format!("{w}/all/3")
    );
    assert_eq!(
        at(json!({ "all": [{ "sun": "up" }], "any": [{ "sun": "up" }] })),
        w
    );
    assert_eq!(at(json!({ "mode": "party" })), format!("{w}/mode"));
    assert_eq!(at(json!({ "screen": "watch" })), format!("{w}/screen"));
    assert_eq!(at(json!({ "group": "children" })), format!("{w}/group"));
    assert_eq!(at(json!({ "person": "" })), format!("{w}/person"));
    // A time: from and to together and different, days each once.
    assert_eq!(at(json!({ "time": {} })), format!("{w}/time"));
    assert_eq!(at(json!({ "time": { "from": "07:00" } })), format!("{w}/time/to"));
    assert_eq!(at(json!({ "time": { "to": "07:00" } })), format!("{w}/time/from"));
    assert_eq!(
        at(json!({ "time": { "from": "7:00", "to": "09:00" } })),
        format!("{w}/time/from")
    );
    assert_eq!(
        at(json!({ "time": { "from": "07:00", "to": "24:00" } })),
        format!("{w}/time/to")
    );
    assert_eq!(
        at(json!({ "time": { "from": "07:00", "to": "07:00" } })),
        format!("{w}/time/to")
    );
    assert_eq!(at(json!({ "time": { "days": [] } })), format!("{w}/time/days"));
    assert_eq!(
        at(json!({ "time": { "days": ["mon", "mon"] } })),
        format!("{w}/time/days/1")
    );
    assert_eq!(
        at(json!({ "time": { "days": ["monday"] } })),
        format!("{w}/time/days/0")
    );
    assert_eq!(at(json!({ "time": { "at": "07:00" } })), format!("{w}/time/at"));
}

#[test]
fn places_pages_and_badges_have_conditions_and_status_lines() {
    let doc = json!({
        "format": 2,
        "badges_when": { "weather": { "sun": "up" }, "alerts": { "any": [{ "person": "u_amy" }, { "group": "g_hosts" }] } },
        "places": {
            "p_hall": { "when": { "screen": "panel" }, "status": ["open", "lights", "temperature"] },
            "p_cellar": { "when": null, "status": [] }
        },
        "pages": [{ "id": "night", "name": "Night", "when": { "time": { "from": "21:00", "to": "06:00" } } }, { "id": "morning", "when": null }]
    });
    assert!(check(&doc).is_ok(), "{:?}", check(&doc));
    assert_eq!(
        refused(json!({ "format": 2, "badges_when": { "clock": { "sun": "up" } } })).at,
        "/badges_when/clock"
    );
    assert_eq!(
        refused(json!({ "format": 2, "badges_when": { "weather": { "sun": "noon" } } })).at,
        "/badges_when/weather/sun"
    );
    assert_eq!(
        refused(json!({ "format": 2, "badges_when": [] })).at,
        "/badges_when"
    );
    let place = |ch: Json| refused(json!({ "format": 2, "places": { "p_a": ch } })).at;
    assert_eq!(place(json!({ "when": {} })), "/places/p_a/when");
    assert_eq!(place(json!({ "when": false })), "/places/p_a/when");
    assert_eq!(place(json!({ "status": ["clock"] })), "/places/p_a/status/0");
    assert_eq!(
        place(json!({ "status": ["lights", "lights"] })),
        "/places/p_a/status/1"
    );
    assert_eq!(place(json!({ "status": "lights" })), "/places/p_a/status");
    assert_eq!(
        refused(json!({ "format": 2, "pages": [{ "id": "a", "when": { "mode": "party" } }] })).at,
        "/pages/0/when/mode"
    );
    // A page has no status line.
    assert_eq!(
        refused(json!({ "format": 2, "pages": [{ "id": "a", "status": [] }] })).at,
        "/pages/0/status"
    );
}

#[test]
fn a_tap_and_a_hold_do_one_thing_each() {
    let ok = |c: Json| check(&added(c));
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    for good in [
        json!({ "type": "device", "device": "d_lamp", "tap": { "action": "switch" }, "hold": { "action": "open" } }),
        json!({ "type": "device", "device": "d_lamp", "tap": { "action": "page", "page": "bedtime" } }),
        json!({ "type": "device", "device": "d_lamp", "hold": { "action": "run", "routine": "good_night" } }),
        json!({ "type": "room", "tap": { "action": "run", "scene": "film_night" } }),
        json!({ "type": "filter", "options": { "kind": "light", "state": "on" }, "tap": { "action": "open" } }),
    ] {
        assert!(ok(good.clone()).is_ok(), "{good}: {:?}", ok(good.clone()));
    }
    let lamp = |k: &str, a: Json| {
        let mut c = json!({ "type": "device", "device": "d_lamp" });
        c[k] = a;
        c
    };
    assert_eq!(at(lamp("tap", json!({}))), format!("{p}/tap/action"));
    assert_eq!(
        at(lamp("tap", json!({ "action": "dance" }))),
        format!("{p}/tap/action")
    );
    assert_eq!(
        at(lamp("tap", json!({ "action": "page" }))),
        format!("{p}/tap/page")
    );
    assert_eq!(
        at(lamp("tap", json!({ "action": "page", "page": "Bed time" }))),
        format!("{p}/tap/page")
    );
    assert_eq!(at(lamp("tap", json!({ "action": "run" }))), format!("{p}/tap"));
    assert_eq!(
        at(lamp(
            "tap",
            json!({ "action": "run", "routine": "a", "scene": "b" })
        )),
        format!("{p}/tap")
    );
    assert_eq!(
        at(lamp("hold", json!({ "action": "open", "page": "bedtime" }))),
        format!("{p}/hold/page")
    );
    assert_eq!(
        at(lamp(
            "hold",
            json!({ "action": "run", "scene": "a", "page": "b" })
        )),
        format!("{p}/hold/page")
    );
    // A group, a button and a text tap on their own.
    assert_eq!(
        at(json!({ "type": "group", "options": { "kind": "light" }, "tap": { "action": "open" } })),
        format!("{p}/tap")
    );
    assert_eq!(
        at(json!({ "type": "button", "options": { "scene": "a" }, "hold": { "action": "open" } })),
        format!("{p}/hold")
    );
    assert_eq!(
        at(json!({ "type": "text", "options": { "text": "a" }, "tap": { "action": "open" } })),
        format!("{p}/tap")
    );
    // A clock has none; what happened opens each entry's device.
    assert_eq!(
        at(json!({ "type": "clock", "tap": { "action": "open" } })),
        format!("{p}/tap")
    );
    assert_eq!(
        at(json!({ "type": "activity", "hold": { "action": "open" } })),
        format!("{p}/hold")
    );
    // Energy opens what it shows, and takes them.
    assert!(ok(json!({ "type": "energy", "tap": { "action": "page", "page": "power" } })).is_ok());
}

#[test]
fn a_filter_and_a_graph_of_several_values_are_checked() {
    let ok = |c: Json| check(&added(c));
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    for good in [
        json!({ "type": "filter" }),
        json!({ "type": "filter", "size": "wide", "place": "p_upstairs", "options": { "kind": "light", "state": "on" } }),
        json!({ "type": "filter", "options": { "state": "battery", "below": 15 } }),
        json!({ "type": "filter", "options": { "state": "offline" }, "when": { "screen": "panel" } }),
    ] {
        assert!(ok(good.clone()).is_ok(), "{good}: {:?}", ok(good.clone()));
    }
    let filter = |o: Json| json!({ "type": "filter", "options": o });
    assert_eq!(
        at(filter(json!({ "state": "dim" }))),
        format!("{p}/options/state")
    );
    assert_eq!(
        at(filter(json!({ "kind": "Light" }))),
        format!("{p}/options/kind")
    );
    assert_eq!(at(filter(json!({ "below": 20 }))), format!("{p}/options/below"));
    assert_eq!(
        at(filter(json!({ "state": "battery", "below": 0 }))),
        format!("{p}/options/below")
    );
    assert_eq!(
        at(filter(json!({ "state": "battery", "below": 101 }))),
        format!("{p}/options/below")
    );
    assert_eq!(
        at(filter(json!({ "devices": [] }))),
        format!("{p}/options/devices")
    );
    let graph = |more: Json| json!({ "type": "graph", "device": "d_a", "part": "main", "options": { "capability": "temperature_measurement", "value": "temperature", "more": more } });
    let one = |d: &str| json!({ "device": d, "part": "main", "capability": "temperature_measurement", "value": "temperature" });
    assert!(ok(graph(json!([one("d_b"), one("d_c"), one("d_d")]))).is_ok());
    assert_eq!(at(graph(json!([]))), format!("{p}/options/more"));
    assert_eq!(
        at(graph(json!([one("d_b"), one("d_c"), one("d_d"), one("d_e")]))),
        format!("{p}/options/more")
    );
    assert_eq!(
        at(graph(
            json!([{ "device": "d_b", "capability": "temperature_measurement", "value": "temperature" }])
        )),
        format!("{p}/options/more/0/part")
    );
    assert_eq!(
        at(graph(
            json!([{ "device": "d_b", "part": "main", "capability": "a", "value": "b", "period": "P1D" }])
        )),
        format!("{p}/options/more/0/period")
    );
    // A gauge shows one value.
    assert_eq!(
        at(
            json!({ "type": "gauge", "device": "d_a", "part": "main", "options": { "capability": "a", "value": "b", "more": [one("d_b")] } })
        ),
        format!("{p}/options/more")
    );
}

#[test]
fn the_cards_of_lists_take_what_they_show() {
    for c in [
        json!({ "type": "today" }),
        json!({ "type": "today", "size": "full", "options": { "items": 20 } }),
        json!({ "type": "chores", "device": "d_chores" }),
        json!({ "type": "chores", "size": "full", "device": "d_chores", "options": {} }),
    ] {
        assert!(
            check(&added(c.clone())).is_ok(),
            "{c} {:?}",
            check(&added(c.clone()))
        );
    }
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    assert_eq!(
        at(json!({ "type": "today", "device": "d_x" })),
        format!("{p}/device")
    );
    assert_eq!(
        at(json!({ "type": "today", "place": "p_x" })),
        format!("{p}/place")
    );
    assert_eq!(
        at(json!({ "type": "today", "options": { "items": 21 } })),
        format!("{p}/options/items")
    );
    assert_eq!(at(json!({ "type": "chores" })), format!("{p}/device"));
    assert_eq!(
        at(json!({ "type": "chores", "device": "d_x", "options": { "items": 3 } })),
        format!("{p}/options/items")
    );
}

#[test]
fn a_chat_card_names_its_conversation_and_nothing_else() {
    for c in [
        json!({ "type": "chat", "options": { "conversation": "cv_a" } }),
        json!({ "type": "chat", "size": "wide", "name": "Family", "options": { "conversation": "cv_k3m9q2rt7a4x" } }),
        json!({ "type": "chat", "size": "full", "options": { "conversation": "cv_a" } }),
    ] {
        assert!(
            check(&added(c.clone())).is_ok(),
            "{c} {:?}",
            check(&added(c.clone()))
        );
    }
    let p = "/places/p_living/add/0";
    let with = |k: &str, v: Json| {
        let mut c = json!({ "type": "chat", "options": { "conversation": "cv_a" } });
        c[k] = v;
        c
    };
    let long = format!("cv_{}", "a".repeat(31));
    for (c, field) in [
        (json!({ "type": "chat" }), "options"),
        (json!({ "type": "chat", "options": {} }), "options/conversation"),
        (
            with("options", json!({ "conversation": "a" })),
            "options/conversation",
        ),
        (
            with("options", json!({ "conversation": "cv_" })),
            "options/conversation",
        ),
        (
            with("options", json!({ "conversation": "cv_A" })),
            "options/conversation",
        ),
        (
            with("options", json!({ "conversation": long })),
            "options/conversation",
        ),
        (
            with("options", json!({ "conversation": 7 })),
            "options/conversation",
        ),
        (
            with("options", json!({ "conversation": "cv_a", "items": 3 })),
            "options/items",
        ),
        (with("device", json!("d_x")), "device"),
        (with("place", json!("p_x")), "place"),
        (with("size", json!("small")), "size"),
        (with("tap", json!({ "action": "open" })), "tap"),
        (with("hold", json!({ "action": "open" })), "hold"),
    ] {
        assert_eq!(card_refused(c.clone()).at, format!("{p}/{field}"), "{c}");
    }
}

#[test]
fn the_chat_cards_someone_places_are_those_that_were_not_there() {
    let card = |id: &str, cv: &str| json!({ "id": id, "type": "chat", "options": { "conversation": cv } });
    let before = json!({
        "format": 2,
        "favourites": ["d_lamp", card("c_fav", "cv_a")],
        "pages": [{ "id": "pg_talk", "add": [card("c_page", "cv_b")] }],
        "screens": { "panel": { "favourites": [card("c_wall", "cv_c")] } },
    });
    let at = |doc: &Json, before: Option<&Json>| -> Vec<(String, String)> {
        let mut l: Vec<_> = placed_chats(doc, before)
            .into_iter()
            .map(|c| (c.at, c.conversation))
            .collect();
        l.sort();
        l
    };
    let s = |x: &str| x.to_owned();
    assert_eq!(
        at(&before, None),
        [
            (s("/favourites/1"), s("cv_a")),
            (s("/pages/0/add/0"), s("cv_b")),
            (s("/screens/panel/favourites/0"), s("cv_c")),
        ]
    );
    assert_eq!(at(&before, Some(&before)), []);
    // Moved to another place it is as it was; another conversation, a new
    // card and the same card in another kind of screen's layout are placed.
    let after = json!({
        "format": 2,
        "favourites": [card("c_new", "cv_a")],
        "places": { "p_a/b": { "add": [card("c_fav", "cv_a")], "change": { "c_page": card("c_page", "cv_z") } } },
        "screens": { "phone": { "favourites": [card("c_wall", "cv_c")] } },
    });
    assert_eq!(
        at(&after, Some(&before)),
        [
            (s("/favourites/0"), s("cv_a")),
            (s("/places/p_a~1b/change/c_page"), s("cv_z")),
            (s("/screens/phone/favourites/0"), s("cv_c")),
        ]
    );
}

#[test]
fn an_agenda_card_names_its_calendars_or_a_set_and_no_device() {
    for c in [
        json!({ "type": "agenda" }),
        json!({ "type": "agenda", "size": "large", "options": { "days": 1, "items": 20 } }),
        json!({ "type": "agenda", "options": { "calendars": ["d_family", "holidays:GB-SCT"] } }),
        json!({ "type": "agenda", "options": { "set": "kids", "days": 2 } }),
        json!({ "type": "agenda", "tap": { "action": "page", "page": "kitchen" } }),
    ] {
        assert!(
            check(&added(c.clone())).is_ok(),
            "{c} {:?}",
            check(&added(c.clone()))
        );
    }
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    for (c, field) in [
        (json!({ "type": "agenda", "device": "d_family" }), "device"),
        (json!({ "type": "agenda", "place": "p_x" }), "place"),
        (
            json!({ "type": "agenda", "options": { "days": 3 } }),
            "options/days",
        ),
        (
            json!({ "type": "agenda", "options": { "items": 0 } }),
            "options/items",
        ),
        (
            json!({ "type": "agenda", "options": { "set": "Kids" } }),
            "options/set",
        ),
        (
            json!({ "type": "agenda", "options": { "calendars": ["d_a", "d_a"] } }),
            "options/calendars/1",
        ),
        (
            json!({ "type": "agenda", "options": { "calendars": [""] } }),
            "options/calendars/0",
        ),
        (
            json!({ "type": "agenda", "options": { "week": true } }),
            "options/week",
        ),
    ] {
        assert_eq!(at(c.clone()), format!("{p}/{field}"), "{c}");
    }
    let many: Vec<String> = (0..21).map(|i| format!("d_c{i}")).collect();
    assert_eq!(
        at(json!({ "type": "agenda", "options": { "calendars": many } })),
        format!("{p}/options/calendars")
    );
}

#[test]
fn a_camera_card_names_its_camera_and_a_plan_card_its_floor() {
    for c in [
        json!({ "type": "camera", "device": "d_door" }),
        json!({ "type": "camera", "device": "d_door", "part": "main", "size": "small", "options": {} }),
        json!({ "type": "camera", "device": "d_door", "size": "full", "name": "Front door", "tap": { "action": "open" } }),
        json!({ "type": "plan" }),
        json!({ "type": "plan", "place": "p_ground", "size": "large", "options": {} }),
        json!({ "type": "plan", "place": "p_ground", "size": "full", "name": "Downstairs" }),
    ] {
        assert!(
            check(&added(c.clone())).is_ok(),
            "{c} {:?}",
            check(&added(c.clone()))
        );
    }
    let at = |c: Json| card_refused(c).at;
    let p = "/places/p_living/add/0";
    for (c, field) in [
        (json!({ "type": "camera" }), "device"),
        (
            json!({ "type": "camera", "device": "d_door", "place": "p_hall" }),
            "place",
        ),
        (
            json!({ "type": "camera", "device": "d_door", "options": { "every": 5 } }),
            "options/every",
        ),
        (json!({ "type": "plan", "device": "d_lamp" }), "device"),
        (json!({ "type": "plan", "part": "main" }), "part"),
        (json!({ "type": "plan", "size": "small" }), "size"),
        (json!({ "type": "plan", "size": "wide" }), "size"),
        (
            json!({ "type": "plan", "options": { "floor": "p_ground" } }),
            "options/floor",
        ),
        (
            json!({ "type": "plan", "tap": { "action": "page", "page": "kitchen" } }),
            "tap",
        ),
    ] {
        assert_eq!(at(c.clone()), format!("{p}/{field}"), "{c}");
    }
    // A camera's card may stand in place of the device's own.
    let own = |c: Json| json!({ "format": 2, "places": { "p_hall": { "change": { "d_door": c } } } });
    let camera = own(json!({ "type": "camera", "device": "d_door", "size": "large" }));
    assert!(check(&camera).is_ok(), "{:?}", check(&camera));
    let e = check(&own(json!({ "type": "plan" }))).unwrap_err();
    assert_eq!(e.at, "/places/p_hall/change/d_door/type");
}

#[test]
fn a_look_is_a_theme_an_accent_and_light_or_dark() {
    let look = |l: Json| json!({ "format": 2, "look": l });
    for ok in [
        json!({}),
        json!({ "theme": "night" }),
        json!({ "theme": "ocean", "accent": "#c2410c", "mode": "auto" }),
    ] {
        check(&look(ok)).unwrap();
    }
    // A kind of screen has its own.
    check(&json!({ "format": 2, "screens": { "panel": { "look": { "theme": "night" } } } })).unwrap();
    for (l, at) in [
        (json!({ "theme": "neon" }), "/look/theme"),
        (json!({ "mode": "dim" }), "/look/mode"),
        (json!({ "accent": "#C2410C" }), "/look/accent"),
        (json!({ "accent": "#c24" }), "/look/accent"),
        (json!({ "accent": "red" }), "/look/accent"),
        (json!({ "font": "serif" }), "/look/font"),
        (json!("ocean"), "/look"),
    ] {
        assert_eq!(refused(look(l)).at, at);
    }
}

#[test]
fn a_background_is_a_picture_of_the_home_or_none() {
    let pic = "pic_k3m9q2rtv7c3j5za";
    let doc = |b: Json| json!({ "format": 2, "background": b.clone(), "pages": [{ "id": "garden", "name": "Garden", "background": b }] });
    for ok in [
        Json::Null,
        json!({ "picture": pic }),
        json!({ "picture": pic, "dim": 0, "blur": true }),
        json!({ "picture": pic, "dim": 90 }),
    ] {
        check(&doc(ok)).unwrap();
    }
    for (b, at) in [
        (json!({}), "/background/picture"),
        (json!({ "picture": "pic_short" }), "/background/picture"),
        (
            json!({ "picture": "https://example.org/a.jpg" }),
            "/background/picture",
        ),
        (json!({ "picture": pic, "dim": 91 }), "/background/dim"),
        (json!({ "picture": pic, "blur": 4 }), "/background/blur"),
        (json!({ "picture": pic, "colour": "#fff" }), "/background/colour"),
    ] {
        assert_eq!(refused(doc(b)).at, at);
    }
    let of_page = json!({ "format": 2, "pages": [{ "id": "g", "name": "G", "background": { "dim": 3 } }] });
    assert_eq!(refused(of_page).at, "/pages/0/background/picture");
}

#[test]
fn a_web_card_takes_an_address_that_is_not_the_readers_own_machine() {
    let web = |url: &str| json!({ "type": "web", "options": { "url": url } });
    for ok in [
        "https://example.org",
        "http://192.168.1.20:3000/d/abc?kiosk#top",
        "https://[2001:db8::1]:8443/x",
        "https://localhost.example.org/",
        "https://example.org/a@b",
    ] {
        check(&added(web(ok))).unwrap_or_else(|p| panic!("{ok}: {p:?}"));
    }
    for bad in [
        "",
        "example.org",
        "ftp://example.org",
        "javascript:alert(1)",
        "https://",
        "https:///path",
        "https://amy:secret@example.org/",
        "https://example.org/a b",
        "https://example.org\\@evil.org/",
        "http://localhost:8080/",
        "http://LOCALHOST./",
        "http://hub.localhost/",
        "http://127.0.0.1/",
        "http://127.9.9.9:81/",
        "http://[::1]/",
        "http://[::ffff:127.0.0.1]/",
        "http://0.0.0.0/",
    ] {
        assert_eq!(
            card_refused(web(bad)).at,
            "/places/p_living/add/0/options/url",
            "{bad}"
        );
    }
    let long = format!("https://example.org/{}", "x".repeat(MAX_WEB_URL));
    assert!(card_refused(web(&long)).at.ends_with("/options/url"));
    let mut small = web("https://example.org");
    small["size"] = json!("small");
    assert!(card_refused(small).at.ends_with("/size"));
    let mut tapped = web("https://example.org");
    tapped["tap"] = json!({ "action": "open" });
    assert!(card_refused(tapped).at.ends_with("/tap"));
    assert!(card_refused(json!({ "type": "web" })).at.ends_with("/options"));
}

#[test]
fn a_picture_card_places_devices_values_and_buttons() {
    let card = |items: Json| json!({ "type": "picture", "size": "full", "options": { "picture": "pic_k3m9q2rtv7c3j5za", "items": items } });
    check(&added(card(json!([
        { "x": 0, "y": 100, "device": "d_lamp" },
        { "x": 22.5, "y": 40, "device": "d_lamp", "part": "main", "name": "Lamp", "icon": "bulb", "tap": { "action": "open" } },
        { "x": 61, "y": 18, "device": "d_climate", "part": "main", "capability": "temperature_measurement", "value": "temperature" },
        { "x": 90, "y": 92, "name": "Bedtime", "tap": { "action": "run", "routine": "good_night" } }
    ]))))
    .unwrap();
    for (item, at) in [
        (json!({ "x": 1, "y": 101, "device": "d_a" }), "/y"),
        (json!({ "x": -1, "y": 1, "device": "d_a" }), "/x"),
        (json!({ "y": 1, "device": "d_a" }), "/x"),
        (json!({ "x": 1, "y": 1 }), ""),
        (
            json!({ "x": 1, "y": 1, "tap": { "action": "open" } }),
            "/tap/action",
        ),
        (
            json!({ "x": 1, "y": 1, "part": "main", "tap": { "action": "page", "page": "a" } }),
            "/device",
        ),
        (
            json!({ "x": 1, "y": 1, "device": "d_a", "capability": "onoff", "value": "on" }),
            "/part",
        ),
        (
            json!({ "x": 1, "y": 1, "device": "d_a", "part": "main", "value": "on" }),
            "/capability",
        ),
        (
            json!({ "x": 1, "y": 1, "device": "d_a", "colour": "red" }),
            "/colour",
        ),
    ] {
        assert_eq!(
            card_refused(card(json!([item]))).at,
            format!("/places/p_living/add/0/options/items/0{at}")
        );
    }
    let many: Vec<Json> = (0..=MAX_PICTURE_ITEMS)
        .map(|_| json!({ "x": 1, "y": 1, "device": "d_a" }))
        .collect();
    assert!(card_refused(card(json!(many))).at.ends_with("/options/items"));
    let mut wide = card(json!([]));
    wide["size"] = json!("wide");
    assert!(card_refused(wide).at.ends_with("/size"));
}

#[test]
fn a_marketplace_card_names_its_item_its_devices_and_settings() {
    let card = |o: Json| json!({ "type": "marketplace", "size": "small", "options": o });
    check(&added(card(json!({
        "item": "amy-b.big_dial",
        "devices": { "value": [{ "device": "d_climate", "part": "main" }, { "device": "d_other" }] },
        "settings": { "colour": "#1769b5", "ticks": true, "least": -4.5, "title": "" }
    }))))
    .unwrap();
    check(&added(card(json!({ "item": "my_home.big_dial" })))).unwrap();
    let nine: Map<String, Json> = (0..9)
        .map(|i| (format!("s{i}"), json!([{ "device": "d_a" }])))
        .collect();
    for (o, at) in [
        (json!({}), "/item"),
        (json!({ "item": "big_dial" }), "/item"),
        (json!({ "item": "../a.b" }), "/item"),
        (
            json!({ "item": "amy.dial", "devices": { "Value": [{ "device": "d_a" }] } }),
            "/devices/Value",
        ),
        (
            json!({ "item": "amy.dial", "devices": { "value": [] } }),
            "/devices/value",
        ),
        (
            json!({ "item": "amy.dial", "devices": { "value": [{ "part": "main" }] } }),
            "/devices/value/0/device",
        ),
        (json!({ "item": "amy.dial", "devices": nine }), "/devices"),
        (
            json!({ "item": "amy.dial", "settings": { "a": [1] } }),
            "/settings/a",
        ),
        (
            json!({ "item": "amy.dial", "settings": { "a": "x".repeat(MAX_SETTING_TEXT + 1) } }),
            "/settings/a",
        ),
        (json!({ "item": "amy.dial", "html": "<b>" }), "/html"),
    ] {
        assert_eq!(
            card_refused(card(o)).at,
            format!("/places/p_living/add/0/options{at}")
        );
    }
}
