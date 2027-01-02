//! The past written over a home whose devices were asked what they say at a
//! moment here and there while its story was told: whole hours in place of
//! the gaps between them, every total once, one entry for one change, and
//! the same figures at now as the devices' own.

use homesm_base::Quality;
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::demo::MODULE;
use crate::model::Rights;

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("sim_id", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
}

/// Where the simulated meters stood before the household began.
const BEFORE: f64 = 4_200_000.0;

const COUNTERS: [(&str, &str, What); 6] = [
    ("grid", "imported", What::GridIn),
    ("grid", "exported", What::GridOut),
    ("solar", "exported", What::Solar),
    ("battery", "imported", What::BatteryIn),
    ("battery", "exported", What::BatteryOut),
    ("kettle", "imported", What::Kettle),
];

/// What the devices say at `t`, by the household the module goes by.
fn says(house: &House, t: i64, lamp: bool) -> Vec<Reading> {
    let now = house.at(t);
    let sums = house.sums(t);
    let r = |d: &str, cap: &str, value: &str, data: Data| {
        Reading::new(d, "main", cap, value, data)
            .at(t)
            .quality(Quality::Fresh)
    };
    let mut out: Vec<Reading> = COUNTERS
        .iter()
        .map(|(d, value, what)| {
            let wh = (BEFORE + sums.get(*what)).round();
            r(d, "energy_meter", value, Data::Number(wh))
        })
        .collect();
    let w = |d: &str, x: f64| r(d, "power_measurement", "power", Data::Number(x.round()));
    out.push(w("grid", now.grid()));
    out.push(w("solar", -now.get(What::Solar)));
    out.push(w("kettle", now.get(What::Kettle)));
    out.push(r(
        "climate",
        "temperature_measurement",
        "temperature",
        Data::Number(21.3),
    ));
    out.push(r("lamp", "onoff", "on", Data::Bool(lamp)));
    out.push(r("door", "contact", "open", Data::Bool(false)));
    let here = house.out_at(Who::Eva, t).is_none();
    out.push(r("phone", "presence", "present", Data::Bool(here)));
    out
}

const FILE: &str = r#"{
  "format": 1, "days": 10, "long_days": 60,
  "homes": [{
    "home": "p_home", "house": "family",
    "meters": [
      { "of": "sim:grid energy_meter.imported", "what": ["grid_in"] },
      { "of": "sim:grid energy_meter.exported", "what": ["grid_out"] },
      { "of": "sim:solar energy_meter.exported", "what": ["solar"] },
      { "of": "sim:battery energy_meter.imported", "what": ["battery_in"] },
      { "of": "sim:battery energy_meter.exported", "what": ["battery_out"] },
      { "of": "sim:kettle energy_meter.imported", "what": ["kettle"] }
    ],
    "rooms": { "living": [{ "who": ["eva", "mia"], "when": [{ "from": "dinner", "to": "tv_end" }] }] },
    "people": [{ "person": "eva", "who": "eva", "by": "sim:phone", "sources": ["sim:phone presence.present"] }],
    "modes": true,
    "numbers": [
      { "of": "sim:grid power_measurement.power", "every": 5, "keep": "long", "like": { "power": { "grid_in": 1, "grid_out": -1 } } },
      { "of": "sim:kettle power_measurement.power", "every": 5, "like": { "power": { "kettle": 1 } } },
      { "of": "sim:climate temperature_measurement.temperature", "keep": "long",
        "like": { "room": { "room": "living", "set": 21.5, "night": 19.5, "away": 18, "sun": 0.8 } }, "noise": 0.05 }
    ],
    "states": [
      { "of": "sim:lamp onoff.on", "rest": false, "is": true, "year": true, "level": 60, "when": [
        { "from": "dinner-0:50~5", "to": "good_night", "by": "eva", "end_by": "rule:good_night" }] },
      { "of": "sim:door contact.open", "rest": false, "is": true, "when": [
        { "each": "passes", "from": "-0:00:12", "to": "+0:00:35", "by": "who" }] }
    ],
    "bills": [{ "by": "eva", "month": 2, "times": 1.01, "entered": 9 }]
  }]
}"#;

async fn rows(core: &Arc<Core>, sql: &'static str, value: i64) -> Vec<(i64, f64)> {
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let mut st = dbs.stats.prepare(sql).map_err(e)?;
            let all = st
                .query_map([value], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(e)?
                .collect::<Result<_, _>>()
                .map_err(e)?;
            Ok(all)
        })
        .await
        .unwrap()
}

/// Of every week's file: what `sql` finds, its first column a time.
async fn of_weeks(core: &Arc<Core>, sql: &'static str, arg: String) -> Vec<(i64, String)> {
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let mut out: Vec<(i64, String)> = Vec::new();
            for week in dbs.week_names() {
                let conn = dbs.history_named(&week)?;
                let mut st = conn.prepare(sql).map_err(e)?;
                let all = st.query_map([&arg], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
                for x in all {
                    out.push(x.map_err(e)?);
                }
            }
            out.sort();
            Ok(out)
        })
        .await
        .unwrap()
}

const HOURS: &str = "SELECT start, sum FROM stat_hour WHERE value_id = ?1 ORDER BY start";
const FIVES: &str = "SELECT start, sum FROM stat_5min WHERE value_id = ?1 ORDER BY start";

/// The local time the home is made at, in a process of its own.
const TOLD_AT: &str = "HOMESM_TEST_TOLD_AT";
/// Where the households of the story are.
const LONDON: &str = "Europe/London";

/// The time a test is given, and the home's time zone after a space:
/// London's when there is none.
fn told_at() -> (i64, String) {
    let given = std::env::var(TOLD_AT).unwrap();
    let (at, zone) = given.split_once(' ').unwrap_or((&given, LONDON));
    (homesm_base::time::parse_rfc3339(at).unwrap(), zone.to_owned())
}

/// A home in a time zone.
async fn home_in(zone: &str) -> crate::api::tests::Home {
    let h = home().await;
    let mut m = lock(&h.core.model);
    m.meta.time_zone = zone.to_owned();
    m.meta.tz = homesm_base::tz::TimeZone::named(zone).unwrap();
    drop(m);
    h
}

