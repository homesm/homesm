//! Shared solar (energy/sharing.rs): the split by key, each flat at most
//! what it drew, the sun left to the common use then the grid.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use super::*;

fn flat(home: &str, drawn: f64, occupied: bool, day_share: f64) -> Flat {
    Flat {
        home: home.into(),
        drawn,
        occupied,
        day_share,
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// `by_use` with 2 kW of sun, A drawing 1 kW and B 3 kW: 0.5 and 1.5 kWh,
/// nothing left; with 5 kW each takes what it drew and the 1 kWh left goes
/// to the common use (0.6 kWh) and 0.4 kWh to the grid.
#[test]
fn by_use_shares_the_sun_by_what_each_drew() {
    let flats = [flat("p_a", 1000.0, true, 0.25), flat("p_b", 3000.0, true, 0.75)];
    let g = split(&Key::ByUse, 2000.0, 0.0, &flats);
    assert!(near(g.flats[0].0, 500.0) && near(g.flats[1].0, 1500.0), "{g:?}");
    assert!(near(g.to_common, 0.0) && near(g.to_grid, 0.0));
    let g = split(&Key::ByUse, 5000.0, 600.0, &flats);
    assert!(near(g.flats[0].0, 1000.0) && near(g.flats[1].0, 3000.0), "{g:?}");
    assert!(near(g.to_common, 600.0) && near(g.to_grid, 400.0), "{g:?}");
    // The common use by each flat's share of the day's draw.
    assert!(near(g.flats[0].1, 150.0) && near(g.flats[1].1, 450.0), "{g:?}");
}

/// `fixed` A 0.5 and B 0.3 against 2 kW: A takes its 1 kWh, all it drew,
/// B its 0.6 kWh, 0.4 kWh left; a share above what a flat drew is capped.
#[test]
fn fixed_shares_are_capped_at_a_flats_use() {
    let key = Key::Fixed(vec![("p_a".into(), 0.5), ("p_b".into(), 0.3)]);
    let flats = [flat("p_a", 1000.0, true, 0.0), flat("p_b", 3000.0, true, 0.0)];
    let g = split(&key, 2000.0, 0.0, &flats);
    assert!(near(g.flats[0].0, 1000.0) && near(g.flats[1].0, 600.0), "{g:?}");
    assert!(near(g.to_grid, 400.0));
    let g = split(
        &key,
        4000.0,
        1000.0,
        &[flat("p_a", 500.0, true, 0.0), flat("p_b", 3000.0, true, 0.0)],
    );
    assert!(near(g.flats[0].0, 500.0) && near(g.flats[1].0, 1200.0), "{g:?}");
    // The common use by the shares; what they leave stays the building's.
    assert!(near(g.flats[0].1, 500.0) && near(g.flats[1].1, 300.0), "{g:?}");
}

/// `equal` among the flats occupied in the step: a vacant flat takes none
/// of the sun or the common use.
#[test]
fn equal_among_occupied_flats_only() {
    let flats = [
        flat("p_a", 2000.0, true, 0.0),
        flat("p_b", 2000.0, true, 0.0),
        flat("p_c", 2000.0, false, 0.0),
    ];
    let g = split(&Key::Equal, 3000.0, 400.0, &flats);
    assert!(
        near(g.flats[0].0, 1500.0) && near(g.flats[1].0, 1500.0) && near(g.flats[2].0, 0.0),
        "{g:?}"
    );
    assert!(near(g.flats[0].1, 200.0) && near(g.flats[2].1, 0.0), "{g:?}");
}

/// What the flats leave goes to the common use of the step, the rest to
/// the grid; no flat drew: all of it.
#[test]
fn the_sun_left_goes_to_the_common_use_then_the_grid() {
    let flats = [flat("p_a", 0.0, true, 0.0)];
    let g = split(&Key::ByUse, 1000.0, 300.0, &flats);
    assert!(
        near(g.flats[0].0, 0.0) && near(g.to_common, 300.0) && near(g.to_grid, 700.0),
        "{g:?}"
    );
}

/// A setting kept with its moment comes back as it was; sharing off reads
/// as none.
#[test]
fn settings_are_kept_with_their_moments() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    assert!(history_of(&c).unwrap().is_empty());
    let s = Setting {
        solar: vec![PartRef {
            device: "d_roof".into(),
            part: "main".into(),
        }],
        common: Vec::new(),
        key: KeySetting {
            kind: "by_use".into(),
            shares: None,
        },
        solar_price: Some(Price { per_kwh: 0.15 }),
        common_price: None,
        since: None,
    };
    put(&c, 10, Some(&s)).unwrap();
    put(&c, 20, None).unwrap();
    let h = history_of(&c).unwrap();
    assert_eq!(h, vec![(10, Some(s)), (20, None)]);
}

// ------------------------------------------------------------------ the draw netted

fn meter(hour: i64, d: f64, r: f64) -> Meter {
    Meter {
        hours: [BTreeMap::from([(hour, d)]), BTreeMap::from([(hour, r)])],
        fives: BTreeMap::new(),
    }
}

/// A flat's draw is netted across its grid parts as its own answer nets
/// them: a phase drawing 1 kWh beside one returning 0.4 kWh drew 0.6 kWh;
/// counted apart, 1 kWh.
#[test]
fn a_flats_draw_is_netted_as_its_answer_nets_it() {
    let h = 0;
    let grid = [meter(h, 1000.0, 0.0), meter(h, 0.0, 400.0)];
    assert!(near(drawn_of(&grid, false, h, false).0, 600.0));
    assert!(near(drawn_of(&grid, true, h, false).0, 1000.0));
}

// ------------------------------------------------------------------ through the API

/// A building with a roof inverter, a lift and its light in the common
/// areas, and two flats with their grid meters, the 5-minute rows of the
/// hour before the last midnight: flat A draws 1 kWh in the hour's first
/// half, flat B 3 kWh evenly, the roof gives 2 kWh evenly. Shared `by_use`
/// step by step, A takes 0.4 kWh (by the hour it would be 0.5) and B
/// 1.6 kWh.
#[tokio::test]
async fn shared_solar_through_the_api() {
    use axum::http::StatusCode;
    use homesm_base::time::{DAY, HOUR, MINUTE, now_ms};
    use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
    use rusqlite::params;
    use serde_json::json;

    use crate::api::tests::{As, call, home, person, session};
    use crate::energy::roles::{PartEnergy, PartRef as RoleRef};
    use crate::model::{FIRST_HOME, Rights};

    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let ask = async |method: &str, path: &str, body: Option<Json>| {
        let r = call(c, As::Cookie(&sa), Some("127.0.0.1"), method, path, body, &[]).await;
        (r.status, r.json)
    };
    let (st, _) = ask("GET", "/installation/energy-sharing", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "outside a building");
    let (st, i) = ask(
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    let mut flats = Vec::new();
    for n in ["Flat 1", "Flat 2"] {
        let (st, f) = ask(
            "POST",
            "/installation/homes",
            Some(json!({ "name": n, "kind": "residence" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{f}");
        flats.push(f["id"].as_str().unwrap_or_default().to_owned());
    }
    for f in &flats {
        crate::api::tests::energy_on(c, f).await;
    }
    let dev = |id: &str| {
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            Availability::Online,
            vec![Part::new(
                "main",
                vec![PartCapability::new("energy_meter").with_values(&["exported"])],
            )],
        )
        .kind("energy_meter")
        .model("Test")
    };
    c.module_devices(
        "zigbee",
        vec![
            dev("roof"),
            dev("lift"),
            dev("light"),
            dev("meter_a"),
            dev("meter_b"),
        ],
        true,
    );
    let id = |m: &str| {
        lock(&c.model)
            .device_id_for("zigbee", m)
            .cloned()
            .unwrap_or_default()
    };
    let (roof, lift, light, ma, mb) = (id("roof"), id("lift"), id("light"), id("meter_a"), id("meter_b"));
    {
        let mut m = lock(&c.model);
        for (d, home, role, parent) in [
            (&roof, FIRST_HOME.to_owned(), Role::Solar, None),
            (&lift, FIRST_HOME.to_owned(), Role::Consumer, None),
            (
                &light,
                FIRST_HOME.to_owned(),
                Role::Consumer,
                Some(RoleRef::new(&lift, "main")),
            ),
            (&ma, flats[0].clone(), Role::Grid, None),
            (&mb, flats[1].clone(), Role::Grid, None),
        ] {
            if let Some(x) = m.devices.get_mut(d) {
                x.home = home;
                x.parts.entry("main".to_owned()).or_default().energy = Some(PartEnergy {
                    role: Some(role),
                    parent,
                    ..PartEnergy::default()
                });
            }
        }
        let t = crate::energy::tariffs::fixed(0.3, "EUR", None);
        m.tariffs.set(FIRST_HOME, Some(t.clone()));
        m.tariffs.set(&flats[0], Some(t.clone()));
        m.tariffs.set(&flats[1], Some(t));
    }
    let value = |d: &str, v: &str| {
        lock(&c.model)
            .value_id(&(
                d.to_owned(),
                "main".to_owned(),
                "energy_meter".to_owned(),
                v.to_owned(),
            ))
            .0
    };
    let (sun, da, db) = (
        value(&roof, "exported"),
        value(&ma, "imported"),
        value(&mb, "imported"),
    );
    let lifted = value(&lift, "imported");
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let now = now_ms();
    let midnight = crate::energy::periods::midnight(&tz, tz.local_day(now));
    let hour = midnight - 2 * HOUR;
    c.db.call(move |dbs| {
        let put = |table: &str, col: &str, bucket: i64, v: i64, t: i64, x: f64| {
            dbs.stats
                .execute(
                    &format!(
                        "INSERT INTO {table} ({col}, value_id, start, sum, last, n) VALUES (?2 / {bucket}, ?1, ?2, ?3, ?3, 1)"
                    ),
                    params![v, t, x],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        // The lift's own use: the common areas have days of their own.
        for (v, x) in [(sun, 2000.0), (da, 1000.0), (db, 3000.0), (lifted, 100.0)] {
            put("stat_hour", "d", crate::db::HOUR_BUCKET, v, hour, x)?;
        }
        for k in 0..12 {
            let t = hour + k * 5 * MINUTE;
            put("stat_5min", "q", crate::db::FIVE_BUCKET, sun, t, 2000.0 / 12.0)?;
            put("stat_5min", "q", crate::db::FIVE_BUCKET, db, t, 250.0)?;
            put("stat_5min", "q", crate::db::FIVE_BUCKET, da, t, if k < 6 { 1000.0 / 6.0 } else { 0.0 })?;
        }
        Ok(())
    })
    .await
    .unwrap();
    // Checked at its fields: a role that does not fit, shares above 1, a
    // part beside a part above it in the tree.
    let part = |d: &str| json!({ "device": d, "part": "main" });
    let put = async |body: Json| ask("PUT", "/installation/energy-sharing", Some(body)).await;
    let (st, e) = put(json!({ "solar": [part(&ma)], "common": [], "key": { "kind": "by_use" } })).await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/solar/0")),
        "{e}"
    );
    let (st, e) = put(json!({ "solar": [part(&roof)], "common": [],
        "key": { "kind": "fixed", "shares": [{ "home": flats[0], "share": 0.7 }, { "home": flats[1], "share": 0.6 }] } }))
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        e["error"]["message"].as_str().unwrap_or("").contains("1.3"),
        "{e}"
    );
    let (st, e) = put(
        json!({ "solar": [part(&roof)], "common": [part(&lift), part(&light)], "key": { "kind": "by_use" } }),
    )
    .await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/common/1")),
        "{e}"
    );
    // Set, recorded, and every home's days made again from its day.
    let good = json!({ "solar": [part(&roof)], "common": [], "key": { "kind": "by_use" }, "solar_price": { "per_kwh": 0.15 } });
    let (st, g) = put(good).await;
    assert_eq!(st, StatusCode::OK, "{g}");
    let homes = [FIRST_HOME.to_owned(), flats[0].clone(), flats[1].clone()];
    let marks =
        c.db.call(move |dbs| {
            let mut out = Vec::new();
            for h in &homes {
                out.push(crate::energy::days::mark_of(&dbs.stats, h)?);
            }
            dbs.home
                .execute("UPDATE energy_sharing SET since = ?1", [hour - DAY])
                .map_err(|e| e.to_string())?;
            Ok(out)
        })
        .await
        .unwrap();
    assert!(marks.iter().all(Option::is_some), "{marks:?}");
    // The flat's answer of the hour: its share inside its balance.
    let base = crate::pictures::asker(&lock(&c.model), FIRST_HOME, &amy).unwrap();
    let pa = Principal {
        home: flats[0].clone(),
        ..base.clone()
    };
    let q = |from: i64, to: i64| crate::energy::EnergyQuery {
        from: Some(homesm_base::time::format_rfc3339(from)),
        to: Some(homesm_base::time::format_rfc3339(to)),
        ..Default::default()
    };
    let a = crate::energy::figures(c, &pa, &q(hour, hour + HOUR), now)
        .await
        .unwrap();
    let solar = a["shared"]["solar_wh"].as_f64().unwrap_or(0.0);
    assert!((solar - 400.0).abs() < 0.2, "by step, not by the hour's 500: {a}");
    assert_eq!(a["grid"]["drawn_wh"], json!(1000.0), "the meter's own: {a}");
    let public = 1000.0 - solar;
    assert!(
        (a["grid"]["cost"].as_f64().unwrap_or(0.0) - public / 1000.0 * 0.3).abs() < 1e-3,
        "{a}"
    );
    assert!(
        (a["shared"]["solar_cost"].as_f64().unwrap_or(0.0) - solar / 1000.0 * 0.15).abs() < 1e-3,
        "{a}"
    );
    let sun_home = a["flows"]
        .as_array()
        .and_then(|l| l.iter().find(|f| f["from"] == "sun" && f["to"] == "home"))
        .and_then(|f| f["wh"].as_f64())
        .unwrap_or(0.0);
    assert!((sun_home - solar).abs() < 0.2, "{a}");
    assert!(
        (a["ratios"]["self_sufficiency"].as_f64().unwrap_or(0.0) - 0.4).abs() < 0.002,
        "{a}"
    );
    assert!(
        a.to_string().find(&flats[1]).is_none(),
        "nothing of the other flat: {a}"
    );
    let b = crate::energy::figures(
        c,
        &Principal {
            home: flats[1].clone(),
            ..base.clone()
        },
        &q(hour, hour + HOUR),
        now,
    )
    .await
    .unwrap();
    assert!(
        (b["shared"]["solar_wh"].as_f64().unwrap_or(0.0) - 1600.0).abs() < 0.2,
        "{b}"
    );
    // The common areas' answer: where everything went.
    let s = crate::energy::figures(c, &base, &q(hour, hour + HOUR), now)
        .await
        .unwrap();
    assert_eq!(s["sharing"]["to_flats_wh"], json!(2000.0), "{s}");
    // The rollup keeps each day's shares: a flat's own, the common areas'
    // every flat's.
    crate::energy::days::roll_at(c, now).await;
    let (fa, f2) = (flats[0].clone(), flats[1].clone());
    let docs =
        c.db.call(move |dbs| {
            let day = tz.local_day(hour);
            let a = crate::energy::days::doc_of(&dbs.stats, &fa, day)?;
            let s = crate::energy::days::doc_of(&dbs.stats, FIRST_HOME, day)?;
            Ok((a.and_then(|d| d.shared), s.and_then(|d| d.shared)))
        })
        .await
        .unwrap();
    let (da_doc, s_doc) = (docs.0.unwrap(), docs.1.unwrap());
    assert!(
        (da_doc.flats[&flats[0]][0] - 400.0).abs() < 0.2 && !da_doc.flats.contains_key(&f2),
        "{da_doc:?}"
    );
    assert_eq!(s_doc.flats.len(), 2);
    // The record of changes holds it; its undo turns sharing off again.
    let cid: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT id FROM change WHERE what = 'energy_sharing.changed' ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let (st, u) = ask("POST", &format!("/changes/c_{cid}/undo"), Some(json!({}))).await;
    assert!(st.is_success(), "{u}");
    let (_, g) = ask("GET", "/installation/energy-sharing", None).await;
    assert_eq!(g, Json::Null, "undone");
    // The core's own change: the roof leaves the common areas, and with no
    // part left sharing is off; a flat removed leaves its fixed share.
    let (st, _) = put(json!({ "solar": [part(&roof)], "common": [part(&lift)],
        "key": { "kind": "fixed", "shares": [{ "home": flats[0], "share": 0.5 }, { "home": flats[1], "share": 0.3 }] } }))
    .await;
    assert_eq!(st, StatusCode::OK);
    if let Some(d) = lock(&c.model).devices.get_mut(&roof) {
        d.home.clone_from(&flats[0]);
    }
    lock(&c.model).building.homes.remove(&flats[1]);
    tidy(c).await;
    let (_, g) = ask("GET", "/installation/energy-sharing", None).await;
    assert_eq!(g["solar"], json!([]), "{g}");
    assert_eq!(g["common"], json!([part(&lift)]), "{g}");
    assert_eq!(
        g["key"]["shares"],
        json!([{ "home": flats[0], "share": 0.5 }]),
        "{g}"
    );
    if let Some(d) = lock(&c.model).devices.get_mut(&lift) {
        d.home.clone_from(&flats[0]);
    }
    tidy(c).await;
    let (_, g) = ask("GET", "/installation/energy-sharing", None).await;
    assert_eq!(g, Json::Null, "no part left: off");
    let by_core: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM change WHERE what = 'energy_sharing.changed' AND by IS NULL",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(by_core, 2);
}
