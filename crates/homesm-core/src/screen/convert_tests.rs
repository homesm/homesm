//! Converting format 1, with documents shaped like a real home's (three
//! rooms, a three-way plug, a forecast, a thermostat; favourites, a room
//! moved first, a tile moved, hidden tiles, cards, pages): the converted
//! layers show what the old documents showed, keep only what differs from
//! the screen below, and let the rest arrange itself.

use std::collections::BTreeMap;

use homesm_protocol as proto;

use super::*;
use crate::model::{Person, Rights};

fn place(id: &str, name: &str, kind: &str, parent: Option<&str>, order: i64) -> Place {
    Place {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        parent: parent.map(Into::into),
        order,
        icon: None,
        home: "p_home".into(),
    }
}

fn dev(id: &str, name: &str, place: &str, parts: &[(&str, &[&str])]) -> DeviceRec {
    let parts = parts
        .iter()
        .map(|(p, caps)| proto::Part::new(*p, caps.iter().map(|c| proto::PartCapability::new(c)).collect()))
        .collect();
    DeviceRec {
        id: id.into(),
        home: "p_home".into(),
        module: "m".into(),
        module_device: id.into(),
        name: name.into(),
        kind: "other".into(),
        kind_declared_by: None,
        place: Some(place.into()),
        hidden: false,
        added: 0,
        info: proto::Device::new(
            id,
            vec![proto::Identifier::new("mac", id)],
            proto::Availability::Online,
            parts,
        ),
        parts: BTreeMap::new(),
        last_events: BTreeMap::new(),
        helper: None,
        icon: None,
        part_map: BTreeMap::new(),
        replacements: Vec::new(),
        firmware_run: None,
        person: None,
        waiting: None,
        part_of: None,
    }
}

fn person(id: &str, home: Right) -> Person {
    let rights = Rights {
        home,
        ..Rights::default()
    };
    Person {
        id: id.into(),
        name: id.into(),
        user: Some(id.into()),
        rights: rights.clone(),
        own: rights,
        region: Default::default(),
        second_step: false,
        colour: None,
        kids_name: None,
    }
}

/// Three rooms, fourteen devices, as on a hub at home.
fn home() -> Model {
    let mut m = Model::default();
    for p in [
        place("p_home", "Home", "home", None, 0),
        place("p_living", "Living room", "room", Some("p_home"), 1),
        place("p_kitchen", "Kitchen", "room", Some("p_home"), 2),
        place("p_bedroom", "Bedroom", "room", Some("p_home"), 3),
    ] {
        m.places.insert(p.id.clone(), p);
    }
    let light: &[&str] = &["onoff", "level"];
    for d in [
        dev("d_ceiling", "Ceiling light", "p_living", &[("main", light)]),
        dev(
            "d_tv",
            "TV plug",
            "p_living",
            &[("main", &["onoff", "power_measurement"])],
        ),
        dev(
            "d_climate",
            "Temperature sensor",
            "p_living",
            &[(
                "main",
                &["temperature_measurement", "humidity_measurement", "battery"],
            )],
        ),
        dev(
            "d_strip",
            "LED strip",
            "p_living",
            &[("main", &["onoff", "level", "colour"])],
        ),
        dev(
            "d_wled",
            "A1-SLWF-09",
            "p_living",
            &[("main", &["onoff", "level", "light_effect"])],
        ),
        dev(
            "d_weather",
            "Weather",
            "p_living",
            &[("now", &["weather"]), ("hours", &["weather"])],
        ),
        dev(
            "d_plugs",
            "E22x4",
            "p_kitchen",
            &[
                ("left", &["onoff"]),
                ("middle", &["onoff"]),
                ("right", &["onoff", "power_measurement"]),
            ],
        ),
        dev("d_kettle", "Kettle", "p_kitchen", &[("main", &["onoff"])]),
        dev(
            "d_radiator",
            "Radiator",
            "p_kitchen",
            &[("main", &["thermostat", "temperature_measurement"])],
        ),
        dev(
            "d_door",
            "Back door",
            "p_kitchen",
            &[("main", &["contact", "battery"])],
        ),
        dev("d_bed_lamp", "Bedside lamp", "p_bedroom", &[("main", light)]),
        dev(
            "d_snzb",
            "SNZB-02P",
            "p_bedroom",
            &[("main", &["temperature_measurement", "humidity_measurement"])],
        ),
        dev("d_blind", "Blind", "p_bedroom", &[("main", &["window_covering"])]),
        dev(
            "d_speaker",
            "Speaker",
            "p_bedroom",
            &[("main", &["media_playback", "volume"])],
        ),
    ] {
        m.devices.insert(d.id.clone(), d);
    }
    m.people
        .insert("u_amy".into(), person("u_amy", Right::Administer));
    m.people.insert("u_bo".into(), person("u_bo", Right::Control));
    m.people.insert("u_mia".into(), person("u_mia", Right::None));
    m
}