/// The family in the home's time zone, made at `made`.
fn family_in(core: &Core, made: i64) -> House {
    let mut p = Params::of(Kind::Family, made);
    p.zone = core.home_time_zone("p_home");
    House::new(p)
}

/// The home made at hours that are the same whenever this runs: a home full
/// in the evening and asleep at night, empty in the morning, Eva just out
/// (she left within the delay her leaving is held for) and about to come
/// back. The clock is the whole process's: each has a process of its own.
#[test]
fn a_past_over_the_moments_of_a_story() {
    in_processes(
        "a_past_told_at_its_hour",
        &[
            "2027-01-12T18:30:00+00:00",
            "2027-01-13T04:00:00+00:00",
            "2027-01-14T10:20:00+00:00",
            "2027-01-13T14:31:00+00:00",
            "2027-01-13T14:48:00+00:00",
            "2027-01-15T13:06:00+00:00",
            "2027-07-14T22:10:00+01:00",
            // Where the clock differs from UTC in winter too.
            "2027-01-12T18:30:00-05:00 America/New_York",
            "2027-01-14T10:20:00-05:00 America/New_York",
        ],
    );
}

/// Runs an ignored test once for each time, side by side, each in a process
/// of its own whose clock it sets.
fn in_processes(test: &str, times: &[&str]) {
    let told: Vec<_> = times
        .iter()
        .map(|at| {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("demo::past::tests::{test}")])
                .args(["--ignored", "--nocapture"])
                .env(TOLD_AT, at)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            (at, child)
        })
        .collect();
    for (at, child) in told {
        let out = child.wait_with_output().unwrap();
        let said = |all: &[u8]| String::from_utf8_lossy(all).into_owned();
        let (text, wrong) = (said(&out.stdout), said(&out.stderr));
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{at}: {text}{wrong}"
        );
    }
}

/// The home made at every quarter hour of seven days, in winter and in
/// summer: whoever is out is out from its first moment on, and no wait for a
/// leaving or for an empty home is left running.
#[test]
fn no_leaving_is_left_running_when_the_home_is_shown() {
    let from = [
        "2027-01-11T00:00:00+00:00",
        "2027-06-07T00:00:00+01:00",
        "2027-01-11T00:00:00-05:00 America/New_York",
    ];
    in_processes("everyone_is_where_the_day_has_them", &from);
}

#[tokio::test]
#[ignore = "the test above runs it from its days on"]
async fn everyone_is_where_the_day_has_them() {
    use crate::presence::Where;
    use homesm_rules::Occupancy;
    let (begin, zone) = told_at();
    let set = |t: i64| homesm_base::time::set_past(homesm_base::time::machine_ms() - t);
    set(begin);
    let h = home_in(&zone).await;
    let core = &h.core;
    let family = [
        ("eva", Who::Eva),
        ("mark", Who::Mark),
        ("mia", Who::Mia),
        ("leo", Who::Leo),
    ];
    let phones = family.map(|(name, _)| device(name, "phone", &["presence"]));
    core.module_devices(MODULE, phones.to_vec(), true);
    let mut people = Vec::new();
    for (name, who) in family {
        let id = person(core, name, Rights::administrator()).await;
        let phone = lock(&core.model).device_id_for(MODULE, name).cloned().unwrap();
        let seen = json!({ "role": "resident", "tracking": true, "share": "household",
            "sources": [{ "device": phone, "part": "main" }], "leave_delay": "PT10M" });
        let s = session(core, &id);
        let path = format!("/people/{id}/presence");
        let r = call(core, As::Cookie(&s), None, "PUT", &path, Some(seen), &[]).await;
        assert!(r.status.is_success(), "{}", r.json);
        people.push((id, name, who));
    }
    // It waits for the last movement before it counts itself empty.
    let sensor = ("d_motion".to_owned(), "main".to_owned());
    lock(&core.model)
        .presence
        .at("p_home")
        .household
        .parts
        .push(sensor);
    let mut empty = 0;
    let mut house = family_in(core, begin);
    for quarter in 0..7 * 96 {
        let t = begin + quarter * 15 * MINUTE + 20_000;
        set(t);
        if quarter % 96 == 0 {
            house = family_in(core, t);
        }
        let here = |who: Who| house.out_at(who, t).is_none();
        let says = people.iter().map(|(_, name, who)| {
            Reading::new(*name, "main", "presence", "present", Data::Bool(here(*who)))
                .at(t)
                .quality(Quality::Fresh)
        });
        core.module_readings(MODULE, says.collect());
        // As the maker does ([`crate::demo::maker`], `counted_out`).
        for _ in 0..3 {
            let mut quiet = 0;
            while quiet < 4 {
                quiet = if crate::presence::due(core) { 0 } else { quiet + 1 };
                tokio::task::yield_now().await;
            }
            crate::presence::past::count_out(core);
        }
        let m = lock(&core.model);
        let hp = &m.presence.homes["p_home"];
        let when = homesm_base::time::format_rfc3339(t);
        for (id, name, who) in &people {
            let s = &hp.state[id];
            assert_eq!(s.state == Where::Home, here(*who), "{name} at {when}: {s:?}");
            assert!(s.leave_from.is_none(), "{name} at {when}: {s:?}");
        }
        assert!(hp.house.emptying.is_none(), "{when}: {:?}", hp.house);
        let nobody = people.iter().all(|p| !here(p.2));
        assert_eq!(hp.house.occupancy == Occupancy::NobodyHome, nobody, "{when}");
        // No child is at home without a grown-up.
        let child = here(Who::Mia) || here(Who::Leo);
        assert!(!child || here(Who::Eva) || here(Who::Mark), "{when}");
        empty += usize::from(nobody);
    }
    assert!(empty > 40, "{empty}");
}

