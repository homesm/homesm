//! Menus and presets (A46): what administrators leave out of a person's
//! menu, the most specific winning (turned off for them, a preset of theirs
//! given to them or to a group they are in, through an inner group too,
//! everyone's), with the first reason; the person's own choice for every
//! screen and each kind, every field left out staying as it is, and two
//! choices sent together both kept; the shape of what is taken, null only
//! for a kind of screen; presets, everyone's setting and one person's made,
//! changed, recorded and undone; what home.db holds read back as memory has
//! it; a group, a person or a membership gone with what named them, a
//! membership also while its home's administrators write for the person;
//! the topic `menu` to whom it may concern; through the API as the program
//! serves it.

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::events::Event;
use crate::groups::Group;
use crate::model::{FIRST_HOME, Right, Rights};

fn preset(id: &str, menu: &[&str], groups: &[&str], people: &[&str]) -> Preset {
    Preset {
        id: id.into(),
        home: FIRST_HOME.into(),
        name: id.into(),
        menu: menu.iter().map(|x| (*x).to_owned()).collect(),
        settings: Vec::new(),
        home_screen: Vec::new(),
        groups: groups.iter().map(|x| (*x).to_owned()).collect(),
        people: people.iter().map(|x| (*x).to_owned()).collect(),
        made: 0,
    }
}

fn ids(l: &[&str]) -> Vec<String> {
    l.iter().map(|x| (*x).to_owned()).collect()
}

fn groups_of_guests() -> Groups {
    let mut g = Groups::default();
    for (id, parent) in [
        ("g_guests", None),
        ("g_weekend", Some("g_guests")),
        ("g_other", None),
    ] {
        g.by_id.insert(
            id.into(),
            Group {
                id: id.into(),
                home: FIRST_HOME.into(),
                preset: None,
                name: Some(id.into()),
                rights: Rights::default(),
                role: homesm_rules::Role::Visitor,
                made: 0,
                parent: parent.map(Into::into),
            },
        );
    }
    g.set(FIRST_HOME, "u_petra", &["g_weekend".to_owned()]);
    g.set(FIRST_HOME, "u_amy", &["g_other".to_owned()]);
    g
}

#[test]
fn a_preset_holds_for_everyone_in_its_group_and_the_groups_inside() {
    let g = groups_of_guests();
    let mut m = Menus::default();
    for x in [
        preset("mp_guests", &["plan"], &["g_guests"], &[]),
        preset("mp_amy", &["networks"], &[], &["u_amy"]),
    ] {
        m.presets.insert(x.id.clone(), x);
    }
    let ids = |l: Vec<&Preset>| l.into_iter().map(|x| x.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(m.of(&g, FIRST_HOME, "u_petra")),
        ["mp_guests"],
        "through Weekend guests"
    );
    assert_eq!(ids(m.of(&g, FIRST_HOME, "u_amy")), ["mp_amy"], "given to her");
    assert!(
        m.of(&g, "p_flat", "u_amy").is_empty(),
        "another home's presets are its own"
    );
    m.group_gone("g_guests");
    assert!(m.of(&g, FIRST_HOME, "u_petra").is_empty());
    m.person_gone("u_amy");
    assert!(m.of(&g, FIRST_HOME, "u_amy").is_empty());
}

#[test]
fn the_most_specific_wins_and_the_first_reason_is_given() {
    const { assert!(MAX_LEFT_OUT == 704) };
    let g = groups_of_guests();
    let mut m = Menus::default();
    let mut early = preset(
        "mp_simple",
        &["plan", "devices", "automation"],
        &["g_guests"],
        &[],
    );
    early.made = 1;
    let mut late = preset("mp_late", &["devices", "lists", "calendar"], &[], &["u_petra"]);
    late.made = 2;
    let other = preset("mp_other", &["chat"], &[], &["u_amy"]);
    for x in [late, early, other] {
        m.presets.insert(x.id.clone(), x);
    }
    // Settings is never left out, even were a list to name it.
    m.everyone.insert(
        FIRST_HOME.into(),
        ids(&["automation", "places", "plan", "settings"]),
    );
    m.for_person.insert(
        (FIRST_HOME.into(), "u_petra".into()),
        ForPerson {
            shown: ids(&["automation", "lists"]),
            hidden: ids(&["people", "plan", "settings"]),
        },
    );
    let by = |p: &str| -> Vec<(String, By)> {
        m.left_out(&g, FIRST_HOME, p)
            .into_iter()
            .map(|x| (x.id, x.by))
            .collect()
    };
    let pre = |id: &str| By::Preset(id.into());
    assert_eq!(
        by("u_petra"),
        vec![
            ("people".into(), By::Person),
            ("plan".into(), By::Person),
            ("devices".into(), pre("mp_simple")),
            ("calendar".into(), pre("mp_late")),
            ("places".into(), By::Everyone),
        ],
        "turned off for her first; the preset made first; turned on for her wins over both"
    );
    assert_eq!(
        by("u_amy"),
        vec![
            ("chat".into(), pre("mp_other")),
            ("automation".into(), By::Everyone),
            ("places".into(), By::Everyone),
            ("plan".into(), By::Everyone),
        ],
        "everyone's, administrators' too"
    );
    assert!(by("u_bob").len() == 3, "no preset of his: everyone's alone");
    assert!(
        m.left_out(&g, "p_flat", "u_petra").is_empty(),
        "another home's settings are its own"
    );
    // A membership ended, a home removed, a person gone: what named them goes.
    m.left_home(FIRST_HOME, "u_petra");
    assert!(m.presets["mp_late"].people.is_empty());
    assert!(m.for_person.is_empty());
    m.for_person.insert(
        ("p_flat".into(), "u_petra".into()),
        ForPerson {
            shown: Vec::new(),
            hidden: ids(&["plan"]),
        },
    );
    m.everyone.insert("p_flat".into(), ids(&["lists"]));
    m.home_removed("p_flat");
    assert!(m.for_person.is_empty() && !m.everyone.contains_key("p_flat"));
    m.for_person.insert(
        (FIRST_HOME.into(), "u_amy".into()),
        ForPerson {
            shown: ids(&["plan"]),
            hidden: Vec::new(),
        },
    );
    m.person_gone("u_amy");
    assert!(m.for_person.is_empty());
}