/// The home's arrangement as the web UI wrote it before layers: the living
/// room's whole list written on its first change (its automatic cards
/// with it), the kettle moved first in the kitchen, the kitchen first.
fn home_doc() -> Json {
    let d = |id: &str| json!({ "device": id });
    json!({
        "format": 1,
        "favourites": [d("d_ceiling"), { "device": "d_plugs", "part": "left" }],
        "room_order": ["p_kitchen", "p_living", "p_bedroom"],
        "badges": ["people", "weather", "alerts"],
        "rooms": {
            "p_living": {
                "cards": [
                    { "type": "text", "size": "full", "options": { "text": "Living room", "style": "heading" } },
                    { "type": "device", "device": "d_wled" },
                    { "type": "device", "device": "d_ceiling", "size": "wide", "name": "Ceiling" },
                    { "type": "device", "device": "d_strip" },
                    { "type": "device", "device": "d_climate" },
                    { "type": "graph", "device": "d_climate", "part": "main", "options": { "capability": "temperature_measurement", "value": "temperature", "period": "P3D" } },
                    { "type": "device", "device": "d_tv" },
                    { "type": "forecast", "device": "d_weather" }
                ],
                "order": [d("d_wled"), d("d_ceiling"), d("d_strip"), d("d_climate"), d("d_tv"), d("d_weather")],
                "hidden": [d("d_strip")]
            },
            "p_kitchen": {
                "order": [d("d_kettle"), d("d_door"), { "device": "d_plugs", "part": "left" }, { "device": "d_plugs", "part": "middle" }, { "device": "d_plugs", "part": "right" }, d("d_radiator")]
            }
        },
        "pages": [{ "id": "morning", "name": "Morning", "tiles": [d("d_kettle")], "cards": [
            { "type": "button", "options": { "routine": "good_morning" } },
            { "type": "device", "device": "d_kettle" },
            { "type": "forecast", "device": "d_weather", "options": { "view": "hours", "count": 6 } }
        ] }]
    })
}

/// Amy's own, made by her first change as a copy of the home's: the TV
/// moved first, the graph removed, a note added, the bedroom hidden, the
/// kettle a favourite too, the page renamed and one of her own.
fn amy_doc() -> Json {
    let mut doc = home_doc();
    let d = |id: &str| json!({ "device": id });
    doc["favourites"].as_array_mut().unwrap().push(d("d_kettle"));
    doc["hidden_rooms"] = json!(["p_bedroom"]);
    let living = &mut doc["rooms"]["p_living"];
    let mut cards = living["cards"].as_array().unwrap().clone();
    cards.retain(|c| c["type"] != "graph");
    let tv = cards.remove(5);
    cards.insert(0, tv);
    cards.push(
        json!({ "type": "text", "size": "wide", "options": { "text": "The blind closes at sunset." } }),
    );
    living["cards"] = json!(cards);
    living["order"] = json!([
        d("d_tv"),
        d("d_wled"),
        d("d_ceiling"),
        d("d_strip"),
        d("d_climate"),
        d("d_weather")
    ]);
    doc["pages"][0]["name"] = json!("Mornings");
    doc["pages"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "evening", "name": "Evening", "tiles": [d("d_bed_lamp")] }));
    doc
}