#[tokio::test]
#[ignore = "the test above runs it at its hours"]
async fn a_past_told_at_its_hour() {
    let (at, zone) = told_at();
    homesm_base::time::set_past(homesm_base::time::machine_ms() - at);
    let h = home_in(&zone).await;
    let core = &h.core;
    let eva = person(core, "eva", Rights::administrator()).await;
    let s = session(core, &eva);
    let made = homesm_base::time::now_ms();
    let house = family_in(core, made);
    let meter = ["energy_meter", "power_measurement"];
    core.module_devices(
        MODULE,
        vec![
            device("grid", "grid_meter", &meter),
            device("solar", "solar_inverter", &meter),
            device("battery", "home_battery", &meter),
            device("kettle", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device("climate", "climate_sensor", &["temperature_measurement"]),
            device("lamp", "light", &["onoff"]),
            device("door", "contact_sensor", &["contact"]),
            device("phone", "phone", &["presence"]),
        ],
        true,
    );
    let id = |sim: &str| lock(&core.model).device_id_for(MODULE, sim).cloned().unwrap();
    let ask = async |method: &str, path: &str, body: Option<Json>| {
        let r = call(core, As::Cookie(&s), None, method, path, body, &[]).await;
        assert!(r.status.is_success(), "{method} {path}: {}", r.json);
        r.json
    };

    let seen = json!([{ "device": id("phone"), "part": "main" }]);
    let seen = json!({ "role": "resident", "tracking": true, "share": "household", "sources": seen, "leave_delay": "PT0S" });
    ask("PUT", &format!("/people/{eva}/presence"), Some(seen)).await;
    ask("PUT", "/presence/home-mode", Some(json!({ "mode": "home" }))).await;

    // The story: the devices are asked at a moment here and there, a rule
    // switches the lamp on two of the evenings.
    let zone = core.home_time_zone("p_home");
    let today = zone.local_day(made);
    let moment = |days: i64, h: u32, m: u32| zone.at_day_time(today - days, h * 3600 + m * 60);
    for (days, hour, minute, lamp) in [
        (95, 9, 0, false),
        (40, 12, 30, false),
        (12, 13, 48, false),
        (6, 6, 31, false),
        (6, 17, 52, true),
        (3, 22, 41, false),
        (1, 7, 35, false),
        (1, 18, 5, true),
    ] {
        let t = moment(days, hour, minute);
        core.module_readings(MODULE, says(&house, t, lamp));
        core.flush(true).await;
    }
    core.module_readings(MODULE, says(&house, made, false));
    let lamp = id("lamp");
    let subject = |t: i64, on: bool, by: Option<&str>| {
        let cause = by.map(|b| Cause {
            by: CauseBy::Rule,
            id: Some(b.into()),
            parent: None,
        });
        lock(&core.history).activity(
            t,
            "change",
            (Some(&lamp), Some("main"), Some("onoff"), Some("on")),
            Some(&json!(on)),
            None,
            cause.as_ref(),
            None,
            "p_home",
        );
    };
    let runs = [moment(6, 17, 52), moment(1, 18, 5)];
    subject(runs[0], true, Some("dinner_ready"));
    subject(runs[1], true, Some("dinner_ready"));
    // One the clock's jump made, which nobody did.
    subject(moment(3, 22, 41), false, None);
    // Nor did she come home at noon: the clock went there for a run. She
    // signed in then, and a routine put the home in its night.
    let noon = moment(2, 12, 0);
    let night = house.plan(moment(2, 12, 0)).good_night.unwrap() - 7 * MINUTE;
    let log = |t: i64, what: &str, data: Option<Json>, by: CauseBy, id: &str, text: &str| {
        let cause = Cause {
            by,
            id: Some(id.into()),
            parent: None,
        };
        let subject = (None, None, None, None);
        let text = Some(text.to_owned());
        lock(&core.history).activity(
            t,
            what,
            subject,
            data.as_ref(),
            None,
            Some(&cause),
            text,
            "p_home",
        );
    };
    let came = json!({ "person": eva, "place": "p_home", "home": true });
    log(
        noon,
        "person",
        Some(came),
        CauseBy::Module,
        MODULE,
        "Eva arrived home",
    );
    log(noon, "person", None, CauseBy::Person, &eva, "signed in");
    let mode = json!({ "home_mode": "night", "place": "p_home" });
    log(
        night,
        "presence",
        Some(mode.clone()),
        CauseBy::Routine,
        "good_night",
        "night",
    );
    log(noon, "presence", Some(mode), CauseBy::Module, MODULE, "a jump");
    // The night before all went to sleep by it, which says no mode.
    let asleep = house.plan(moment(3, 12, 0)).good_night.unwrap() + 6 * MINUTE;
    let all = json!({ "occupancy": "everyone_asleep", "place": "p_home" });
    log(
        asleep,
        "presence",
        Some(all),
        CauseBy::Routine,
        "good_night",
        "asleep",
    );
    core.flush(true).await;

    let tariffs = json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
        { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 9, "per": "month" } }
    ] } } });
    ask("PUT", "/energy/tariffs", Some(tariffs)).await;
    let roles = ask("GET", "/energy/roles", None).await;
    for q in roles["questions"].as_array().unwrap() {
        let body = json!({ "device": q["device"], "ask": q["ask"], "yes": true });
        ask("POST", "/energy/roles/answer", Some(body)).await;
    }

    let doc: Json = serde_json::from_str(FILE).unwrap();
    let names = HashMap::from([("eva".to_owned(), json!({ "id": eva }))]);
    let devices: HashMap<String, String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .map(|d| (d.module_device.clone(), d.id.clone()))
        .collect();
    let told = Told {
        doc: Some(&doc),
        folder: Path::new("demo"),
        names: &names,
        devices: &devices,
        now: made,
        houses: Houses::default(),
    };
    write(core, &told).await.unwrap();
    let now = homesm_base::time::now_ms();

    let value = |sim: &str, cap: &str, v: &str| {
        let key: ValueNames = (id(sim), "main".into(), cap.into(), v.into());
        lock(&core.model).value_ids.get(&key).copied().unwrap()
    };
    let open = now - now.rem_euclid(HOUR);
    for (sim, name, what) in COUNTERS {
        let id = value(sim, "energy_meter", name);
        let hours = rows(core, HOURS, id).await;
        let (first, last) = (hours.first().unwrap().0, hours.last().unwrap().0);
        // Every hour once, from the first to the one that ended last.
        assert_eq!(last, open - HOUR, "{sim}");
        assert_eq!(
            hours.len() as i64,
            (open - first) / HOUR,
            "{sim}: {}",
            hours.len()
        );
        let sum: f64 = hours.iter().map(|r| r.1).sum();
        let used = house.total(what, open) - house.total(what, first);
        assert!((sum - used).abs() < 2.0, "{sim} {name}: {sum} for {used}");
        // Each of them what the household used in it: no gap spread.
        for (t, wh) in &hours {
            let is = house.total(what, t + HOUR) - house.total(what, *t);
            assert!((wh - is).abs() <= 1.01, "{sim} {name}: {wh} for {is}");
        }
        let fives = rows(core, FIVES, id).await;
        let from = hour_after(fives.first().unwrap().0);
        let small: f64 = fives
            .iter()
            .filter(|r| (from..open).contains(&r.0))
            .map(|r| r.1)
            .sum();
        let large: f64 = hours.iter().filter(|r| r.0 >= from).map(|r| r.1).sum();
        assert!((small - large).abs() < 1e-6, "{sim}: {small} for {large}");
    }

    // One entry for one change, those of the story among them, and each
    // change another state than the one before.
    const CHANGES: &str = "SELECT t, data || ' ' || coalesce(cause_id, '-') FROM activity
        WHERE what = 'change' AND device = ?1";
    let changes = of_weeks(core, CHANGES, id("lamp")).await;
    let said: Vec<&(i64, String)> = changes.iter().filter(|c| c.1 == "true dinner_ready").collect();
    assert_eq!(said.iter().map(|c| c.0).collect::<Vec<_>>(), runs, "{changes:?}");
    assert!(
        changes
            .windows(2)
            .all(|w| w[0].1.split(' ').next() != w[1].1.split(' ').next()),
        "{changes:?}"
    );
    assert!(changes.iter().all(|c| c.0 <= now));
    for t in runs {
        let evening: Vec<_> = changes.iter().filter(|c| (c.0 - t).abs() < 90 * MINUTE).collect();
        assert_eq!(evening.len(), 1, "{evening:?}");
    }

    // She comes and goes at the hours of her plan, and at no other; what is
    // not of her presence stays.
    const PEOPLE: &str = "SELECT t, coalesce(json_extract(data, '$.home'), 'x') || text FROM activity
        WHERE what = 'person' AND ?1 = ?1 AND json_extract(data, '$.asleep') IS NULL";
    let came = of_weeks(core, PEOPLE, String::new()).await;
    assert_eq!(came.iter().filter(|c| c.1 == "xsigned in").count(), 1, "{came:?}");
    let goes: Vec<_> = came.iter().filter(|c| c.1 != "xsigned in").collect();
    assert!(goes.len() >= 8, "{came:?}");
    for (t, said) in &goes {
        let here = |t: i64| house.out_at(Who::Eva, t).is_none();
        let home = said.starts_with('1');
        assert!(
            here(t + SECOND) == home && here(t - SECOND) != home,
            "{t}: {said}"
        );
    }
    // She sleeps when the house goes quiet, and gets up in the morning.
    const NIGHTS: &str = "SELECT t, json_extract(data, '$.asleep') || '' FROM activity
        WHERE what = 'person' AND ?1 = ?1 AND json_extract(data, '$.asleep') IS NOT NULL";
    let nights = of_weeks(core, NIGHTS, String::new()).await;
    assert!(nights.len() >= 14, "{nights:?}");
    assert!(nights.windows(2).all(|w| w[0].1 != w[1].1), "{nights:?}");
    let asleep_now = lock(&core.model).presence.homes["p_home"].state[&eva].asleep_since;
    let by_plan = house.plan(now).sleeps_at(Who::Eva, now);
    assert_eq!(asleep_now.is_some(), by_plan, "{asleep_now:?}");
    // The routine's night is the night of that day, told once.
    const MODES: &str =
        "SELECT t, coalesce(json_extract(data, '$.home_mode'), 'sleep') || ' ' || coalesce(cause_id, '-')
        FROM activity WHERE what = 'presence' AND ?1 = ?1";
    let modes = of_weeks(core, MODES, String::new()).await;
    let about: Vec<_> = modes
        .iter()
        .filter(|m| (m.0 - night).abs() < 45 * MINUTE)
        .collect();
    assert_eq!(about, [&(night, "night good_night".to_owned())], "{modes:?}");
    assert!(modes.iter().all(|m| m.0 != noon));
    let about = |m: &&(i64, String)| (m.0 - asleep).abs() < 45 * MINUTE && m.1.starts_with("night");
    let about: Vec<_> = modes.iter().filter(about).collect();
    assert_eq!(about, [&(asleep + SECOND, "night -".to_owned())], "{modes:?}");

    // Nothing after now, and the devices' own words at now.
    const SAMPLES: &str = "SELECT t, CAST(v AS TEXT) FROM sample WHERE value_id = ?1";
    let climate = value("climate", "temperature_measurement", "temperature");
    let read = of_weeks(core, SAMPLES, climate.to_string()).await;
    assert!(read.len() > 900, "{}", read.len());
    assert!(read.iter().all(|r| r.0 <= now));
    assert_eq!(read.last().unwrap().1, "21.3");

    // The Energy page's figures are the household's, and the parts of the
    // balance add up.
    let year = ask("GET", "/energy?period=year&group=month", None).await;
    let day = ask("GET", "/energy?period=day", None).await;
    let start = zone.at_day_time(today, 0);
    let figure = |v: &Json, a: &str, b: &str| v[a][b].as_f64().unwrap_or(f64::NAN);
    let drawn = house.total(What::GridIn, now) - house.total(What::GridIn, start);
    assert!(
        (figure(&day, "grid", "drawn_wh") - drawn).abs() < 30.0,
        "{drawn}: {day}"
    );
    let (y, _, _) = homesm_base::time::civil_from_days(today);
    let from = zone
        .at_day_time(homesm_base::time::days_from_civil(y, 1, 1), 0)
        .max(house.begins());
    let sun = house.total(What::Solar, now) - house.total(What::Solar, from);
    assert!(
        (figure(&year, "solar", "produced_wh") - sun).abs() < sun * 0.001 + 30.0,
        "{sun}: {year}"
    );

    // The bill is the home's own figures and a little.
    let bills = ask("GET", "/energy/bills", None).await;
    let share = bills[0]["check"]["difference"]["share"].as_f64().unwrap();
    assert!((0.2..1.5).contains(&share), "{bills}");

    // The devices go on: the hour that runs grows by what they say alone.
    let later = homesm_base::time::now_ms();
    core.module_readings(MODULE, says(&house, later, false));
    let day = ask("GET", "/energy?period=day", None).await;
    let drawn = house.total(What::GridIn, later) - house.total(What::GridIn, start);
    assert!(
        (figure(&day, "grid", "drawn_wh") - drawn).abs() < 30.0,
        "{drawn}: {day}"
    );
}