#[test]
fn items_are_of_the_ui_s_shape_and_settings_stays() {
    let ok = |l: &[&str]| check_items("/menu", &ids(l), ALWAYS_MENU);
    assert_eq!(
        ok(&["plan", "plan", "networks"]).unwrap(),
        ["plan", "networks"],
        "each once"
    );
    for bad in ["Plan", "", "1plan", "a-b", &"x".repeat(MAX_ID + 1), "settings"] {
        assert!(ok(&[bad]).is_err(), "{bad}");
    }
    let many: Vec<String> = (0..=MAX_ITEMS).map(|i| format!("item_{i}")).collect();
    assert!(check_items("/menu", &many, ALWAYS_MENU).is_err());
    assert!(check_order("/order", &many).is_err(), "an order too");
    assert!(check_items("/settings", &["menu".to_owned()], ALWAYS_SECTION).is_err());
    assert_eq!(
        check_order("/order", &ids(&["lists", "settings", "home", "lists"])).unwrap(),
        ["lists", "settings", "home"],
        "Settings stands anywhere in an order"
    );
    assert_eq!(
        check_order("/order", &ids(&["lists", "Home"]))
            .unwrap_err()
            .field
            .as_deref(),
        Some("/order/1")
    );
}

/// [`chosen`] for a choice as `PUT /menu` takes it.
fn choose(was: Own, b: Json) -> Result<Own, ApiError> {
    chosen(was, serde_json::from_value(b).unwrap())
}

#[test]
fn a_choice_leaves_what_it_does_not_name_as_it_is() {
    let x = choose(
        Own::default(),
        json!({ "hidden": ["calendar"], "order": ["lists", "home", "settings"], "technical": true }),
    )
    .unwrap();
    assert_eq!(
        (x.hidden.clone(), x.order.clone(), x.folded, x.technical),
        (
            ids(&["calendar"]),
            ids(&["lists", "home", "settings"]),
            false,
            true
        )
    );
    let x = choose(x, json!({ "folded": true })).unwrap();
    assert_eq!(
        (x.hidden.clone(), x.order.clone(), x.folded, x.technical),
        (
            ids(&["calendar"]),
            ids(&["lists", "home", "settings"]),
            true,
            true
        ),
        "hidden, order and technical stay as they are"
    );
    assert!(x.screens.is_empty());
    // A kind given `{}`: a copy of the menu of every screen.
    let x = choose(x, json!({ "screens": { "phone": {} } })).unwrap();
    let phone = Screen {
        hidden: ids(&["calendar"]),
        order: ids(&["lists", "home", "settings"]),
    };
    assert_eq!(x.screens["phone"], phone);
    // The copy is of the every-screen menu as the request leaves it; a kind
    // left out stays as it is.
    let x = choose(
        x,
        json!({ "hidden": ["chat"], "screens": { "tablet": { "order": ["home"] } } }),
    )
    .unwrap();
    assert_eq!(
        x.screens["tablet"],
        Screen {
            hidden: ids(&["chat"]),
            order: ids(&["home"]),
        }
    );
    assert_eq!(x.screens["phone"], phone, "the phone keeps its own");
    assert_eq!(x.hidden, ids(&["chat"]));
    // A field of a kind left out stays as its own menu has it.
    let x = choose(
        x,
        json!({ "screens": { "phone": { "hidden": ["calendar", "notifications", "calendar"] } } }),
    )
    .unwrap();
    assert_eq!(
        x.screens["phone"],
        Screen {
            hidden: ids(&["calendar", "notifications"]),
            order: ids(&["lists", "home", "settings"]),
        }
    );
    // Null: the menu of every screen again.
    let x = choose(
        x,
        json!({ "screens": { "phone": null, "tablet": null, "desktop": null } }),
    )
    .unwrap();
    assert!(x.screens.is_empty());
    // Refused, and nothing taken.
    let field = |b: Json| choose(Own::default(), b).unwrap_err().field;
    assert_eq!(
        field(json!({ "hidden": ["settings"] })).as_deref(),
        Some("/hidden/0")
    );
    assert_eq!(
        field(json!({ "screens": { "phone": { "hidden": ["lists", "settings"] } } })).as_deref(),
        Some("/screens/phone/hidden/1")
    );
    assert_eq!(
        field(json!({ "screens": { "desktop": { "order": ["Lists"] } } })).as_deref(),
        Some("/screens/desktop/order/0")
    );
    let many: Vec<String> = (0..=MAX_ITEMS).map(|i| format!("item_{i}")).collect();
    assert_eq!(field(json!({ "order": many })).as_deref(), Some("/order"));
    // Only the three kinds, and only what a kind holds.
    assert!(serde_json::from_value::<OwnIn>(json!({ "screens": { "watch": {} } })).is_err());
    assert!(serde_json::from_value::<OwnIn>(json!({ "screens": { "phone": { "folded": true } } })).is_err());
    // Null only for a kind of screen: any other field is left out or given.
    for b in [
        json!({ "hidden": null }),
        json!({ "order": null }),
        json!({ "folded": null }),
        json!({ "more_options": null }),
        json!({ "technical": null }),
        json!({ "screens": null }),
        json!({ "screens": { "phone": { "hidden": null } } }),
        json!({ "screens": { "tablet": { "order": null } } }),
    ] {
        assert!(serde_json::from_value::<OwnIn>(b.clone()).is_err(), "{b}");
    }
    assert!(serde_json::from_value::<OwnIn>(json!({ "screens": { "desktop": null } })).is_ok());
}