/// What a screen shows, comparably: the automatic card written out, a
/// card's own id left out, hidden pages and hidden cards of a layer below
/// left out (format 1 had no such cards: they were removed). A device's
/// hidden card is kept with its mark, as both show it while arranging.
fn shown(v: &View, g: &Generated) -> Json {
    let list = |place: &str, items: &[Item]| -> Json {
        items
            .iter()
            .filter(|x| x.tile.is_some() || !x.hidden)
            .map(|x| {
                let card = x
                    .card
                    .clone()
                    .or_else(|| g.tile(place, &x.id).map(|t| t.auto.clone()))
                    .map(|c| without_id(&c));
                json!([x.tile.as_ref().map(|_| x.id.clone()), card, x.hidden])
            })
            .collect()
    };
    let mut places: BTreeMap<String, Json> = BTreeMap::new();
    for (k, items) in &v.places {
        places.insert(k.clone(), list(k, items));
    }
    json!({
        "favourites": v.favourites,
        "status_lines": v.status_lines,
        "badges": v.badges,
        "groups": v.groups.iter().map(|gr| gr.iter().map(|x| json!([x.id, x.hidden])).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "places": places,
        "pages": v.pages.iter().filter(|p| !p.hidden).map(|p| json!({ "id": p.id, "name": p.name, "icon": p.icon, "cards": list("", &p.cards) })).collect::<Vec<_>>(),
    })
}

/// Whether the converted layers show what the old document showed.
fn same_screen(old: &Json, layers: &[Json], g: &Generated) {
    let doc_places: Vec<&str> = old
        .get("rooms")
        .and_then(Json::as_object)
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut places: Vec<&str> = named_places(layers, &doc_places);
    places.extend(g.sections.keys().map(String::as_str));
    places.sort();
    places.dedup();
    let before = shown(&render_v1(old, g, &places), g);
    let after = shown(&merge(layers, g, &places), g);
    assert_eq!(before, after, "\nlayers: {}", Json::Array(layers.to_vec()));
    for l in layers {
        assert!(super::super::check(l).is_ok(), "{:?} {l}", super::super::check(l));
    }
}

#[test]
fn the_homes_arrangement_converts_without_loss_and_keeps_only_what_differs() {
    let m = home();
    let g = Generated::of(&m, "p_home");
    let doc = home_doc();
    let layer = convert(&doc, &[], &g, true);
    same_screen(&doc, std::slice::from_ref(&layer), &g);
    // The kitchen keeps one move: the kettle, first. The door, the plugs
    // and the radiator stay in their automatic order.
    assert_eq!(
        layer["places"]["p_kitchen"],
        json!({ "move": [{ "id": "d_kettle" }] }),
        "{layer}"
    );
    // The living room: the ceiling's card changed, the heading and the
    // graph added, the strip hidden; the automatic cards written with the
    // whole list are not kept.
    let living = &layer["places"]["p_living"];
    assert_eq!(
        living["change"],
        json!({ "d_ceiling": { "type": "device", "device": "d_ceiling", "size": "wide", "name": "Ceiling" } })
    );
    assert_eq!(living["add"].as_array().unwrap().len(), 2);
    assert_eq!(living["hide"], json!(["d_strip"]));
    // The rooms: the kitchen first, the rest as they come.
    assert_eq!(layer["rooms"], json!({ "move": [{ "id": "p_kitchen" }] }));
    assert_eq!(layer["favourites"], json!(["d_ceiling", "d_plugs/left"]));
    assert_eq!(layer["badges"], json!(["people", "weather", "alerts"]));
    assert!(layer.get("status_lines").is_none());
    // The page, new: its cards added in order.
    assert_eq!(layer["pages"][0]["add"].as_array().unwrap().len(), 3);
    assert!(layer.get("page_order").is_none());
    // An arrangement that names only what is automatic leaves nothing.
    let auto = json!({ "format": 1, "rooms": { "p_bedroom": { "order": [{ "device": "d_bed_lamp" }, { "device": "d_blind" }, { "device": "d_snzb" }, { "device": "d_speaker" }], "cards": [
        { "type": "device", "device": "d_bed_lamp" }, { "type": "device", "device": "d_blind" }, { "type": "device", "device": "d_snzb" }, { "type": "media", "device": "d_speaker" }
    ] } } });
    let mut auto_media = auto.clone();
    auto_media["rooms"]["p_bedroom"]["cards"][3] = json!({ "type": "device", "device": "d_speaker" });
    assert_eq!(convert(&auto_media, &[], &g, true), json!({ "format": 2 }));
    // A player shown as a player is a change of its own.
    let l = convert(&auto, &[], &g, true);
    assert_eq!(
        l["places"]["p_bedroom"],
        json!({ "change": { "d_speaker": { "type": "media", "device": "d_speaker" } } })
    );
    same_screen(&auto, &[l], &g);
}

#[test]
fn a_persons_copy_converts_to_their_changes_over_the_homes() {
    let m = home();
    let g = Generated::of(&m, "p_home");
    let home_layer = convert(&home_doc(), &[], &g, true);
    let doc = amy_doc();
    let amy = convert(
        &doc,
        std::slice::from_ref(&home_layer),
        &g,
        sees_all(&m, "u_amy", "p_home"),
    );
    same_screen(&doc, &[home_layer.clone(), amy.clone()], &g);
    // The home's cards are the home's: nothing of them is copied.
    let living = &amy["places"]["p_living"];
    assert_eq!(living["add"].as_array().unwrap().len(), 1, "{amy}");
    assert_eq!(living["add"][0]["options"]["text"], "The blind closes at sunset.");
    assert!(living.get("change").is_none(), "{amy}");
    // The graph she removed is hidden for her, the TV moved first.
    let graph = home_layer["places"]["p_living"]["add"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["type"] == "graph")
        .unwrap()["id"]
        .clone();
    assert_eq!(living["hide"], json!([graph]));
    assert_eq!(living["move"][0], json!({ "id": "d_tv" }));
    // The kitchen and the order of rooms are the home's: not in her layer.
    assert!(amy["places"].get("p_kitchen").is_none());
    assert_eq!(amy["rooms"], json!({ "hide": ["p_bedroom"] }));
    assert!(amy.get("badges").is_none());
    assert_eq!(
        amy["favourites"],
        json!(["d_ceiling", "d_plugs/left", "d_kettle"])
    );
    // The page renamed, and one of her own.
    assert_eq!(
        amy["pages"],
        json!([{ "id": "morning", "name": "Mornings" }, { "id": "evening", "name": "Evening", "add": [amy["pages"][1]["add"][0].clone()] }])
    );
    // A copy with no change of her own is no layer at all.
    assert_eq!(
        convert(&home_doc(), std::slice::from_ref(&home_layer), &g, true),
        json!({ "format": 2 })
    );
}

#[test]
fn after_converting_a_room_keeps_arranging_itself() {
    let mut m = home();
    let g = Generated::of(&m, "p_home");
    let layer = convert(&home_doc(), &[], &g, true);
    // A new plug in the kitchen: with format 1 it went last; now it takes
    // its place by name among the devices nobody moved.
    m.devices.insert(
        "d_fridge".into(),
        dev("d_fridge", "Fridge", "p_kitchen", &[("main", &["onoff"])]),
    );
    let g = Generated::of(&m, "p_home");
    let v = merge(std::slice::from_ref(&layer), &g, &["p_kitchen"]);
    let ids: Vec<&str> = v.places["p_kitchen"].iter().map(|x| x.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "d_kettle",
            "d_door",
            "d_plugs/left",
            "d_plugs/middle",
            "d_plugs/right",
            "d_fridge",
            "d_radiator"
        ]
    );
    // The kettle's move follows nothing: when the door goes, it stays first.
    m.devices.remove("d_door");
    let g = Generated::of(&m, "p_home");
    let v = merge(&[layer], &g, &["p_kitchen"]);
    assert_eq!(v.places["p_kitchen"][0].id, "d_kettle");
}