const SHORT: &str = r#"{
  "format": 1, "days": 10, "long_days": 60,
  "homes": [{
    "home": "p_home", "house": "family", "modes": true,
    "says": { "routine:announce": 6 },
    "states": [
      { "of": "sim:lamp onoff.on", "rest": false, "is": true, "when": [
        { "from": "wake", "to": "wake+0:20", "by": "eva" }] }
    ]
  }]
}"#;

/// Every time the files hold that lies after `now`, with where it is.
async fn after(core: &Arc<Core>, now: i64) -> Vec<String> {
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let mut out = Vec::new();
            let mut look = |conn: &rusqlite::Connection, table: &str, time: &str| {
                let sql = format!("SELECT count(*), coalesce(max({time}), 0) FROM {table} WHERE {time} > ?1");
                let (n, t): (i64, i64) = conn
                    .query_row(&sql, [now], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(e)?;
                if n > 0 {
                    out.push(format!("{table}: {n}, up to {} s after", (t - now) / 1000));
                }
                Ok::<_, String>(())
            };
            for (table, time) in [
                ("stat_hour", "start + 3600000"),
                ("stat_5min", "start + 300000"),
                ("energy_session", "end_at"),
            ] {
                look(&dbs.stats, table, time)?;
            }
            look(&dbs.state, "mode_change", "at")?;
            for week in dbs.week_names() {
                let conn = dbs.history_named(&week)?;
                for table in ["sample", "state_change", "activity"] {
                    look(conn, table, "t")?;
                }
            }
            Ok(out)
        })
        .await
        .unwrap()
}

