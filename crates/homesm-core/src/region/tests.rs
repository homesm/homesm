//! How HomeSM shows things to each person: every choice given, kept beside
//! two sent together and taken back; what is not taken; a language's name;
//! home.db as memory has it; the session that carries it; the topic to all
//! of the person's connections and nobody else's; not in the record of
//! changes; the tag the core writes by, with the home's where nothing is
//! chosen; what a file names that this program does not know.

use std::collections::BTreeSet;

use axum::http::StatusCode;

use super::*;
use crate::api::Principal;
use crate::api::tests::{Answer, As, call, home, person, session};
use crate::model::{FIRST_HOME, Right, Rights};

async fn go(core: &Arc<Core>, who: As<'_>, method: &str, body: Option<Json>) -> Answer {
    call(core, who, None, method, "/region", body, &[]).await
}

/// What home.db keeps for a person.
async fn kept(core: &Arc<Core>, person: &str) -> Option<String> {
    let person = person.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .query_row("SELECT region FROM person WHERE id = ?1", params![person], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_person_chooses_and_takes_back() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::default()).await;
    let ted = person(core, "ted", Rights::default()).await;
    let (sa, st) = (session(core, &amy), session(core, &ted));
    let her = As::Cookie(&sa);
    let r = go(core, her, "GET", None).await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &json!({})));
    assert_eq!(
        go(core, As::Nobody, "GET", None).await.status,
        StatusCode::UNAUTHORIZED
    );

    let all = json!({
        "language": "de", "temperature": "fahrenheit", "country": "AT",
        "clock": "h12", "first_day": "sun",
    });
    let r = go(core, her, "PUT", Some(all.clone())).await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &all));
    assert_eq!(go(core, her, "GET", None).await.json, all);
    // The session carries it, so that the first page is drawn her way.
    let r = call(core, her, None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["region"], all, "{}", r.json);
    let r = call(core, As::Cookie(&st), None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["region"], json!({}), "nobody else's: {}", r.json);
    assert_eq!(
        Region::from_doc(&kept(core, &amy).await.unwrap()),
        lock(&core.model).people[&amy].region,
        "home.db as memory"
    );
    assert_eq!(kept(core, &ted).await, None);

    // A field left out stays; null takes it back.
    let r = go(
        core,
        her,
        "PUT",
        Some(json!({ "temperature": null, "clock": "h24" })),
    )
    .await;
    assert_eq!(
        r.json,
        json!({ "language": "de", "country": "AT", "clock": "h24", "first_day": "sun" })
    );
    let none = json!({
        "language": null, "temperature": null, "country": null, "clock": null, "first_day": null,
    });
    let r = go(core, her, "PUT", Some(none)).await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &json!({})));
    assert_eq!(kept(core, &amy).await, None);

    // A language as a browser names it is kept as HomeSM does.
    let r = go(core, her, "PUT", Some(json!({ "language": "de-AT" }))).await;
    assert_eq!(r.json, json!({ "language": "de" }));
    let r = go(core, her, "PUT", Some(json!({ "country": "XK" }))).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "Kosovo's code is of no standard: {}",
        r.json
    );

    // It is her own business: nothing is recorded.
    let recorded: i64 = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM change", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(recorded, 0);
}

#[tokio::test]
async fn what_is_not_taken() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::default()).await;
    let sa = session(core, &amy);
    for (body, field) in [
        (json!({ "language": "tlh" }), Some("/language")),
        (json!({ "country": "gb" }), Some("/country")),
        (json!({ "country": "EU" }), Some("/country")),
        (json!({ "country": "GBR" }), Some("/country")),
        (json!({ "temperature": "kelvin" }), None),
        (json!({ "clock": "h23" }), None),
        (json!({ "first_day": "monday" }), None),
        (json!({ "time_zone": "Europe/London" }), None),
    ] {
        let r = go(core, As::Cookie(&sa), "PUT", Some(body.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {}", r.json);
        if let Some(f) = field {
            assert!(r.json.to_string().contains(f), "{body}: {}", r.json);
        }
    }
    assert_eq!(lock(&core.model).people[&amy].region, Region::default());
}

#[tokio::test]
async fn two_choices_at_once_both_stay() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::default()).await;
    let sa = session(core, &amy);
    let her = As::Cookie(&sa);
    let (a, b) = tokio::join!(
        go(core, her, "PUT", Some(json!({ "clock": "h12" }))),
        go(core, her, "PUT", Some(json!({ "country": "GB" }))),
    );
    assert_eq!((a.status, b.status), (StatusCode::OK, StatusCode::OK));
    let r = go(core, her, "GET", None).await;
    assert_eq!(r.json, json!({ "country": "GB", "clock": "h12" }));
    assert_eq!(
        Region::from_doc(&kept(core, &amy).await.unwrap()),
        lock(&core.model).people[&amy].region
    );
}