#[test]
fn names_every_browser_may_sort_otherwise_keep_the_whole_order() {
    let mut m = home();
    m.devices.insert(
        "d_zarnica".into(),
        dev("d_zarnica", "Žarnica", "p_bedroom", &[("main", &["onoff"])]),
    );
    m.devices.insert(
        "d_lamp2".into(),
        dev("d_lamp2", "Bedside lamp", "p_bedroom", &[("main", &["onoff"])]),
    );
    let g = Generated::of(&m, "p_home");
    assert!(!g.sections["p_bedroom"].sure);
    assert!(g.sections["p_kitchen"].sure);
    let d = |id: &str| json!({ "device": id });
    let doc = json!({ "format": 1, "rooms": { "p_bedroom": { "order": [d("d_blind"), d("d_zarnica"), d("d_speaker")] } } });
    let layer = convert(&doc, &[], &g, true);
    same_screen(&doc, std::slice::from_ref(&layer), &g);
    // What the old order named goes first, one after another, from the last.
    assert_eq!(
        layer["places"]["p_bedroom"]["move"],
        json!([{ "id": "d_speaker" }, { "id": "d_zarnica" }, { "id": "d_blind" }])
    );
}

#[test]
fn someone_who_does_not_see_every_device_keeps_their_whole_order() {
    let m = home();
    let g = Generated::of(&m, "p_home");
    assert!(sees_all(&m, "u_bo", "p_home"));
    assert!(!sees_all(&m, "u_mia", "p_home"));
    assert!(!sees_all(&m, "u_nobody", "p_home"));
    let d = |id: &str| json!({ "device": id });
    let doc = json!({ "format": 1, "rooms": { "p_kitchen": { "order": [d("d_kettle"), d("d_door")] } } });
    let mia = convert(&doc, &[], &g, false);
    same_screen(&doc, std::slice::from_ref(&mia), &g);
    assert_eq!(
        mia["places"]["p_kitchen"]["move"],
        json!([{ "id": "d_door" }, { "id": "d_kettle" }])
    );
}