/// Made for an evening, the late evening and the hour after midnight, with
/// rules that touched a lamp, a speaker and the alarm in the last two hours:
/// nothing lies after now, what they lit is lit, and what passes has passed.
#[tokio::test]
async fn nothing_of_the_past_lies_after_now() {
    for (hour, minute) in [(18, 30), (22, 30), (0, 20)] {
        let h = home_in(LONDON).await;
        let core = &h.core;
        let eva = person(core, "eva", Rights::administrator()).await;
        core.module_devices(
            MODULE,
            vec![
                device("lamp", "light", &["onoff"]),
                device("strip", "light", &["onoff"]),
                device("speaker", "speaker", &["media_playback"]),
                device("loud", "speaker", &["media_playback"]),
                device("alarm", "alarm_panel", &["alarm_panel"]),
                device("siren", "siren", &["siren"]),
            ],
            true,
        );
        let id = |sim: &str| lock(&core.model).device_id_for(MODULE, sim).cloned().unwrap();
        let says = |sim: &str, cap: &str, value: &str, data: Data| {
            let r = Reading::new(sim, "main", cap, value, data).quality(Quality::Fresh);
            core.module_readings(MODULE, vec![r]);
        };
        let text = |s: &str| Data::Text(s.into());
        for lamp in ["lamp", "strip"] {
            says(lamp, "onoff", "on", Data::Bool(false));
        }
        for speaker in ["speaker", "loud"] {
            says(speaker, "media_playback", "state", text("stopped"));
        }
        says("alarm", "alarm_panel", "state", text("disarmed"));
        says("siren", "siren", "active", Data::Bool(false));
        ask_mode(core, &eva).await;

        // The home is made for that hour of a Tuesday years from now: the
        // past goes by the moment it is told, not by the clock.
        let zone = core.home_time_zone("p_home");
        let day = homesm_base::time::days_from_civil(2040, 1, 17);
        let now = zone.at_day_time(day, hour * 3600 + minute * 60);
        let did = |ago: i64, sim: &str, value: (&str, &str), data: Json, by: (CauseBy, &str)| {
            let device = id(sim);
            let cause = Cause {
                by: by.0,
                id: Some(by.1.into()),
                parent: None,
            };
            lock(&core.history).activity(
                now - ago,
                "change",
                (Some(&device), Some("main"), Some(value.0), Some(value.1)),
                Some(&data),
                None,
                Some(&cause),
                None,
                "p_home",
            );
        };
        let (light, plays, alarm, siren) = (
            ("onoff", "on"),
            ("media_playback", "state"),
            ("alarm_panel", "state"),
            ("siren", "active"),
        );
        let rule = |id: &'static str| (CauseBy::Rule, id);
        did(35 * MINUTE, "lamp", light, json!(true), rule("dinner_ready"));
        did(110 * MINUTE, "strip", light, json!(true), rule("dinner_ready"));
        did(
            100 * MINUTE,
            "speaker",
            plays,
            json!("playing"),
            (CauseBy::Person, "eva"),
        );
        did(
            40 * MINUTE,
            "loud",
            plays,
            json!("playing"),
            (CauseBy::Routine, "announce"),
        );
        did(
            3 * SECOND,
            "loud",
            plays,
            json!("playing"),
            (CauseBy::Routine, "announce"),
        );
        did(50 * MINUTE, "alarm", alarm, json!("arming"), rule("leaving_home"));
        did(20 * SECOND, "siren", siren, json!(true), rule("siren_test"));
        core.flush(true).await;

        let doc: Json = serde_json::from_str(SHORT).unwrap();
        let names = HashMap::from([("eva".to_owned(), json!({ "id": eva }))]);
        let devices: HashMap<String, String> = lock(&core.model)
            .devices
            .values()
            .map(|d| (d.module_device.clone(), d.id.clone()))
            .collect();
        let told = Told {
            doc: Some(&doc),
            folder: Path::new("demo"),
            names: &names,
            devices: &devices,
            now,
            houses: Houses::default(),
        };
        // What the module is asked to keep, and for how long.
        let mut left = left(core, &told).await.unwrap();
        left.sort_by_key(|l| l["device"].to_string());
        let kept: Vec<(&str, i64)> = left
            .iter()
            .map(|l| {
                (
                    l["device"].as_str().unwrap(),
                    l["for_ms"].as_i64().unwrap() / MINUTE,
                )
            })
            .collect();
        let at = format!("{hour}:{minute:02}");
        assert_eq!(
            kept,
            [("alarm", 70), ("lamp", 85), ("speaker", 20), ("strip", 10)],
            "{at}"
        );
        assert_eq!(left[0]["to"], "armed_away");
        // It does.
        says("lamp", "onoff", "on", Data::Bool(true));
        says("strip", "onoff", "on", Data::Bool(true));
        says("speaker", "media_playback", "state", text("playing"));
        says("alarm", "alarm_panel", "state", text("armed_away"));
        write(core, &told).await.unwrap();

        assert_eq!(after(core, now).await, Vec::<String>::new(), "{at}");
        const CHANGES: &str = "SELECT t, data || ' ' || coalesce(cause_id, '-') FROM activity
            WHERE what = 'change' AND device = ?1";
        let lamp = of_weeks(core, CHANGES, id("lamp")).await;
        let last = lamp.last().unwrap();
        assert_eq!(last, &(now - 35 * MINUTE, "true dinner_ready".to_owned()), "{at}");
        let since = |sim: &str, cap: &str, value: &str| {
            let key: ValueNames = (id(sim), "main".into(), cap.into(), value.into());
            lock(&core.model).values[&key].since
        };
        assert_eq!(since("lamp", "onoff", "on"), now - 35 * MINUTE, "{at}");
        let armed = of_weeks(core, CHANGES, id("alarm")).await;
        let armed: Vec<(i64, &str)> = armed.iter().map(|c| (now - c.0, c.1.as_str())).collect();
        assert_eq!(
            armed,
            [
                (50 * MINUTE, "\"arming\" leaving_home"),
                (50 * MINUTE - 30 * SECOND, "\"armed_away\" -")
            ],
            "{at}"
        );
        // Said, and over; said just now, and the speaker is silent again
        // before the home is shown.
        let loud = of_weeks(core, CHANGES, id("loud")).await;
        assert_eq!(loud.len(), 4, "{at}: {loud:?}");
        assert_eq!(loud[1].0 - loud[0].0, 6 * SECOND);
        assert!(loud[3].0 <= now);
    }
}