async fn go(
    core: &Arc<Core>,
    who: As<'_>,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> crate::api::tests::Answer {
    call(core, who, None, method, path, body, &[]).await
}

async fn changes_in(core: &Arc<Core>) -> i64 {
    core.db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM change", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn menus_and_presets_through_the_api() {
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bob));
    let (me, him) = (As::Cookie(&sa), As::Cookie(&sb));

    // Nothing hidden at first.
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "hidden": [], "order": [], "folded": false, "more_options": false, "technical": false, "screens": {}, "presets": [], "left_out": [], "not_shown": { "menu": [], "settings": [], "home_screen": [] } })
    );

    // His own: hidden items and folded; they are his, not what
    // administrators leave out, and not in the record of changes.
    let n = changes_in(core).await;
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "hidden": ["networks"], "folded": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["hidden"], json!(["networks"]));
    assert_eq!(r.json["not_shown"]["menu"], json!([]));
    assert_eq!(r.json["folded"], json!(true));
    // His choices of how the UI meets him: kept when a later choice leaves them out.
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "more_options": true, "technical": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (
            &r.json["hidden"],
            &r.json["folded"],
            &r.json["more_options"],
            &r.json["technical"]
        ),
        (&json!(["networks"]), &json!(true), &json!(true), &json!(true)),
        "what is left out stays"
    );
    let r = go(core, him, "PUT", "/menu", Some(json!({ "technical": false }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (&r.json["more_options"], &r.json["technical"]),
        (&json!(true), &json!(false)),
        "more options stay on when left out"
    );
    // An order and a phone of its own, then the phone back to every screen's.
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "order": ["lists", "settings", "home"], "screens": { "phone": { "hidden": ["calendar"] } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["screens"],
        json!({ "phone": { "hidden": ["calendar"], "order": ["lists", "settings", "home"] } })
    );
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "screens": { "phone": null } })),
    )
    .await;
    assert_eq!(r.json["screens"], json!({}), "{}", r.json);
    assert_eq!(r.json["order"], json!(["lists", "settings", "home"]));
    let r = go(core, him, "PUT", "/menu", Some(json!({ "hidden": ["settings"] }))).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/hidden/0")),
        "Settings is always shown"
    );
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "screens": { "tablet": { "hidden": ["settings"] } } })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/screens/tablet/hidden/0")),
        "on every kind of screen"
    );
    // Null clears nothing: it is refused, and the menu stays as it was.
    for b in [
        json!({ "hidden": null }),
        json!({ "folded": null }),
        json!({ "screens": null }),
        json!({ "screens": { "phone": { "hidden": null } } }),
    ] {
        let r = go(core, him, "PUT", "/menu", Some(b.clone())).await;
        assert_eq!(
            (r.status, r.json["error"]["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid")),
            "{b}: {}",
            r.json
        );
    }
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(
        (&r.json["hidden"], &r.json["folded"], &r.json["screens"]),
        (&json!(["networks"]), &json!(true), &json!({})),
        "{}",
        r.json
    );
    assert_eq!(changes_in(core).await, n, "one's own menu is not recorded");

    // Bob is in a group inside Guests; Amy gives Guests a preset.
    let r = go(
        core,
        me,
        "POST",
        "/people/groups",
        Some(json!({ "name": "Weekend guests", "parent": "g_guests", "rights": { "home": "none" } })),
    )
    .await;
    let weekend = r.json["id"].as_str().unwrap().to_owned();
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/people/{bob}"),
        Some(json!({ "groups": [weekend] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // His session names every group he is in, the one around his too.
    let r = go(core, him, "GET", "/session", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut theirs: Vec<&str> = r.json["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Json::as_str)
        .collect();
    theirs.sort_unstable();
    let mut want = vec!["g_guests", weekend.as_str()];
    want.sort_unstable();
    assert_eq!(theirs, want, "{}", r.json);
    let r = go(core, him, "GET", "/menu/presets", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "for administrators");
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Simple", "menu": ["plan", "networks"], "settings": ["technical"], "groups": ["g_guests"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let simple = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(simple, "mp_simple");
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(
        r.json["presets"][0]["name"],
        json!("Simple"),
        "through Weekend guests: {}",
        r.json
    );
    assert_eq!(r.json["hidden"], json!(["networks"]), "his own stay his");
    assert_eq!(r.json["not_shown"]["menu"], json!(["plan", "networks"]));
    assert_eq!(
        r.json["left_out"],
        json!([{ "id": "plan", "by": "preset", "preset": simple }, { "id": "networks", "by": "preset", "preset": simple }])
    );
    assert_eq!(r.json["not_shown"]["settings"], json!(["technical"]));
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Odd", "groups": ["g_nowhere"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Odd", "people": ["u_nobody"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Changed, and undone: the record of changes keeps who it was given to.
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/menu/presets/{simple}"),
        Some(json!({ "groups": [], "people": [amy] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["people"], json!([amy]));
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(r.json["presets"], json!([]));
    let r = go(core, me, "GET", &format!("/changes?subject={simple}"), None).await;
    assert_eq!(r.json["entries"][0]["what"], json!("menu_preset.changed"));
    let c = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
    let r = go(core, me, "GET", &format!("/changes/{c}"), None).await;
    assert_eq!(
        r.json["after"]["home_screen"],
        json!([]),
        "its version holds the home screen's tools: {}",
        r.json
    );
    let r = go(core, me, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(r.json["presets"][0]["id"], json!(simple), "given to Guests again");

    // What is written comes back from home.db.
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.presets[&simple], lock(&core.model).menus.presets[&simple]);
    assert_eq!(
        read.own[&bob],
        Own {
            hidden: vec!["networks".into()],
            order: ids(&["lists", "settings", "home"]),
            folded: true,
            more_options: true,
            technical: false,
            screens: BTreeMap::new(),
        }
    );
    assert_eq!(read.own, lock(&core.model).menus.own);

    // A group removed is gone from the presets given to it.
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/menu/presets/{simple}"),
        Some(json!({ "groups": [weekend] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "DELETE", &format!("/people/groups/{weekend}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(lock(&core.model).menus.presets[&simple].groups.is_empty());
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert!(read.presets[&simple].groups.is_empty());

    // Removed.
    let r = go(core, me, "DELETE", &format!("/menu/presets/{simple}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = go(core, me, "GET", "/menu/presets", None).await;
    assert_eq!(r.json, json!([]));

    // At most twenty in a home.
    for i in 0..MAX_PRESETS {
        let r = go(
            core,
            me,
            "POST",
            "/menu/presets",
            Some(json!({ "name": format!("Preset {i}") })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "One too many" })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("menu_presets"))
    );
}

#[tokio::test]
async fn administrators_decide_what_each_menu_may_hold() {
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bob));
    let (me, him) = (As::Cookie(&sa), As::Cookie(&sb));
    let theirs = format!("/menu/people/{bob}");

    // For administrators only.
    for (m, path, body) in [
        ("GET", "/menu/everyone", None),
        ("PUT", "/menu/everyone", Some(json!({ "hidden": [] }))),
        ("GET", theirs.as_str(), None),
        ("PUT", theirs.as_str(), Some(json!({ "shown": [], "hidden": [] }))),
    ] {
        let r = go(core, him, m, path, body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {path}: {}", r.json);
    }
    let r = go(core, me, "GET", "/menu/everyone", None).await;
    assert_eq!(r.json, json!({ "hidden": [] }), "none at first");

    // Left out for everyone, administrators too.
    let r = go(
        core,
        me,
        "PUT",
        "/menu/everyone",
        Some(json!({ "hidden": ["automation", "places", "automation"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "hidden": ["automation", "places"] }));
    let r = go(
        core,
        me,
        "PUT",
        "/menu/everyone",
        Some(json!({ "hidden": ["plan", "settings"] })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/hidden/1"))
    );
    let everyone = json!([{ "id": "automation", "by": "everyone" }, { "id": "places", "by": "everyone" }]);
    for who in [me, him] {
        let r = go(core, who, "GET", "/menu", None).await;
        assert_eq!(r.json["left_out"], everyone, "{}", r.json);
        assert_eq!(r.json["not_shown"]["menu"], json!(["automation", "places"]));
    }
    // A preset of his hides more; its reason comes before everyone's.
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Simple", "menu": ["plan", "places"], "people": [bob] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(
        r.json["left_out"],
        json!([
            { "id": "plan", "by": "preset", "preset": "mp_simple" },
            { "id": "places", "by": "preset", "preset": "mp_simple" },
            { "id": "automation", "by": "everyone" },
        ])
    );

    // For him: turned on wins over everyone's and the preset's; turned off
    // leaves out.
    let r = go(core, me, "GET", &theirs, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (&r.json["person"], &r.json["shown"], &r.json["hidden"]),
        (&json!(bob), &json!([]), &json!([]))
    );
    let r = go(
        core,
        me,
        "PUT",
        &theirs,
        Some(json!({ "shown": ["automation", "places"], "hidden": ["people", "people"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let left =
        json!([{ "id": "people", "by": "person" }, { "id": "plan", "by": "preset", "preset": "mp_simple" }]);
    assert_eq!(
        r.json,
        json!({ "person": bob, "shown": ["automation", "places"], "hidden": ["people"], "left_out": left })
    );
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(r.json["left_out"], left, "as his own menu gives it");
    assert_eq!(r.json["not_shown"]["menu"], json!(["people", "plan"]));
    let r = go(core, me, "GET", "/menu", None).await;
    assert_eq!(r.json["left_out"], everyone, "his are his");
    // His own choice cannot bring back what is left out; it only hides more.
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "hidden": ["lists"], "order": ["plan", "people"] })),
    )
    .await;
    assert_eq!(r.json["left_out"], left);
    // Refused: Settings, an item in both lists, someone not of the home.
    for (body, field) in [
        (json!({ "shown": ["settings"], "hidden": [] }), "/shown/0"),
        (json!({ "shown": [], "hidden": ["settings"] }), "/hidden/0"),
        (
            json!({ "shown": ["plan", "lists"], "hidden": ["chat", "lists"] }),
            "/hidden/1",
        ),
    ] {
        let r = go(core, me, "PUT", &theirs, Some(body)).await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field)),
            "{}",
            r.json
        );
    }
    let r = go(core, me, "PUT", &theirs, Some(json!({ "shown": [] }))).await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "both lists: {}",
        r.json
    );
    for m in ["GET", "PUT"] {
        let body = (m == "PUT").then(|| json!({ "shown": [], "hidden": [] }));
        let r = go(core, me, m, "/menu/people/u_nobody", body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m}: {}", r.json);
    }
    // What is written comes back from home.db.
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    {
        let m = lock(&core.model);
        assert_eq!(read.everyone, m.menus.everyone);
        assert_eq!(read.for_person, m.menus.for_person);
        assert_eq!(read.own, m.menus.own);
        assert_eq!(read.everyone[FIRST_HOME], ids(&["automation", "places"]));
    }

    // In the record of changes, for administrators, and undone.
    let subject = format!("{FIRST_HOME}/{bob}");
    let r = go(core, me, "GET", &format!("/changes?subject={subject}"), None).await;
    assert_eq!(r.json["entries"].as_array().map(Vec::len), Some(1), "{}", r.json);
    let c = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
    let r = go(core, me, "GET", &format!("/changes/{c}"), None).await;
    assert_eq!(r.json["what"], json!("menu_person.changed"));
    assert_eq!(
        r.json["subject"],
        json!({ "kind": "menu_person", "id": subject, "name": "bob" })
    );
    assert_eq!(
        (&r.json["before"], &r.json["after"], &r.json["undo"]),
        (
            &json!({ "format": 1, "shown": [], "hidden": [] }),
            &json!({ "format": 1, "shown": ["automation", "places"], "hidden": ["people"] }),
            &json!("possible")
        )
    );
    let r = go(core, him, "GET", &format!("/changes/{c}"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "not his to see");
    let r = go(core, me, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "GET", &theirs, None).await;
    assert_eq!(
        (&r.json["shown"], &r.json["hidden"]),
        (&json!([]), &json!([])),
        "{}",
        r.json
    );
    assert!(lock(&core.model).menus.for_person.is_empty());
    let r = go(core, me, "GET", "/changes?limit=10", None).await;
    let everyone_change = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["what"] == json!("menu_everyone.changed"))
        .cloned()
        .unwrap();
    assert_eq!(
        everyone_change["subject"],
        json!({ "kind": "menu_everyone", "id": FIRST_HOME, "name": "Our home" })
    );
    let c = everyone_change["id"].as_str().unwrap().to_owned();
    let r = go(core, me, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "GET", "/menu/everyone", None).await;
    assert_eq!(r.json, json!({ "hidden": [] }), "none before the first change");
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert!(read.everyone.is_empty() && read.for_person.is_empty());

    // A person removed takes what was turned on and off for them along.
    let r = go(
        core,
        me,
        "PUT",
        &theirs,
        Some(json!({ "shown": [], "hidden": ["plan"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "DELETE", &format!("/people/{bob}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(lock(&core.model).menus.for_person.is_empty());
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert!(read.for_person.is_empty());
}

#[tokio::test]
async fn a_preset_hides_the_home_screens_edit_and_more_options() {
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let kid = person(core, "kid", Rights::default()).await;
    let (sa, sk) = (session(core, &amy), session(core, &kid));
    let (me, them) = (As::Cookie(&sa), As::Cookie(&sk));
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/people/{kid}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Children", "home_screen": ["more_options", "edit", "edit"], "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json["home_screen"],
        json!(["more_options", "edit"]),
        "each once"
    );
    let id = r.json["id"].as_str().unwrap().to_owned();
    let r = go(core, them, "GET", "/menu", None).await;
    assert_eq!(
        r.json["not_shown"]["home_screen"],
        json!(["more_options", "edit"]),
        "{}",
        r.json
    );
    assert_eq!(
        r.json["presets"][0]["home_screen"],
        json!(["more_options", "edit"])
    );
    let r = go(core, me, "GET", "/menu", None).await;
    assert_eq!(r.json["not_shown"]["home_screen"], json!([]), "not given to her");
    let r = go(
        core,
        me,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Odd", "home_screen": ["settings"] })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/home_screen/0"))
    );
    // Changed, and undone: what it hid comes back.
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/menu/presets/{id}"),
        Some(json!({ "home_screen": ["edit"] })),
    )
    .await;
    assert_eq!(r.json["home_screen"], json!(["edit"]));
    let r = go(core, me, "GET", "/changes?limit=1", None).await;
    let c = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
    let r = go(core, me, "POST", &format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "GET", &format!("/menu/presets/{id}"), None).await;
    assert_eq!(r.json["home_screen"], json!(["more_options", "edit"]));
    // Null, as a version from before puts back, is none.
    let r = go(
        core,
        me,
        "PATCH",
        &format!("/menu/presets/{id}"),
        Some(json!({ "home_screen": null })),
    )
    .await;
    assert_eq!(r.json["home_screen"], json!([]));
    // Nothing is refused because of it: the kid still arranges their screen.
    let r = go(
        core,
        them,
        "PUT",
        &format!("/people/{kid}/screen"),
        Some(json!({ "format": 2, "favourites": ["d_x"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

// ------------------------------------------------------------------ a building

/// A building: the first home its common areas, a flat with Rita its
/// administrator, and Bob a member of both. Answers Amy's session (the
/// building's administrator), Rita's, Bob's, the flat's id, Rita's id and
/// Bob's.
async fn building(core: &Arc<Core>) -> (String, String, String, String, String, String) {
    let amy = person(core, "amy", Rights::administrator()).await;
    let sa = session(core, &amy);
    let ask = |s: &str, m: &'static str, path: String, body: Option<Json>| {
        let s = s.to_owned();
        async move { call(core, As::Cookie(&s), Some("127.0.0.1"), m, &path, body, &[]).await }
    };
    let r = ask(
        &sa,
        "PATCH",
        "/installation".into(),
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        &sa,
        "POST",
        "/installation/homes".into(),
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let fid = r.json["id"].as_str().unwrap().to_owned();
    let r = ask(
        &sa,
        "POST",
        format!("/homes/{fid}/api/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": crate::api::tests::PASSWORD, "rights": { "home": "administer" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let rita = r.json["id"].as_str().unwrap().to_owned();
    let bob = person(core, "bob", Rights::default()).await;
    let control = Rights {
        home: Right::Control,
        ..Rights::default()
    };
    for h in [FIRST_HOME, fid.as_str()] {
        crate::building::set_member(core, h, &bob, control.clone())
            .await
            .unwrap();
    }
    let (sr, sb) = (session(core, &rita), session(core, &bob));
    (sa, sr, sb, fid, rita, bob)
}

async fn in_home(
    core: &Arc<Core>,
    s: &str,
    home: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> crate::api::tests::Answer {
    call(
        core,
        As::Cookie(s),
        Some("127.0.0.1"),
        method,
        &format!("/homes/{home}/api{path}"),
        body,
        &[],
    )
    .await
}

async fn count(core: &Arc<Core>, sql: &'static str, a: &str, b: &str) -> i64 {
    let (a, b) = (a.to_owned(), b.to_owned());
    core.db
        .call(move |dbs| {
            dbs.home
                .query_row(sql, params![a, b], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_membership_ended_takes_the_homes_menus_for_the_person_along() {
    let h = home().await;
    let core = &h.core;
    let (sa, sr, _, fid, _, bob) = building(core).await;
    // The flat gives Bob a preset and turns lists off for him; the common
    // areas turn chat off for him.
    let r = in_home(
        core,
        &sr,
        &fid,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Simple", "menu": ["plan"], "people": [bob] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let simple = r.json["id"].as_str().unwrap().to_owned();
    let r = in_home(
        core,
        &sr,
        &fid,
        "PUT",
        &format!("/menu/people/{bob}"),
        Some(json!({ "shown": [], "hidden": ["lists"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = in_home(
        core,
        &sa,
        FIRST_HOME,
        "PUT",
        &format!("/menu/people/{bob}"),
        Some(json!({ "shown": [], "hidden": ["chat"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["left_out"],
        json!([{ "id": "chat", "by": "person" }]),
        "each home's are its own: {}",
        r.json
    );
    // Someone who is no member of the flat is no person of it.
    let r = in_home(core, &sr, &fid, "GET", "/menu/people/u_amy", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);

    crate::building::end_membership(core, &fid, &bob).await.unwrap();
    let given = "SELECT count(*) FROM menu_given WHERE preset = ?1 AND person = ?2";
    let set = "SELECT count(*) FROM menu_person WHERE home = ?1 AND person = ?2";
    assert_eq!(count(core, given, &simple, &bob).await, 0, "the flat's preset");
    assert_eq!(count(core, set, &fid, &bob).await, 0, "the flat's setting");
    assert_eq!(
        count(core, set, FIRST_HOME, &bob).await,
        1,
        "the common areas' stays"
    );
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    let m = lock(&core.model);
    assert!(m.menus.presets[&simple].people.is_empty());
    assert_eq!(read.presets[&simple], m.menus.presets[&simple]);
    assert_eq!(read.for_person, m.menus.for_person);
    assert_eq!(
        m.menus.for_person.keys().cloned().collect::<Vec<_>>(),
        [(FIRST_HOME.to_owned(), bob.clone())]
    );
}

/// After a membership of Bob's in the flat ended while the flat's
/// administrators were writing his menus: home.db and memory hold nothing
/// of the flat's for him, and agree; then he joins the flat again.
async fn nothing_kept_for(core: &Arc<Core>, fid: &str, bob: &str, simple: &str, round: &str) {
    let set = "SELECT count(*) FROM menu_person WHERE home = ?1 AND person = ?2";
    let given = "SELECT count(*) FROM menu_given WHERE preset = ?1 AND person = ?2";
    assert_eq!(count(core, set, fid, bob).await, 0, "{round}: the flat's setting");
    assert_eq!(
        count(core, given, simple, bob).await,
        0,
        "{round}: the flat's preset"
    );
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    {
        let m = lock(&core.model);
        assert!(m.building.membership(fid, bob).is_none(), "{round}");
        assert!(
            !m.menus.for_person.contains_key(&(fid.to_owned(), bob.to_owned())),
            "{round}: the flat's setting in memory"
        );
        assert!(
            !m.menus.presets[simple].people.contains(bob),
            "{round}: the flat's preset in memory"
        );
        assert_eq!(read.for_person, m.menus.for_person, "{round}");
        assert_eq!(read.presets, m.menus.presets, "{round}");
    }
    let control = Rights {
        home: Right::Control,
        ..Rights::default()
    };
    crate::building::set_member(core, fid, bob, control)
        .await
        .unwrap();
}

#[tokio::test]
async fn what_is_written_while_a_membership_ends_goes_with_it() {
    let h = home().await;
    let core = &h.core;
    let (_, sr, _, fid, _, bob) = building(core).await;
    let r = in_home(
        core,
        &sr,
        &fid,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Simple", "menu": ["plan"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let simple = r.json["id"].as_str().unwrap().to_owned();
    let one = format!("/menu/people/{bob}");
    let preset = format!("/menu/presets/{simple}");
    let off = || Some(json!({ "shown": [], "hidden": ["lists"] }));
    let given = || Some(json!({ "people": [bob] }));
    let later = |r: &crate::api::tests::Answer| {
        // Refused when it comes after the end; taken when before, and gone with it.
        matches!(
            r.status,
            StatusCode::OK | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
        )
    };

    // A setting for him while the membership ends: never written once it ended.
    let (ended, r) = tokio::join!(
        crate::building::end_membership(core, &fid, &bob),
        in_home(core, &sr, &fid, "PUT", &one, off()),
    );
    ended.unwrap();
    assert!(later(&r), "{} {}", r.status, r.json);
    nothing_kept_for(core, &fid, &bob, &simple, "a setting after the end").await;

    // The preset given to him while the membership ends: given to the
    // others it names, not to him.
    let (ended, r) = tokio::join!(
        crate::building::end_membership(core, &fid, &bob),
        in_home(core, &sr, &fid, "PATCH", &preset, given()),
    );
    ended.unwrap();
    assert!(later(&r), "{} {}", r.status, r.json);
    if r.status == StatusCode::OK {
        assert_eq!(r.json["people"], json!([]), "{}", r.json);
    }
    nothing_kept_for(core, &fid, &bob, &simple, "a preset after the end").await;

    // Both written first, the end after them.
    let (r, q, ended) = tokio::join!(
        in_home(core, &sr, &fid, "PUT", &one, off()),
        in_home(core, &sr, &fid, "PATCH", &preset, given()),
        crate::building::end_membership(core, &fid, &bob),
    );
    ended.unwrap();
    assert!(
        later(&r) && later(&q),
        "{} {} {} {}",
        r.status,
        r.json,
        q.status,
        q.json
    );
    nothing_kept_for(core, &fid, &bob, &simple, "both before the end").await;

    // Once he is back, the flat's administrators set his menu as before.
    let r = in_home(core, &sr, &fid, "PUT", &one, off()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = in_home(core, &sr, &fid, "PATCH", &preset, given()).await;
    assert_eq!(r.json["people"], json!([bob]), "{}", r.json);
}

#[tokio::test]
async fn two_choices_at_once_both_stay() {
    let h = home().await;
    let core = &h.core;
    let bob = person(core, "bob", Rights::default()).await;
    let sb = session(core, &bob);
    let him = As::Cookie(&sb);
    // A fold and a switch sent together, each with only its own field.
    let (a, b) = tokio::join!(
        go(core, him, "PUT", "/menu", Some(json!({ "folded": true }))),
        go(core, him, "PUT", "/menu", Some(json!({ "hidden": ["plan"] }))),
    );
    assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
    // A move and a switch on the phone's own menu, sent together.
    let r = go(
        core,
        him,
        "PUT",
        "/menu",
        Some(json!({ "screens": { "phone": {} } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let (a, b) = tokio::join!(
        go(
            core,
            him,
            "PUT",
            "/menu",
            Some(json!({ "screens": { "phone": { "order": ["lists", "home"] } } }))
        ),
        go(
            core,
            him,
            "PUT",
            "/menu",
            Some(json!({ "screens": { "phone": { "hidden": ["chat"] } } }))
        ),
    );
    assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
    let r = go(core, him, "GET", "/menu", None).await;
    assert_eq!(
        (&r.json["folded"], &r.json["hidden"], &r.json["screens"]["phone"]),
        (
            &json!(true),
            &json!(["plan"]),
            &json!({ "hidden": ["chat"], "order": ["lists", "home"] })
        ),
        "every choice stays: {}",
        r.json
    );
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.own, lock(&core.model).menus.own, "home.db as memory");
}

/// The topic `menu`'s events the bus carried since the last call.
fn menu_events(rx: &mut tokio::sync::broadcast::Receiver<Arc<Event>>) -> Vec<Arc<Event>> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev.topic, Topic::Menu { .. }) {
            out.push(ev);
        }
    }
    out
}

/// An event connection's asker, as the connection holds them.
fn asker(person: &str, home: &str) -> Principal {
    Principal {
        person: person.into(),
        rights: Rights::default(),
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".into(),
        home: home.into(),
        installation: Right::None,
        building: true,
    }
}

#[tokio::test]
async fn the_topic_menu_reaches_whom_it_may_concern() {
    let h = home().await;
    let core = &h.core;
    let (_, sr, sb, fid, rita, bob) = building(core).await;
    let topics: BTreeSet<String> = ["menu".to_owned()].into();
    let (bob_flat, bob_common, rita_flat) = (asker(&bob, &fid), asker(&bob, FIRST_HOME), asker(&rita, &fid));
    let reaches = |ev: &Event| -> [bool; 3] {
        [&bob_flat, &bob_common, &rita_flat].map(|p| crate::ws::route(core, p, &topics, ev).is_some())
    };
    let sent = |core: &Arc<Core>, p: &Principal, topics: &BTreeSet<String>, ev: &Event| -> Json {
        serde_json::from_str(&crate::ws::route(core, p, topics, ev).unwrap()).unwrap()
    };
    let mut rx = core.bus.subscribe();

    // His own choice, made in the flat: his pages in every home he belongs to.
    let r = in_home(
        core,
        &sb,
        &fid,
        "PUT",
        "/menu",
        Some(json!({ "order": ["lists"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let evs = menu_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert_eq!(reaches(&evs[0]), [true, true, false]);
    assert!(
        crate::ws::route(core, &bob_flat, &BTreeSet::new(), &evs[0]).is_none(),
        "only to a connection that holds the topic"
    );
    let msg = sent(core, &bob_common, &topics, &evs[0]);
    assert_eq!(
        (&msg["type"], &msg["topic"], &msg["data"]["order"]),
        (&json!("changed"), &json!("menu"), &json!(["lists"]))
    );

    // Everyone's setting in the flat: everyone there, nobody elsewhere.
    let r = in_home(
        core,
        &sr,
        &fid,
        "PUT",
        "/menu/everyone",
        Some(json!({ "hidden": ["plan"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let evs = menu_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert_eq!(reaches(&evs[0]), [true, false, true]);
    let msg = sent(core, &bob_flat, &topics, &evs[0]);
    assert_eq!(
        msg["data"]["left_out"],
        json!([{ "id": "plan", "by": "everyone" }])
    );
    let msg = sent(core, &rita_flat, &topics, &evs[0]);
    assert_eq!(
        msg["data"]["not_shown"]["menu"],
        json!(["plan"]),
        "administrators' too"
    );

    // One person's setting: that person, in that home.
    let r = in_home(
        core,
        &sr,
        &fid,
        "PUT",
        &format!("/menu/people/{bob}"),
        Some(json!({ "shown": ["plan"], "hidden": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let evs = menu_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert_eq!(reaches(&evs[0]), [true, false, false]);
    let msg = sent(core, &bob_flat, &topics, &evs[0]);
    assert_eq!(msg["data"]["left_out"], json!([]), "turned on for him");

    // A preset: everyone in its home.
    let r = in_home(
        core,
        &sr,
        &fid,
        "POST",
        "/menu/presets",
        Some(json!({ "name": "Simple", "menu": ["devices"], "people": [rita] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let evs = menu_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert_eq!(reaches(&evs[0]), [true, false, true]);
}

#[tokio::test]
async fn an_open_page_follows_what_administrators_turn_off() {
    use futures_util::SinkExt;
    let h = home().await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::default()).await;
    let (sa, sb) = (session(core, &amy), session(core, &bob));
    let mut page = crate::api::tests::events(core, &sb).await;
    page.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({ "op": "sub", "topics": ["menu"] }).to_string().into(),
    ))
    .await
    .unwrap();
    let first = crate::api::tests::next_json(&mut page).await;
    assert_eq!(
        (&first["type"], &first["topic"], &first["data"]["left_out"]),
        (&json!("state"), &json!("menu"), &json!([])),
        "{first}"
    );
    let r = go(
        core,
        As::Cookie(&sa),
        "PUT",
        &format!("/menu/people/{bob}"),
        Some(json!({ "shown": [], "hidden": ["automation"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let next = crate::api::tests::next_json(&mut page).await;
    assert_eq!(
        (&next["type"], &next["topic"], &next["data"]["left_out"]),
        (
            &json!("changed"),
            &json!("menu"),
            &json!([{ "id": "automation", "by": "person" }])
        ),
        "{next}"
    );
    // His own choice comes back too.
    let r = go(
        core,
        As::Cookie(&sb),
        "PUT",
        "/menu",
        Some(json!({ "screens": { "phone": {} } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let next = crate::api::tests::next_json(&mut page).await;
    assert_eq!(
        next["data"]["screens"],
        json!({ "phone": { "hidden": [], "order": [] } }),
        "{next}"
    );
}