#[tokio::test]
async fn the_topic_reaches_every_page_of_the_person() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::default()).await;
    let ted = person(core, "ted", Rights::default()).await;
    let sa = session(core, &amy);
    let asker = |person: &str, home: &str| Principal {
        person: person.into(),
        rights: Rights::default(),
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".into(),
        home: home.into(),
        installation: Right::None,
        building: true,
    };
    let mut rx = core.bus.subscribe();
    let r = go(core, As::Cookie(&sa), "PUT", Some(json!({ "clock": "h12" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut evs = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev.topic, Topic::Region { .. }) {
            evs.push(ev);
        }
    }
    assert_eq!(evs.len(), 1);
    let topics: BTreeSet<String> = ["region".to_owned()].into();
    let sent = |p: &Principal, t: &BTreeSet<String>| crate::ws::route(core, p, t, &evs[0]);
    for home in [FIRST_HOME, "p_flat"] {
        let msg: Json = serde_json::from_str(&sent(&asker(&amy, home), &topics).unwrap()).unwrap();
        assert_eq!(
            (&msg["type"], &msg["topic"], &msg["data"]),
            (&json!("changed"), &json!("region"), &json!({ "clock": "h12" })),
            "in every home of hers"
        );
    }
    assert!(sent(&asker(&ted, FIRST_HOME), &topics).is_none(), "nobody else");
    assert!(sent(&asker(&amy, FIRST_HOME), &BTreeSet::new()).is_none());
}

#[tokio::test]
async fn the_tag_the_core_writes_by() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::default()).await;
    let set = |r: Region| {
        lock(&core.model).people.get_mut(&amy).unwrap().region = r;
    };
    let tag = |p: &str| lock(&core.model).locale_of(p);
    assert_eq!(tag(&amy), "en");
    {
        let mut m = lock(&core.model);
        m.meta.language = Some("fr".into());
        m.meta.temperature_unit = Some("fahrenheit".into());
    }
    assert!(homesm_words::fahrenheit(&tag(&amy)), "the home's unit");
    assert_eq!(homesm_words::shown(&tag(&amy)), "fr", "the home's language");
    assert_eq!(tag("u_gone"), tag(&amy), "for nobody of the home, its own");
    set(Region {
        language: Some("en".into()),
        temperature: Some(Temperature::Celsius),
        country: Some("US".into()),
        clock: Some(Clock::H24),
        first_day: None,
    });
    let t = tag(&amy);
    assert_eq!(homesm_words::shown(&t), "en");
    assert!(!homesm_words::fahrenheit(&t), "her unit over the home's");
    assert_eq!(homesm_words::clock(&t, 18, 5), "18:05");
    assert_eq!(homesm_words::date(&t, 24, 12, None), "December 24");
    assert_eq!(lock(&core.model).language_of(&amy), "en", "a language alone");
}

#[test]
fn what_a_file_names_that_is_not_known_is_not_chosen() {
    let r = Region::from_doc(
        r#"{"format":1,"language":"tlh","temperature":"kelvin","country":"XX","clock":"h12","first_day":7}"#,
    );
    assert_eq!(
        r,
        Region {
            clock: Some(Clock::H12),
            ..Region::default()
        }
    );
    assert_eq!(Region::from_doc(&r.doc().unwrap()), r);
    assert_eq!(Region::from_doc("no document"), Region::default());
    assert_eq!(Region::default().doc(), None);
}