/// The doors, the windows and the sensors of people of the demo's four
/// homes over a year of days: nobody shuts or opens anything by hand, and
/// nobody is seen, while nobody is there; and the alarm is off for Tom.
#[test]
fn nothing_moves_in_an_empty_house() {
    let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/past.json"));
    let doc: Json = serde_json::from_str(text).unwrap();
    let file = format::read(&doc).unwrap();
    // Summer lies in the middle of what is behind.
    let made = homesm_base::time::parse_rfc3339("2027-01-15T18:30:00+00:00").unwrap();
    let family = House::new(Params::of(Kind::Family, made));
    let (mut looked, mut cleaned, mut doors) = (0, 0, 0);
    for h in &file.homes {
        let kind = Kind::named(&h.house).unwrap();
        let house = House::new(Params::of(kind, made)).holding(3);
        let household = || Household {
            house: &house,
            family: &family,
        };
        let home = household();
        let p = house.params();
        for d in p.made_day() - 366..=p.made_day() {
            let free = p.days.free(d);
            let kind_of = DayKind {
                work: !free,
                school: p.days.school(d),
            };
            let day = home.day(d, kind_of);
            let nobody = |t: i64| kind != Kind::Studio && (day.plan.empty_at(t) || day.plan.away);
            let helped = |t: i64| {
                let there = |o: &homesm_house::Out| (o.from..=o.to).contains(&t);
                day.plan.visits.iter().any(there)
            };
            for t in &h.states {
                let name = named(&t.of);
                let seen = t.of.value == "occupied";
                let door = t.of.capability == "contact" && t.of.device != "sim:letterbox";
                // The porch is outdoors, where a fox may pass.
                if !(seen || door) || t.of.device == "sim:cb_motion" {
                    continue;
                }
                for w in &t.when {
                    // Whoever passes the door does it at that moment.
                    let passes = ["passes", "arrives", "leaves", "car_goes", "car_comes"];
                    if w.each.as_deref().is_some_and(|e| passes.contains(&e)) {
                        continue;
                    }
                    for s in home.spans(w, &day, super::times::number_of(&name)).unwrap() {
                        let last = s.to - 1;
                        assert!(
                            !nobody(s.from) && !nobody(last) || helped(s.from) && helped(last),
                            "{name} on day {} of {:?}: {s:?}",
                            d - p.made_day(),
                            day.plan
                        );
                        looked += 1;
                    }
                }
            }
            // A door opens unlocked and is locked once it is shut.
            let rooms = std::collections::BTreeMap::new();
            let days = Days::of(household(), d, vec![home.day(d, kind_of)], &rooms).unwrap();
            let changes = |of: &str| {
                let t = h.states.iter().find(|t| t.of.device == of).unwrap();
                states::changes(t, &days, &named(&t.of), day.plan.end).unwrap()
            };
            let (door, lock) = match kind {
                Kind::Family => ("sim:front_door", "sim:front_door_lock"),
                Kind::Flat => ("sim:gm_front_door", "sim:gm_lock"),
                Kind::Cabin => ("sim:cb_door", "sim:cb_lock"),
                Kind::Studio => ("sim:st_door", "sim:st_lock"),
            };
            let locks = changes(lock);
            for c in changes(door).iter().filter(|c| c.t > day.plan.start) {
                let before = locks.iter().rev().find(|l| l.t <= c.t);
                assert!(
                    before.is_some_and(|l| l.is == Data::Text("unlocked".into())),
                    "{door} on day {} at {}: {before:?}",
                    d - p.made_day(),
                    homesm_base::time::format_rfc3339(c.t)
                );
                doors += 1;
            }
            // While Tom cleans the alarm is off, and armed again as he said.
            let alarm = h.states.iter().find(|t| t.of.device == "sim:alarm");
            for (v, alarm) in day.plan.visits.iter().zip(alarm) {
                if v.who != Who::Tom || !day.plan.empty_at(v.from) {
                    continue;
                }
                let all = states::changes(alarm, &days, "alarm", day.plan.end).unwrap();
                let is = |t: i64| all.iter().rev().find(|c| c.t <= t).unwrap().is.clone();
                assert_eq!(is(v.from - 2 * MINUTE), Data::Text("armed_away".into()));
                assert_eq!(is(v.from), Data::Text("disarmed".into()));
                assert_eq!(is(v.to + 5 * MINUTE), Data::Text("disarmed".into()));
                assert_eq!(is(v.to + 6 * MINUTE), Data::Text("armed_away".into()));
                cleaned += 1;
            }
        }
    }
    assert!(
        looked > 20_000 && cleaned > 35 && doors > 5_000,
        "{looked} {cleaned} {doors}"
    );
}