#[test]
fn a_person_who_never_changed_a_room_the_home_changed_sees_it_as_before() {
    let m = home();
    let g = Generated::of(&m, "p_home");
    let home_layer = convert(&home_doc(), &[], &g, true);
    // Bo's arrangement is older than the home's: it names only the bedroom.
    let doc = json!({ "format": 1, "rooms": { "p_bedroom": { "hidden": [{ "device": "d_blind" }] } }, "pages": [] });
    let bo = convert(&doc, std::slice::from_ref(&home_layer), &g, true);
    same_screen(&doc, &[home_layer, bo.clone()], &g);
    // The living room as generated: the home's cards hidden, the ceiling's
    // automatic card again, the strip shown, the order undone.
    let living = &bo["places"]["p_living"];
    assert_eq!(
        living["change"]["d_ceiling"],
        json!({ "type": "device", "device": "d_ceiling" })
    );
    assert_eq!(living["show"], json!(["d_strip"]));
    assert_eq!(living["hide"].as_array().unwrap().len(), 2);
    assert_eq!(bo["page_order"], json!({ "hide": ["morning"] }));
    assert_eq!(
        bo["badges"],
        json!(["mode", "people", "alarm", "weather", "energy", "alerts"])
    );
    assert_eq!(bo["favourites"], json!([]));
}

#[test]
fn floors_and_rooms_in_them_convert_per_floor() {
    let mut m = home();
    m.places.insert(
        "p_ground".into(),
        place("p_ground", "Ground floor", "floor", Some("p_home"), 1),
    );
    m.places.insert(
        "p_up".into(),
        place("p_up", "Upstairs", "floor", Some("p_home"), 2),
    );
    for (r, f) in [
        ("p_living", "p_ground"),
        ("p_kitchen", "p_ground"),
        ("p_bedroom", "p_up"),
    ] {
        m.places.get_mut(r).unwrap().parent = Some(f.into());
    }
    m.places.insert(
        "p_office".into(),
        place("p_office", "Office", "room", Some("p_up"), 0),
    );
    m.devices.insert(
        "d_desk".into(),
        dev("d_desk", "Desk", "p_up", &[("main", &["onoff"])]),
    );
    let g = Generated::of(&m, "p_home");
    assert_eq!(g.floors, ["p_ground", "p_up"]);
    let doc = json!({ "format": 1, "room_order": ["p_bedroom", "p_kitchen", "p_living"], "hidden_rooms": ["p_office"],
        "rooms": { "p_up": { "cards": [{ "type": "text", "options": { "text": "Upstairs" } }] } } });
    let layer = convert(&doc, &[], &g, true);
    same_screen(&doc, std::slice::from_ref(&layer), &g);
    assert_eq!(
        layer["rooms"],
        json!({ "move": [{ "id": "p_kitchen" }, { "id": "p_bedroom" }], "hide": ["p_office"] })
    );
}

#[test]
fn the_fewest_moves_make_any_order() {
    let base: Vec<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    // Every order of five: the moves make it, and as few as can.
    let mut orders: Vec<Vec<String>> = vec![vec![]];
    for _ in 0..base.len() {
        orders = orders
            .into_iter()
            .flat_map(|o| {
                base.iter()
                    .filter(|x| !o.contains(x))
                    .map(|x| {
                        let mut n = o.clone();
                        n.push(x.clone());
                        n
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
    }
    assert_eq!(orders.len(), 120);
    for target in &orders {
        let moves = fewest_moves(&base, target);
        let mut list: Vec<Item> = base.iter().map(|x| Item::of_id(x)).collect();
        apply_order(&mut list, &json!({ "move": moves }));
        let got: Vec<&str> = list.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(
            got,
            target.iter().map(String::as_str).collect::<Vec<_>>(),
            "{moves:?}"
        );
        // The longest run in order stays put.
        let pos: Vec<usize> = target
            .iter()
            .map(|x| base.iter().position(|b| b == x).unwrap())
            .collect();
        let mut best = vec![1; pos.len()];
        for i in 0..pos.len() {
            for j in 0..i {
                if pos[j] < pos[i] {
                    best[i] = best[i].max(best[j] + 1);
                }
            }
        }
        assert_eq!(moves.len(), base.len() - best.iter().max().unwrap());
    }
    // What the target leaves out stays; what the base lacks is passed over.
    let moves = fewest_moves(&base, &["c".into(), "x".into(), "a".into()]);
    assert_eq!(moves, vec![json!({ "id": "c" })]);
}

#[test]
fn plain_names_are_sure_and_others_not() {
    assert_eq!(sure_cmp("Lamp 2", "Lamp 10"), Some(Ordering::Less));
    assert_eq!(sure_cmp("Lamp 2", "Lamp2"), Some(Ordering::Less));
    assert_eq!(sure_cmp("TV plug", "Temperature sensor"), Some(Ordering::Greater));
    assert_eq!(sure_cmp("SNZB-02P", "Speaker"), Some(Ordering::Less));
    assert_eq!(sure_cmp("Plug-1", "Plug 1"), Some(Ordering::Greater));
    assert_eq!(sure_cmp("Desk", "desk"), None);
    assert_eq!(sure_cmp("Lamp 01", "Lamp 1"), None);
    assert_eq!(sure_cmp("Plug-1", "Plug.1"), None);
    assert_eq!(sure_cmp("Čaj", "Cesta"), None);
    assert_eq!(sure_cmp("Лампа", "Lamp"), None);
    assert_eq!(sure_cmp("Lamp", "Lamp shade"), Some(Ordering::Less));
    // The core's own order is total, whatever the names.
    let mut names = vec!["b", "Čaj", "a 10", "a 9", "A", "a", "Лампа", "x-1", "x.1", "x 1"];
    names.sort_by(|a, b| name_cmp(a, b));
    let mut again = names.clone();
    again.reverse();
    again.sort_by(|a, b| name_cmp(a, b));
    assert_eq!(names, again);
}

#[test]
fn tiles_and_automatic_cards_follow_the_ui() {
    let m = home();
    let g = Generated::of(&m, "p_home");
    let ids = |p: &str| g.sections[p].tiles.iter().map(Tile::id).collect::<Vec<_>>();
    assert_eq!(
        ids("p_living"),
        ["d_wled", "d_ceiling", "d_strip", "d_climate", "d_tv", "d_weather"]
    );
    assert_eq!(
        ids("p_kitchen"),
        [
            "d_door",
            "d_plugs/left",
            "d_plugs/middle",
            "d_plugs/right",
            "d_kettle",
            "d_radiator"
        ]
    );
    let auto = |p: &str, id: &str| g.tile(p, id).unwrap().auto.clone();
    assert_eq!(
        auto("p_living", "d_weather"),
        json!({ "type": "forecast", "device": "d_weather" })
    );
    assert_eq!(
        auto("p_kitchen", "d_radiator"),
        json!({ "type": "thermostat", "device": "d_radiator" })
    );
    assert_eq!(
        auto("p_kitchen", "d_plugs/middle"),
        json!({ "type": "device", "device": "d_plugs", "part": "middle" })
    );
    // A room shows the places inside it too.
    let mut m = home();
    m.places.insert(
        "p_corner".into(),
        place("p_corner", "Reading corner", "area", Some("p_living"), 0),
    );
    m.devices.insert(
        "d_reading".into(),
        dev("d_reading", "Armchair lamp", "p_corner", &[("main", &["onoff"])]),
    );
    let g = Generated::of(&m, "p_home");
    assert_eq!(g.sections["p_living"].tiles.last().unwrap().id(), "d_reading");
}

#[test]
fn stored_layers_are_upgraded_together_the_homes_first() {
    let m = home();
    let rows = vec![
        Stored {
            home: "p_home".into(),
            owner: "home".into(),
            doc: home_doc(),
        },
        Stored {
            home: "p_home".into(),
            owner: "person:u_amy".into(),
            doc: amy_doc(),
        },
        Stored {
            home: "p_home".into(),
            owner: "person:u_bo".into(),
            doc: json!({ "format": 2, "places": { "p_x": { "hide": ["d_x"] } } }),
        },
        Stored {
            home: "p_home".into(),
            owner: "person:u_mia".into(),
            doc: json!({ "format": 1, "rooms": [] }),
        },
    ];
    let done = upgrade(&rows, &m);
    // Amy's goes over the home's as converted; Bo's is of format 2 already;
    // Mia's does not read as format 1 and stays as it was.
    assert_eq!(
        done.iter().map(|(_, o, _)| o.as_str()).collect::<Vec<_>>(),
        ["home", "person:u_amy"]
    );
    let home_layer: Json = serde_json::from_str(&done[0].2).unwrap();
    let amy: Json = serde_json::from_str(&done[1].2).unwrap();
    same_screen(&amy_doc(), &[home_layer, amy], &Generated::of(&m, "p_home"));
}

#[test]
fn the_core_converts_what_it_holds_and_leaves_the_rest() {
    let m = home();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE screen (home TEXT, owner TEXT, document TEXT, changed INTEGER, PRIMARY KEY (home, owner));")
        .unwrap();
    let put = |owner: &str, doc: &Json| {
        conn.execute(
            "INSERT INTO screen VALUES ('p_home', ?1, ?2, 1)",
            params![owner, doc.to_string()],
        )
        .unwrap();
    };
    put("person:u_amy", &amy_doc());
    put("home", &home_doc());
    put("person:u_bo", &json!({ "format": 2 }));
    assert_eq!(upgrade_stored(&conn, &m).unwrap(), 2);
    let read = |owner: &str| -> Json {
        let t: String = conn
            .query_row("SELECT document FROM screen WHERE owner = ?1", [owner], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str(&t).unwrap()
    };
    let (home_layer, amy) = (read("home"), read("person:u_amy"));
    assert_eq!(read("person:u_bo"), json!({ "format": 2 }));
    same_screen(&amy_doc(), &[home_layer, amy], &Generated::of(&m, "p_home"));
    // Nothing of format 1 is left: a second start converts nothing.
    assert_eq!(upgrade_stored(&conn, &m).unwrap(), 0);
}

#[test]
fn a_home_brought_in_keeps_its_cards_of_parts() {
    let ids: crate::moving::Ids = [
        ("d_plugs".to_owned(), "d_plugs_2".to_owned()),
        ("p_kitchen".to_owned(), "p_kitchen_2".to_owned()),
    ]
    .into_iter()
    .collect();
    let mut doc = json!({ "format": 2, "favourites": ["d_plugs/left", "d_plugs"], "places": { "p_kitchen": {
        "change": { "d_plugs/left": { "type": "device", "device": "d_plugs", "part": "left" } },
        "move": [{ "id": "d_plugs/right", "after": "d_plugs" }]
    } } });
    crate::moving::translate(&mut doc, &ids);
    assert_eq!(
        doc,
        json!({ "format": 2, "favourites": ["d_plugs_2/left", "d_plugs_2"], "places": { "p_kitchen_2": {
        "change": { "d_plugs_2/left": { "type": "device", "device": "d_plugs_2", "part": "left" } },
        "move": [{ "id": "d_plugs_2/right", "after": "d_plugs_2" }]
    } } })
    );
}