/// The lamps, players and blinds of the four homes over the nights of a
/// fortnight, with a late film among them, whatever the story switches off:
/// from "Good night" to the morning nothing goes on, opens or plays without
/// someone or something that did it.
#[test]
fn nothing_goes_on_by_itself_in_the_night() {
    let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/past.json"));
    let file = format::read(&serde_json::from_str(text).unwrap()).unwrap();
    let made_on = homesm_base::time::parse_rfc3339("2027-01-16T10:20:00+00:00").unwrap();
    let family = House::new(Params::of(Kind::Family, made_on));
    let (mut nights, mut films, mut looked) = (0, 0, 0);
    for h in &file.homes {
        let house = House::new(Params::of(Kind::named(&h.house).unwrap(), made_on)).holding(20);
        let home = || Household {
            house: &house,
            family: &family,
        };
        let p = house.params();
        let first = p.made_day() - 15;
        let kind_of = |d: i64| DayKind {
            work: !p.days.free(d),
            school: p.days.school(d),
        };
        let all = (first..=p.made_day())
            .map(|d| home().day(d, kind_of(d)))
            .collect();
        let rooms = std::collections::BTreeMap::new();
        let days = Days::of(home(), first, all, &rooms).unwrap();
        let mut dark: Vec<(i64, i64)> = Vec::new();
        for day in days.all() {
            films += i32::from(day.plan.film);
            if let Some(bed) = day.plan.good_night {
                let up = house.plan(day.plan.end).wake.unwrap_or(day.plan.end + 6 * HOUR);
                dark.push((bed, up));
                nights += 1;
            }
        }
        let until = days.all().last().unwrap().plan.end;
        let zone = &p.zone;
        for t in &h.states {
            if !t.any.is_empty()
                || !["onoff", "media_playback", "window_covering"].contains(&t.of.capability.as_str())
            {
                continue;
            }
            let name = named(&t.of);
            let plan = states::changes(t, &days, &name, until).unwrap();
            let blind = t.of.capability == "window_covering";
            let quiet = match t.of.capability.as_str() {
                "onoff" => Data::Bool(false),
                "window_covering" => t.is.clone().unwrap_or(Data::Number(0.0)),
                _ => Data::Text("stopped".into()),
            };
            // What the rules, "Good night" and a hand may switch off.
            let off = |at: i64| states::Made {
                t: at,
                is: quiet.clone(),
                by: "routine:good_night".into(),
                ends: states::Ends::Holds,
            };
            let hand = |d: i64, h: u32, m: u32| zone.at_day_time(d, h * 3600 + m * 60);
            let stories: Vec<Vec<states::Made>> = vec![
                Vec::new(),
                dark.iter().map(|(bed, _)| off(*bed)).collect(),
                dark.iter()
                    .flat_map(|(bed, _)| [off(*bed), off(*bed + 40 * MINUTE)])
                    .collect(),
                (first..=p.made_day()).map(|d| off(hand(d, 21, 10))).collect(),
                (first..=p.made_day())
                    .flat_map(|d| [off(hand(d, 22, 45)), off(hand(d, 23, 0)), off(hand(d, 23, 5))])
                    .collect(),
            ];
            for story in stories {
                if blind && !story.is_empty() {
                    continue;
                }
                let usual = states::Usual {
                    rest: &t.rest,
                    house: Some(&house),
                };
                let mut last: Option<states::Change> = None;
                for c in states::with_made(plan.clone(), &story, until, &usual) {
                    let night = dark.iter().any(|(bed, up)| (*bed..*up).contains(&c.t));
                    let goes = c.is != quiet && c.is.as_str() != Some("off");
                    let was = last.as_ref().map(|l| l.is.clone());
                    if night && goes && was.as_ref() != Some(&c.is) {
                        assert!(
                            c.by.is_some(),
                            "{name} is {:?} at {} by itself, after {was:?}",
                            c.is,
                            homesm_base::time::format_rfc3339(c.t)
                        );
                    }
                    looked += i32::from(night);
                    last = Some(c);
                }
            }
        }
    }
    assert!(
        nights > 35 && films > 0 && looked > 1_000,
        "{nights} {films} {looked}"
    );
}

/// The family's lamps in the hours from twenty minutes after sunset to
/// dinner, over the days of two winters' months: whenever someone is at home
/// and awake a lamp is on, and downstairs none is while nobody is there.
/// Whoever switches one is at home.
#[test]
fn the_house_is_lit_while_they_are_in() {
    let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/past.json"));
    let file = format::read(&serde_json::from_str(text).unwrap()).unwrap();
    let h = file.homes.iter().find(|h| h.house == "family").unwrap();
    const DOWNSTAIRS: [&str; 7] = [
        "sim:living_ceiling",
        "sim:reading_lamp",
        "sim:living_strip",
        "sim:kitchen_lamp",
        "sim:counter_strip",
        "sim:hall_lamp",
        "sim:guest_lamp",
    ];
    let (mut lit, mut empty) = (0, 0);
    for made in ["2026-12-30T17:00:00+00:00", "2027-02-12T17:00:00+00:00"] {
        let made = homesm_base::time::parse_rfc3339(made).unwrap();
        let house = House::new(Params::of(Kind::Family, made)).holding(50);
        let home = || Household {
            house: &house,
            family: &house,
        };
        let p = house.params();
        let first = p.made_day() - 40;
        let kind_of = |d: i64| DayKind {
            work: !p.days.free(d),
            school: p.days.school(d),
        };
        let all = (first..=p.made_day() + 7)
            .map(|d| home().day(d, kind_of(d)))
            .collect();
        let rooms = std::collections::BTreeMap::new();
        let days = Days::of(home(), first, all, &rooms).unwrap();
        let until = days.all().last().unwrap().plan.end;
        let mut lamps: Vec<(String, Vec<states::Change>)> = Vec::new();
        for t in h
            .states
            .iter()
            .filter(|t| t.of.capability == "onoff" && t.level.is_some())
        {
            let all = states::changes(t, &days, &named(&t.of), until).unwrap();
            for c in &all {
                let Some(states::By::Person(who)) = &c.by else {
                    continue;
                };
                let day = days.all().iter().find(|d| c.t < d.plan.end).unwrap();
                assert!(
                    home().is_here(*who, day, c.t),
                    "{who:?} is not there for {} {c:?}",
                    t.of.device
                );
            }
            lamps.push((t.of.device.clone(), all));
        }
        let on = |all: &[states::Change], t: i64| {
            all.iter()
                .rev()
                .find(|c| c.t <= t)
                .is_some_and(|c| c.is == Data::Bool(true))
        };
        for day in days.all() {
            let plan = &day.plan;
            let sunset = match homesm_base::sun::sun_day(plan.day, p.latitude, p.longitude, 0.833) {
                homesm_base::sun::SunDay::RisesAndSets { set, .. } => set,
                _ => unreachable!(),
            };
            // They come home after dinner time, or eat at the cabin.
            let to = plan.dinner.unwrap_or(plan.end - 5 * HOUR);
            let mut t = sunset + 20 * MINUTE;
            while t < to {
                let says = || homesm_base::time::format_rfc3339(t);
                if plan.away || plan.empty_at(t) {
                    // The hall's rule and the door take a few minutes.
                    if plan.away || plan.empty_at(t - 6 * MINUTE) {
                        let left: Vec<&String> = lamps
                            .iter()
                            .filter(|(d, all)| DOWNSTAIRS.contains(&d.as_str()) && on(all, t))
                            .map(|(d, _)| d)
                            .collect();
                        // On the way in the hall is lit 20 s before the door.
                        assert!(
                            left.is_empty() || !plan.empty_at(t + MINUTE),
                            "{left:?} at {}",
                            says()
                        );
                        empty += 1;
                    }
                } else if !plan.asleep_at(t) {
                    assert!(
                        lamps.iter().any(|(_, all)| on(all, t)),
                        "in the dark at {}",
                        says()
                    );
                    lit += 1;
                }
                t += MINUTE;
            }
        }
    }
    assert!(lit > 6_000 && empty > 500, "{lit} {empty}");
}

/// A home that is home now, by a mode someone chose.
async fn ask_mode(core: &Arc<Core>, eva: &str) {
    let s = session(core, eva);
    let body = Some(json!({ "mode": "home" }));
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/presence/home-mode",
        body,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
}

/// What lies after now is no row: a build with checks refuses it.
#[test]
fn a_row_after_now_is_a_fault() {
    assert_eq!(history::past::come(1_000, 1_000, &|| "a row".into()), Ok(true));
    let e = history::past::come(1_500, 1_000, &|| "a row".into()).unwrap_err();
    assert!(e.contains("a row lies 0.5 s after"), "{e}");
}

#[test]
fn the_storys_file_is_read() {
    let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/past.json"));
    let file = format::read(&serde_json::from_str(text).unwrap()).unwrap();
    assert_eq!(file.homes.len(), 4);
    let zone = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let made = homesm_base::time::parse_rfc3339("2026-12-30T03:00:00Z").unwrap();
    let house = |k| House::new(Params::of(k, made));
    let family = house(Kind::Family);
    for h in &file.homes {
        let own = house(Kind::named(&h.house).unwrap());
        let home = Household {
            house: &own,
            family: &family,
        };
        let today = zone.local_day(made);
        let kind = DayKind {
            work: true,
            school: true,
        };
        let of = |first: i64| {
            let days = (first..=today).map(|d| home.day(d, kind)).collect();
            let home = Household {
                house: &own,
                family: &family,
            };
            Days::of(home, first, days, &h.rooms).unwrap()
        };
        let (days, year) = (of(today - 10), of(today - 370));
        // Every time, room, power and state it names is one there is.
        for n in &h.numbers {
            if let Like::Mean(of) | Like::Sum(of) = &n.like {
                assert!(of.iter().all(|o| h.numbers.iter().any(|n| n.of == *o)), "{of:?}");
                continue;
            }
            let mut s = Series::of(&days, &n.like, n.noise, &n.of.device).unwrap();
            let x = s.at(made - DAY, made).unwrap();
            assert!(x.is_finite(), "{}", n.of.device);
        }
        for t in &h.states {
            for one in &t.any {
                let there = h
                    .states
                    .iter()
                    .any(|s| s.of.device == *one && s.of.value == t.of.value);
                assert!(there, "{one}");
            }
            // Over a year: some of it is the summer's alone.
            let all = states::changes(t, &year, &t.of.device, made).unwrap();
            let one = t.when.is_empty() || t.of.capability == "workday";
            assert!(all.len() > 1 || one, "{}", t.of.device);
            // The surplus manager's loads run by day, on the sun.
            for c in all
                .iter()
                .filter(|c| c.by == Some(By::Named("device:surplus".into())))
            {
                assert!(
                    own.weather(c.t - 10 * MINUTE).sun > 0.0,
                    "{} {}",
                    t.of.device,
                    c.t
                );
            }
            // The awning goes out on dry days only, and there are others.
            if t.of.device == "sim:awning" {
                let out = |all: &[Change]| all.iter().filter(|c| c.is.as_f64() == Some(80.0)).count();
                assert!(
                    all.iter()
                        .filter(|c| c.is.as_f64() == Some(80.0))
                        .all(|c| { own.weather(c.t - c.t.rem_euclid(HOUR) + HOUR / 2).rain < 1.0 })
                );
                let mut any = t.clone();
                any.when.iter_mut().for_each(|w| w.dry = false);
                let more = states::changes(&any, &year, &t.of.device, made).unwrap();
                assert!(
                    out(&all) > 40 && out(&all) < out(&more),
                    "{} {}",
                    out(&all),
                    out(&more)
                );
            }
        }
    }
}
