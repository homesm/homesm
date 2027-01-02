//! Energy roles (energy/roles.rs, docs/contracts/api.md, "Roles and the
//! device tree"): a circuit and its plugs counted once; three phases as one
//! grid, netted by step or counted apart; a part inverted; a parent cycle
//! refused; a helper as the grid; a rest below zero with each reason; a
//! meter replaced; a net-only meter split and labelled; a grid meter asked
//! once and a part waiting for its question counted nowhere; a meter's
//! phases; whole-home figures and what a person may see; and a helper's
//! power below zero counted as energy out.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::roles::{Node, PartEnergy, Reason, Swap, Swaps, Tree, rest};
use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn wh(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// A device of one part `main` with these capabilities, the energy meter's
/// optional values `values`.
fn device(id: &str, kind: &str, caps: &[&str], values: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter()
                .map(|c| {
                    let pc = PartCapability::new(c);
                    if *c == "energy_meter" {
                        pc.with_values(values)
                    } else {
                        pc
                    }
                })
                .collect(),
        )],
    )
    .kind(kind)
    .model("Test")
}

fn reading(id: &str, part: &str, cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, part, cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

async fn get(c: &Arc<Core>, sa: &str, path: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
    r.json
}

async fn send(c: &Arc<Core>, sa: &str, method: &str, path: &str, body: Json) -> crate::api::tests::Answer {
    call(c, As::Cookie(sa), None, method, path, Some(body), &[]).await
}

fn period(from: i64, to: i64) -> String {
    format!("/energy?from={}&to={}", format_rfc3339(from), format_rfc3339(to))
}

/// A part's energy settings set with `PATCH /devices/{id}`.
async fn set(c: &Arc<Core>, sa: &str, d: &str, part: &str, energy: Json) -> crate::api::tests::Answer {
    send(
        c,
        sa,
        "PATCH",
        &format!("/devices/{d}"),
        json!({ "parts": { part: { "energy": energy } } }),
    )
    .await
}

fn listed(a: &Json) -> Vec<String> {
    let mut l: Vec<String> = a["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["device"].as_str().map(str::to_owned))
        .collect();
    l.sort_unstable();
    l
}

fn part_of<'a>(a: &'a Json, device: &str) -> &'a Json {
    a["parts"]
        .as_array()
        .and_then(|l| l.iter().find(|p| p["device"] == device))
        .unwrap_or(&Json::Null)
}

/// What `answer` is worked out from for one day of hourly figures.
fn work(parts: Vec<(Counted, Hours)>, outs: Vec<Hours>) -> Work {
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-06-15T00:00:00Z"), at("2026-06-16T00:00:00Z"));
    Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing: tariffs::Pricing::new(&tariffs::fixed(0.25, "EUR", None), tz.clone()),
        parts,
        outs,
        now: to,
        ..Default::default()
    }
}

fn counted(device: &str, role: Role) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(1),
        out: None,
        how: How::Meter,
        counts: None,
        since: 0,
        role,
        source: None,
        parent: None,
        replaces: None,
        visible: true,
        net: false,
        until_meter: None,
        from_hour: None,
        until_hour: None,
        replaced_at: None,
    }
}

fn hours(list: &[(&str, f64)]) -> Hours {
    list.iter().map(|(h, e)| (at(h), (*e, None))).collect()
}

/// A circuit and the plug behind it count once: the circuit at the top, the
/// plug inside it, the circuit's rest what its plug does not hold; with the
/// grid, everything else is the home's use less the circuit alone.
#[test]
fn a_circuit_and_its_plugs_count_once() {
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_circuit", "main"));
    let h = "2026-06-15T10:00:00Z";
    let a = answer(&work(
        vec![
            (counted("d_circuit", Role::Consumer), hours(&[(h, 1000.0)])),
            (plug, hours(&[(h, 300.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(&a, "measured_wh"), 1000.0), "{a}");
    let circuit = part_of(&a, "d_circuit");
    assert!(close(wh(circuit, "rest_wh"), 700.0), "{a}");
    assert_eq!(part_of(&a, "d_plug")["parent"]["device"], "d_circuit", "{a}");
    assert!(
        a.get("rest").is_none(),
        "no home figures without a grid or home part: {a}"
    );
    // With a grid part: the home's use is the grid's, the rest less the
    // circuit alone.
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_circuit", "main"));
    let a = answer(&work(
        vec![
            (counted("d_grid", Role::Grid), hours(&[(h, 1500.0)])),
            (counted("d_circuit", Role::Consumer), hours(&[(h, 1000.0)])),
            (plug, hours(&[(h, 300.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(&a["rest"], "wh"), 500.0), "{a}");
    assert!(
        close(wh(&a, "measured_wh"), 1500.0) && close(wh(&a["home"], "wh"), 1500.0),
        "{a}"
    );
    assert_eq!(
        listed(&a),
        vec!["d_circuit", "d_plug"],
        "the grid part is no share: {a}"
    );
}

/// Three phases as one grid: in an hour one phase draws 500 Wh while another
/// returns 300 Wh; netted by the hour the home drew 200 Wh; by 5-minute
/// step, where the steps hold the hour, each step's net is split; counted
/// apart, each way on its own.
#[test]
fn three_phases_are_one_grid_netted_or_apart() {
    let h = "2026-06-15T10:00:00Z";
    let phase = |d: &str, k: i64| {
        let mut c = counted(d, Role::Grid);
        c.value = Some(k);
        c.out = Some(k + 10);
        c
    };
    let parts = || {
        vec![
            (phase("d_l1", 1), hours(&[(h, 500.0)])),
            (phase("d_l2", 2), hours(&[(h, 0.0)])),
            (phase("d_l3", 3), hours(&[(h, 0.0)])),
        ]
    };
    let outs = || vec![hours(&[(h, 0.0)]), hours(&[(h, 300.0)]), Hours::new()];
    let a = answer(&work(parts(), outs()));
    assert!(
        close(wh(&a["grid"], "drawn_wh"), 200.0) && close(wh(&a["grid"], "returned_wh"), 0.0),
        "{a}"
    );
    assert_eq!(a["grid"]["netted"], true, "{a}");
    assert!(close(wh(&a["home"], "wh"), 200.0), "{a}");
    // By 5-minute step: in the first half hour the first phase drew 500 Wh
    // and the second returned nothing; in the second half the second
    // returned 300 Wh while the first drew nothing.
    let t0 = at(h);
    let mut w = work(parts(), outs());
    let half = |first: bool, x: f64| -> BTreeMap<i64, (f64, f64)> {
        (0..12)
            .map(|i| {
                let t = t0 + i * 5 * MINUTE;
                let on = (i < 6) == first;
                (t, if on { (x / 6.0, 0.0) } else { (0.0, 0.0) })
            })
            .collect()
    };
    let returned: BTreeMap<i64, (f64, f64)> = half(false, 300.0)
        .into_iter()
        .map(|(t, (i, _))| (t, (0.0, i)))
        .collect();
    w.steps = vec![
        half(true, 500.0),
        returned,
        (0..12).map(|i| (t0 + i * 5 * MINUTE, (0.0, 0.0))).collect(),
    ];
    let a = answer(&w);
    assert!(
        close(wh(&a["grid"], "drawn_wh"), 500.0) && close(wh(&a["grid"], "returned_wh"), 300.0),
        "{a}"
    );
    // Apart: each way on its own.
    let mut w = work(parts(), outs());
    w.apart = true;
    let a = answer(&w);
    assert!(
        close(wh(&a["grid"], "drawn_wh"), 500.0) && close(wh(&a["grid"], "returned_wh"), 300.0),
        "{a}"
    );
    assert_eq!(a["grid"]["netted"], false, "{a}");
}

/// A rest below zero is given as it is, with its reason: the estimates
/// alone make it so, within timing, a source missing, or meters that
/// disagree.
#[test]
fn a_rest_below_zero_says_why() {
    assert_eq!(rest(1000.0, 900.0, 150.0, false).1, Some(Reason::EstimatesHigh));
    assert_eq!(rest(1000.0, 1015.0, 0.0, false).1, Some(Reason::Timing));
    assert_eq!(rest(1000.0, 1300.0, 0.0, true).1, Some(Reason::MissingSource));
    assert_eq!(
        rest(1000.0, 1300.0, 0.0, false),
        (-300.0, Some(Reason::MetersDisagree))
    );
    assert_eq!(rest(1000.0, 400.0, 100.0, true), (500.0, None));
    // In a tree: a circuit whose plugs counted more.
    let nodes = [
        Node {
            at: PartRef::new("d_c", "main"),
            parent: None,
            hours: vec![(0, 100.0)],
            estimated: false,
        },
        Node {
            at: PartRef::new("d_p", "main"),
            parent: Some(PartRef::new("d_c", "main")),
            hours: vec![(0, 400.0)],
            estimated: false,
        },
    ];
    let swaps = Swaps::default();
    let levels = Tree::of(&nodes, &swaps).view(&[true, true], 0);
    assert!(levels[0].at_top() && !levels[1].at_top());
    assert_eq!(levels[0].rest, Some((-300.0, Some(Reason::MetersDisagree))));
    // At the home: energy returned with no solar or battery part.
    let h = "2026-06-15T10:00:00Z";
    let mut g = counted("d_grid", Role::Grid);
    g.out = Some(2);
    let a = answer(&work(
        vec![
            (g, hours(&[(h, 100.0)])),
            (counted("d_plug", Role::Consumer), hours(&[(h, 400.0)])),
        ],
        vec![hours(&[(h, 50.0)]), Hours::new()],
    ));
    assert_eq!(a["rest"]["reason"], "missing_source", "{a}");
    assert!(close(wh(&a["rest"], "wh"), -350.0), "{a}");
    // A part waiting for its question is a source missing too.
    let mut w = work(
        vec![
            (counted("d_grid", Role::Grid), hours(&[(h, 100.0)])),
            (counted("d_plug", Role::Consumer), hours(&[(h, 400.0)])),
        ],
        Vec::new(),
    );
    w.waiting = true;
    assert_eq!(answer(&w)["rest"]["reason"], "missing_source");
}

/// The home's figures and what a person may see: someone who may not see
/// the grid part gets no grid, home or rest; a device they may not see is
/// in everything else without a name.
#[test]
fn whole_home_figures_go_to_who_may_see_a_grid_part() {
    let h = "2026-06-15T10:00:00Z";
    let mut hidden = counted("d_hidden", Role::Consumer);
    hidden.visible = false;
    let parts = |grid_seen: bool| {
        let mut g = counted("d_grid", Role::Grid);
        g.visible = grid_seen;
        vec![
            (g, hours(&[(h, 1000.0)])),
            (counted("d_plug", Role::Consumer), hours(&[(h, 300.0)])),
        ]
    };
    let a = answer(&work(parts(true), Vec::new()));
    assert!(
        close(wh(&a["rest"], "wh"), 700.0) && close(wh(&a, "measured_wh"), 1000.0),
        "{a}"
    );
    assert_eq!(listed(&a), vec!["d_plug"], "{a}");
    let a = answer(&work(parts(false), Vec::new()));
    assert!(
        a.get("grid").is_none() && a.get("home").is_none() && a.get("rest").is_none(),
        "{a}"
    );
    assert!(close(wh(&a, "measured_wh"), 300.0), "{a}");
}

/// A grid meter is asked once: a power meter waits for its question,
/// counted nowhere; "Not this one" makes it a consumer, never asked again;
/// another one asked and answered yes is the grid; a third power meter is
/// not asked while the home has a grid part on another device. Clearing a
/// role a kind asks declines it. A helper's settings are its part's.
#[tokio::test]
async fn a_grid_meter_is_asked_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("p1", "power_meter", &["power_measurement", "energy_meter"], &[]),
            device(
                "plug",
                "plug",
                &["onoff", "power_measurement", "energy_meter"],
                &[],
            ),
        ],
        true,
    );
    let (p1, plug) = (id_of(c, "p1"), id_of(c, "plug"));
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(
        roles["questions"],
        json!([{ "device": p1, "parts": ["main"], "ask": "grid", "since": roles["questions"][0]["since"] }]),
        "{roles}"
    );
    assert_eq!(
        roles["unassigned"],
        json!([{ "device": p1, "part": "main", "why": "question" }]),
        "{roles}"
    );
    // Counted nowhere while it waits.
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, (m, p)) in [(10_000.0, 500.0), (11_000.0, 800.0)].into_iter().enumerate() {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("p1", "main", "energy_meter", "imported", m, t),
                reading("plug", "main", "energy_meter", "imported", p, t),
            ],
        );
    }
    c.flush(true).await;
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"));
    let a = get(c, &sa, &q).await;
    assert_eq!(listed(&a), vec![plug.clone()], "{a}");
    assert!(
        close(wh(&a, "measured_wh"), 300.0) && a.get("grid").is_none(),
        "{a}"
    );
    assert_eq!(a["unassigned"][0]["why"], "question", "{a}");
    // Not this one: a consumer, never asked again.
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": false }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["questions"], json!([]), "{}", r.json);
    let mine = r.json["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["device"] == p1.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (mine["role"].clone(), mine["source"].clone()),
        (json!("consumer"), json!("default")),
        "{mine}"
    );
    assert_eq!(mine["declined"], json!(["grid"]), "{mine}");
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": false }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "answered once: {}", r.json);
    let a = get(c, &sa, &q).await;
    assert_eq!(listed(&a), {
        let mut v = vec![p1.clone(), plug.clone()];
        v.sort_unstable();
        v
    });
    // Another power meter is asked; yes makes it the grid.
    c.module_devices(
        MODULE,
        vec![device("p2", "power_meter", &["energy_meter"], &[])],
        false,
    );
    let p2 = id_of(c, "p2");
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"][0]["device"], p2.as_str(), "{roles}");
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p2, "ask": "grid", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // A third is not asked while the home has a grid part elsewhere.
    c.module_devices(
        MODULE,
        vec![device("p3", "power_meter", &["energy_meter"], &[])],
        false,
    );
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"], json!([]), "{roles}");
    // The answer is in the record of changes and undone like any change.
    let changes = get(c, &sa, "/changes").await;
    let answered = changes["entries"]
        .as_array()
        .and_then(|l| l.iter().find(|x| x["what"] == "energy_role.answered"))
        .cloned()
        .unwrap_or(Json::Null);
    assert_eq!(answered["undo"], "possible", "{changes}");
    // Clearing a role a kind asks declines it: the part takes consumer.
    let r = set(c, &sa, &p2, "main", Json::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["parts"][0]["energy"]["declined"],
        json!(["grid"]),
        "{}",
        r.json
    );
    // `declined` is written by answers only.
    let r = set(c, &sa, &plug, "main", json!({ "declined": ["grid"] })).await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy/declined",
        "{}",
        r.json
    );
}

/// A part's parent: one of the same home with a role it fits; a cycle is
/// refused, naming it.
#[tokio::test]
async fn a_parent_cycle_is_refused() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("a", "switch", &["power_measurement", "energy_meter"], &[]),
            device("b", "plug", &["power_measurement", "energy_meter"], &[]),
            device("gas", "gas_meter", &["gas_meter"], &[]),
        ],
        true,
    );
    let (a, b, gas) = (id_of(c, "a"), id_of(c, "b"), id_of(c, "gas"));
    let r = set(
        c,
        &sa,
        &b,
        "main",
        json!({ "parent": { "device": a, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = set(
        c,
        &sa,
        &a,
        "main",
        json!({ "parent": { "device": b, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy/parent",
        "{}",
        r.json
    );
    assert!(
        r.json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("a cycle"),
        "{}",
        r.json
    );
    // A consumer's parent is a consumer part, never the gas meter.
    let r = set(
        c,
        &sa,
        &a,
        "main",
        json!({ "parent": { "device": gas, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    // A role the part does not fit.
    let r = set(c, &sa, &gas, "main", json!({ "role": "grid" })).await;
    assert_eq!(r.json["error"]["field"], "/parts/main/energy/role", "{}", r.json);
}

/// A part inverted: its device reports the other way, so `imported` and
/// `exported` swap where they are read; what is stored stays.
#[tokio::test]
async fn an_inverted_part_counts_the_other_way() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "clamp",
            "switch",
            &["power_measurement", "energy_meter"],
            &["exported"],
        )],
        true,
    );
    let clamp = id_of(c, "clamp");
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, (imp, exp)) in [(100.0, 1_000.0), (110.0, 1_400.0)].into_iter().enumerate() {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("clamp", "main", "energy_meter", "imported", imp, t),
                reading("clamp", "main", "energy_meter", "exported", exp, t),
            ],
        );
    }
    c.flush(true).await;
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"));
    let a = get(c, &sa, &q).await;
    assert!(close(wh(&a, "measured_wh"), 10.0), "{a}");
    let r = set(c, &sa, &clamp, "main", json!({ "invert": true })).await;
    assert_eq!(
        r.json["parts"][0]["energy"],
        json!({ "invert": true }),
        "{}",
        r.json
    );
    let a = get(c, &sa, &q).await;
    assert!(close(wh(&a, "measured_wh"), 400.0), "{a}");
    assert!(close(wh(&a["parts"][0], "exported_wh"), 10.0), "{a}");
}

/// A helper as the grid: the part it counts the power of takes the role,
/// and the helper, the same meter, is the one counted; its power below zero
/// is energy out of the part, returned to the grid. A helper's own energy
/// settings are refused.
#[tokio::test]
async fn a_helper_is_the_grid_and_power_below_zero_is_returned() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "switch", &["power_measurement"], &[])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let r = send(
        c,
        &sa,
        "POST",
        "/devices/helpers",
        json!({
            "type": "energy",
            "name": "Mains",
            "inputs": [{ "device": clamp, "part": "main", "capability": "power_measurement", "value": "power" }],
        }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let helper = r.json["id"].as_str().unwrap().to_owned();
    let r = set(c, &sa, &helper, "main", json!({ "role": "grid" })).await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy",
        "set on the part it counts: {}",
        r.json
    );
    let r = set(c, &sa, &clamp, "main", json!({ "role": "grid" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // 1 kW drawn for ten minutes, then 600 W returned for ten (a helper
    // counts on each change of the power).
    let now = now_ms();
    let t0 = now - 25 * MINUTE;
    // Made ten minutes before: the first power reads its totals again, 0,
    // at its time.
    made_at(c, &helper, t0 - 10 * MINUTE);
    for (i, w) in [1000.0, 1000.1, -600.0, -600.1].into_iter().enumerate() {
        let t = t0 + [0, 10, 10, 20][i] * MINUTE + i as i64;
        c.module_readings(
            MODULE,
            vec![reading("clamp", "main", "power_measurement", "power", w, t)],
        );
    }
    c.flush(true).await;
    let a = get(c, &sa, &period(t0 - HOUR, now)).await;
    assert_eq!(a["grid"]["parts"][0]["device"], helper.as_str(), "{a}");
    assert!(
        wh(&a["grid"], "drawn_wh") > 150.0 && wh(&a["grid"], "returned_wh") > 90.0,
        "{a}"
    );
    let exported = lock(&c.model)
        .values
        .get(&(
            helper.clone(),
            "main".into(),
            "energy_meter".into(),
            "exported".into(),
        ))
        .and_then(|v| v.data.as_f64());
    assert!(exported.is_some_and(|x| x > 90.0), "{exported:?}");
}

/// The helper's first totals, 0, put at `made`, so that a test's readings of
/// the past come after them.
fn made_at(c: &Arc<Core>, id: &str, made: i64) {
    for way in ["imported", "exported"] {
        let key = (
            id.to_owned(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            way.to_owned(),
        );
        let vid = {
            let mut m = lock(&c.model);
            let Some(v) = m.values.get_mut(&key) else { continue };
            (v.at, v.since) = (made, made);
            m.value_ids[&key]
        };
        lock(&c.history).drop_running(vid);
    }
}

/// A meter replaced: the new part takes the old one's role; the old part
/// counts the hours before the swap's hour, the new one that hour on, and
/// the swap hour is flagged `replaced`.
#[tokio::test]
async fn a_meter_replaced_counts_each_on_its_side_of_the_swap() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["energy_meter"], &[]),
            device("new", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    // Both read from 09:30 to 13:30, the old one 100 Wh an hour, the new
    // one 200 Wh.
    let t0 = at("2026-06-15T09:30:00Z");
    for i in 0..=4 {
        let t = t0 + i * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading(
                    "old",
                    "main",
                    "energy_meter",
                    "imported",
                    1000.0 + 100.0 * i as f64,
                    t,
                ),
                reading(
                    "new",
                    "main",
                    "energy_meter",
                    "imported",
                    5000.0 + 200.0 * i as f64,
                    t,
                ),
            ],
        );
    }
    c.flush(true).await;
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": "2026-06-15T11:20:00Z" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = get(
        c,
        &sa,
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T14:00:00Z")),
    )
    .await;
    // A reading closes the hour before it: the old one's hours before 11:00,
    // the new one's from it.
    let hours: Vec<f64> = a["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| wh(x, "measured_wh"))
        .collect();
    assert_eq!(hours, vec![0.0, 100.0, 200.0, 200.0, 200.0], "{a}");
    assert_eq!(a["flags"]["replaced"], 1, "{a}");
    let gp: Vec<&str> = a["grid"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x["device"].as_str())
        .collect();
    assert!(gp.contains(&new.as_str()), "{a}");
    let d = get(c, &sa, &format!("/devices/{new}")).await;
    assert_eq!(d["parts"][0]["energy"]["role"], "grid", "{d}");
}

/// A net-only meter: its register rises with what is drawn and falls with
/// what is returned; the core splits each step into the part's `imported`
/// and `exported`, and the part is labelled `net`.
#[tokio::test]
async fn a_net_only_meter_is_split_and_labelled() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "switch", &["energy_meter"], &["net"])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let t0 = at("2026-06-15T09:10:00Z");
    for (i, x) in [1000.0, 1500.0, 1200.0, 1700.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "clamp",
                "main",
                "energy_meter",
                "net",
                x,
                t0 + i as i64 * 15 * MINUTE,
            )],
        );
    }
    c.flush(true).await;
    let value = |v: &str| {
        lock(&c.model)
            .values
            .get(&(clamp.clone(), "main".into(), "energy_meter".into(), v.into()))
            .and_then(|x| x.data.as_f64())
    };
    assert_eq!(
        (value("imported"), value("exported")),
        (Some(1000.0), Some(300.0))
    );
    let a = get(
        c,
        &sa,
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z")),
    )
    .await;
    let p = part_of(&a, &clamp);
    assert_eq!(p["net"], true, "{a}");
    assert!(
        close(wh(p, "wh"), 1000.0) && close(wh(p, "exported_wh"), 300.0),
        "{a}"
    );
    let d = get(c, &sa, &format!("/devices/{clamp}")).await;
    let values = d["parts"][0]["capabilities"]
        .as_array()
        .and_then(|l| l.iter().find(|x| x["capability"] == "energy_meter"))
        .map(|x| x["values"].clone());
    assert_eq!(values, Some(json!(["imported", "exported", "net"])), "{d}");
    // The register's own statistics: the signed change of each hour, no
    // drop rule (its falls are no noise, no reset, nothing suspect).
    let s = get(
        c,
        &sa,
        &format!(
            "/history/samples?device={clamp}&part=main&capability=energy_meter&value=net&from=2026-06-15T09:00:00Z&to=2026-06-15T09:59:59Z&resolution=1h"
        ),
    )
    .await;
    assert_eq!(s["points"], json!([[at("2026-06-15T09:00:00Z"), 700.0]]), "{s}");
}

/// A meter's phases: a part that measures power alone on a device that
/// counts energy takes no role and is never asked; a power-only device takes
/// `consumer`.
#[tokio::test]
async fn a_meters_phases_take_no_role() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = proto::Device::new(
        "p1",
        vec![Identifier::new("serial", "E1")],
        Availability::Online,
        vec![
            Part::new(
                "grid",
                vec![
                    PartCapability::new("energy_meter"),
                    PartCapability::new("power_measurement"),
                ],
            ),
            Part::new("l1", vec![PartCapability::new("power_measurement")]),
        ],
    )
    .kind("power_meter")
    .model("Test");
    c.module_devices(
        MODULE,
        vec![meter, device("heater", "heater", &["power_measurement"], &[])],
        true,
    );
    let (p1, heater) = (id_of(c, "p1"), id_of(c, "heater"));
    let roles = get(c, &sa, "/energy/roles").await;
    let entry = |d: &str, part: &str| {
        roles["parts"]
            .as_array()
            .and_then(|l| l.iter().find(|x| x["device"] == d && x["part"] == part))
            .cloned()
            .unwrap_or(Json::Null)
    };
    assert_eq!(entry(&p1, "l1")["source"], "phase", "{roles}");
    assert_eq!(
        entry(&p1, "l1")["phase_of"],
        json!({ "device": p1, "part": "grid" }),
        "{roles}"
    );
    assert!(entry(&p1, "l1").get("role").is_none(), "{roles}");
    assert_eq!(roles["questions"][0]["parts"], json!(["grid"]), "{roles}");
    assert_eq!(entry(&heater, "main")["role"], "consumer", "{roles}");
}

/// Someone who may not see the grid part gets no whole-home figures; a
/// device they may not see is inside everything else, without a name, for
/// someone who may see the grid.
#[tokio::test]
async fn whole_home_figures_follow_who_sees_the_grid() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "switch", &["energy_meter"], &[]),
            device("plug", "plug", &["energy_meter"], &[]),
            device("secret", "plug", &["energy_meter"], &[]),
        ],
        true,
    );
    let (mains, plug, secret) = (id_of(c, "mains"), id_of(c, "plug"), id_of(c, "secret"));
    assert_eq!(
        set(c, &sa, &mains, "main", json!({ "role": "grid" }))
            .await
            .status,
        StatusCode::OK
    );
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, (m, p, s)) in [(1000.0, 100.0, 100.0), (2000.0, 400.0, 300.0)]
        .into_iter()
        .enumerate()
    {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("mains", "main", "energy_meter", "imported", m, t),
                reading("plug", "main", "energy_meter", "imported", p, t),
                reading("secret", "main", "energy_meter", "imported", s, t),
            ],
        );
    }
    c.flush(true).await;
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"));
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(mains.clone(), Right::See), (plug.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(c, &session(c, &bo), &q).await;
    assert_eq!(listed(&a), vec![plug.clone()], "{a}");
    assert!(
        close(wh(&a["rest"], "wh"), 700.0),
        "the secret plug in everything else: {a}"
    );
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::None,
            devices: [(plug.clone(), Right::See), (secret.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(c, &session(c, &cy), &q).await;
    assert!(
        a.get("grid").is_none() && a.get("home").is_none() && a.get("rest").is_none(),
        "{a}"
    );
    assert!(close(wh(&a, "measured_wh"), 500.0), "{a}");
}

// ------------------------------------------------------------------ the review's fixes

/// Whether `v` fits `schema` of `contracts/schemas/change.schema.json`: the
/// parts of JSON Schema its energy versions use, each problem with where.
fn fits_schema(schema: &Json, v: &Json, root: &Json, at: &str, problems: &mut Vec<String>) {
    if let Some(r) = schema.get("$ref").and_then(Json::as_str) {
        let name = r.trim_start_matches("#/$defs/");
        return fits_schema(&root["$defs"][name], v, root, at, problems);
    }
    if let Some(c) = schema.get("const")
        && c != v
    {
        problems.push(format!("{at}: {v}, not {c}"));
    }
    if let Some(e) = schema["enum"].as_array()
        && !e.contains(v)
    {
        problems.push(format!("{at}: {v} is not one of {e:?}"));
    }
    match schema["type"].as_str() {
        Some("object") if !v.is_object() => problems.push(format!("{at}: not an object")),
        Some("array") if !v.is_array() => problems.push(format!("{at}: not an array")),
        Some("string") if !v.is_string() => problems.push(format!("{at}: not a string")),
        Some("boolean") if !v.is_boolean() => problems.push(format!("{at}: not a boolean")),
        Some("number") if !v.is_number() => problems.push(format!("{at}: not a number")),
        _ => {}
    }
    if let Some(s) = v.as_str() {
        if schema["format"] == "date-time" && parse_rfc3339(s).is_none() {
            problems.push(format!("{at}: {s} is no date-time"));
        }
        if schema["pattern"].as_str().is_some_and(|p| p.starts_with("^d_")) && !s.starts_with("d_") {
            problems.push(format!("{at}: {s} does not fit its pattern"));
        }
    }
    if let Some(o) = v.as_object() {
        for r in schema["required"].as_array().into_iter().flatten() {
            if let Some(r) = r.as_str()
                && !o.contains_key(r)
            {
                problems.push(format!("{at}: {r} is missing"));
            }
        }
        let props = schema["properties"].as_object();
        for (k, x) in o {
            match props.and_then(|p| p.get(k)) {
                Some(s) => fits_schema(s, x, root, &format!("{at}/{k}"), problems),
                None if schema["additionalProperties"] == false => {
                    problems.push(format!("{at}/{k}: not in the schema"))
                }
                None => {
                    if let Some(s) = schema.get("additionalProperties").filter(|s| s.is_object()) {
                        fits_schema(s, x, root, &format!("{at}/{k}"), problems);
                    }
                }
            }
        }
    }
    if let Some(a) = v.as_array() {
        if schema["maxItems"].as_u64().is_some_and(|m| a.len() as u64 > m) {
            problems.push(format!("{at}: more than maxItems"));
        }
        if schema["minItems"].as_u64().is_some_and(|m| (a.len() as u64) < m) {
            problems.push(format!("{at}: fewer than minItems"));
        }
        for (i, x) in a.iter().enumerate() {
            fits_schema(&schema["items"], x, root, &format!("{at}/{i}"), problems);
        }
    }
}

/// A version of a change of `kind` as `change.schema.json` has it.
fn fits_version(kind: &str, v: &Json) {
    let root: Json =
        serde_json::from_str(include_str!("../../../../contracts/schemas/change.schema.json")).unwrap();
    let mut problems = Vec::new();
    fits_schema(&root["$defs"][kind], v, &root, "", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// The newest change of `what`, with its versions.
async fn change_of(c: &Arc<Core>, sa: &str, what: &str) -> Json {
    let list = get(c, sa, "/changes").await;
    let id = list["entries"]
        .as_array()
        .and_then(|l| l.iter().find(|x| x["what"] == what))
        .and_then(|x| x["id"].as_str())
        .unwrap_or_default()
        .to_owned();
    get(c, sa, &format!("/changes/{id}")).await
}

/// A device of several parts, each with these capabilities, and the parts'
/// own kinds where given.
fn device_of(id: &str, kind: &str, parts: &[(&str, &[&str], Option<&str>)]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts
            .iter()
            .map(|(p, caps, k)| {
                let part = Part::new(*p, caps.iter().map(|c| PartCapability::new(c)).collect());
                match k {
                    Some(k) => part.kind((*k).to_owned()),
                    None => part,
                }
            })
            .collect(),
    )
    .kind(kind)
    .model("Test")
}

fn roles_entry(roles: &Json, d: &str, part: &str) -> Json {
    roles["parts"]
        .as_array()
        .and_then(|l| l.iter().find(|x| x["device"] == d && x["part"] == part))
        .cloned()
        .unwrap_or(Json::Null)
}

/// Grid under grid: a grid part below a grid part is inside it; the grid's
/// sums take its top level alone.
#[test]
fn a_grid_part_below_a_grid_part_is_inside_it() {
    let h = "2026-06-15T10:00:00Z";
    let mut sub = counted("d_sub", Role::Grid);
    sub.parent = Some(PartRef::new("d_main", "main"));
    let a = answer(&work(
        vec![
            (counted("d_main", Role::Grid), hours(&[(h, 1000.0)])),
            (sub, hours(&[(h, 400.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(&a["grid"], "drawn_wh"), 1000.0), "{a}");
    assert!(close(wh(&a["home"], "wh"), 1000.0), "{a}");
}

/// A grid part with no energy in an hour (before its swap, outside its
/// span) is left out of the hour: one part with energy nets nothing.
#[test]
fn a_grid_part_without_energy_in_an_hour_nets_nothing() {
    let h = "2026-06-15T10:00:00Z";
    let mut a1 = counted("d_a", Role::Grid);
    a1.out = Some(11);
    let mut b1 = counted("d_b", Role::Grid);
    b1.value = Some(2);
    let a = answer(&work(
        vec![(a1, hours(&[(h, 500.0)])), (b1, Hours::new())],
        vec![hours(&[(h, 100.0)]), Hours::new()],
    ));
    assert_eq!(a["grid"]["netted"], false, "{a}");
    assert!(
        close(wh(&a["grid"], "drawn_wh"), 500.0) && close(wh(&a["grid"], "returned_wh"), 100.0),
        "{a}"
    );
}

/// A parent is listed even at 0 Wh, with its rest and reason.
#[test]
fn a_parent_at_zero_is_listed_with_its_rest() {
    let h = "2026-06-15T10:00:00Z";
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_circuit", "main"));
    let a = answer(&work(
        vec![
            (counted("d_circuit", Role::Consumer), Hours::new()),
            (plug, hours(&[(h, 300.0)])),
        ],
        Vec::new(),
    ));
    let c = part_of(&a, "d_circuit");
    assert!(close(wh(c, "rest_wh"), -300.0), "{a}");
    assert_eq!(c["rest_reason"], "meters_disagree", "{a}");
    assert!(
        close(wh(&a, "measured_wh"), 0.0),
        "the plug is inside its circuit: {a}"
    );
}

/// A parent that names a part an energy-from-power helper counts is the
/// helper: one meter.
#[test]
fn a_parent_counted_by_a_helper_is_the_helper() {
    let h = "2026-06-15T10:00:00Z";
    let mut helper = counted("d_helper", Role::Consumer);
    helper.counts = Some(("d_clamp".into(), "main".into()));
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_clamp", "main"));
    let a = answer(&work(
        vec![(helper, hours(&[(h, 1000.0)])), (plug, hours(&[(h, 300.0)]))],
        Vec::new(),
    ));
    assert!(close(wh(&a, "measured_wh"), 1000.0), "{a}");
    assert!(close(wh(part_of(&a, "d_helper"), "rest_wh"), 700.0), "{a}");
}

/// `grid.parts` holds at most 500.
#[test]
fn grid_parts_are_at_most_500() {
    let h = "2026-06-15T10:00:00Z";
    let parts = (0..501)
        .map(|i| (counted(&format!("d_g{i}"), Role::Grid), hours(&[(h, 1.0)])))
        .collect();
    let a = answer(&work(parts, Vec::new()));
    assert_eq!(
        a["grid"]["parts"].as_array().map(Vec::len),
        Some(500),
        "{}",
        a["grid"]["netted"]
    );
}

/// The home meter is labelled net when any home part counts by a net
/// register.
#[test]
fn a_home_meter_is_net_when_any_home_part_is() {
    let h = "2026-06-15T10:00:00Z";
    let mut b = counted("d_b", Role::Home);
    b.net = true;
    let a = answer(&work(
        vec![
            (counted("d_a", Role::Home), hours(&[(h, 100.0)])),
            (b, hours(&[(h, 50.0)])),
        ],
        Vec::new(),
    ));
    assert_eq!(a["home"]["meter"]["net"], true, "{a}");
    assert!(close(wh(&a["home"]["meter"], "wh"), 150.0), "{a}");
}

/// The flags of a consumer's energy out count too.
#[test]
fn a_consumers_exported_flags_count() {
    let h = at("2026-06-15T10:00:00Z");
    let mut c = counted("d_plug", Role::Consumer);
    c.out = Some(2);
    let stored: HashMap<i64, Vec<StatRow>> = [(
        2,
        vec![StatRow {
            value_id: 2,
            start: h,
            sum: Some(10.0),
            flags: history::flag::RESET,
            ..StatRow::default()
        }],
    )]
    .into();
    let f = flags_of(&Newer::default(), &c, &stored, h - HOUR, h + HOUR);
    assert_eq!(f.get(&h), Some(&history::flag::RESET));
}

/// An answer's versions hold the parts of its question alone, fit the
/// change schema, and name the device as their subject; a later change of
/// the device's settings blocks its undo (one subject).
#[tokio::test]
async fn an_answers_versions_hold_its_parts() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device_of(
            "p1",
            "power_meter",
            &[
                ("a", &["energy_meter"], None),
                ("b", &["energy_meter"], Some("plug")),
            ],
        )],
        true,
    );
    let p1 = id_of(c, "p1");
    assert_eq!(
        set(c, &sa, &p1, "b", json!({ "invert": true })).await.status,
        StatusCode::OK
    );
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_role.answered").await;
    assert_eq!(
        ch["subject"],
        json!({ "kind": "device", "id": p1, "name": ch["subject"]["name"] }),
        "{ch}"
    );
    assert!(ch["subject"]["name"].is_string(), "{ch}");
    let parts = |v: &Json| -> Vec<String> {
        v["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x["part"].as_str().map(str::to_owned))
            .collect()
    };
    assert_eq!(
        (parts(&ch["before"]), parts(&ch["after"])),
        (vec!["a".to_owned()], vec!["a".to_owned()]),
        "{ch}"
    );
    fits_version("energy_role", &ch["before"]);
    fits_version("energy_role", &ch["after"]);
    assert_eq!(ch["undo"], "possible", "{ch}");
    // The device's settings changed since: one subject.
    assert_eq!(
        set(c, &sa, &p1, "b", json!({ "invert": false })).await.status,
        StatusCode::OK
    );
    let ch = change_of(c, &sa, "energy_role.answered").await;
    assert_eq!(ch["undo"], "changed_since", "{ch}");
}

/// The undo of an answer and of a replacement puts back `declined`,
/// `replaces` and `until`; the old part's `until` is the swap's instant.
#[tokio::test]
async fn an_answer_and_a_replacement_are_undone() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("p1", "power_meter", &["energy_meter"], &[]),
            device("old", "switch", &["energy_meter"], &[]),
            device("new", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (p1, old, new) = (id_of(c, "p1"), id_of(c, "old"), id_of(c, "new"));
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": false }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_role.answered").await;
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(
        roles["questions"][0]["device"],
        p1.as_str(),
        "the question back: {roles}"
    );
    assert!(
        roles_entry(&roles, &p1, "main").get("declined").is_none(),
        "{roles}"
    );
    // A replacement at 11:20: the old part counts until that instant's hour.
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": "2026-06-15T11:20:00Z" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let d = get(c, &sa, &format!("/devices/{old}")).await;
    assert_eq!(
        d["parts"][0]["energy"]["until"], "2026-06-15T11:20:00.000Z",
        "{d}"
    );
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(
        roles_entry(&roles, &old, "main")["until"],
        "2026-06-15T11:20:00.000Z",
        "{roles}"
    );
    assert_eq!(
        roles_entry(&roles, &new, "main")["replaces"]["device"],
        old.as_str(),
        "{roles}"
    );
    let ch = change_of(c, &sa, "energy_role.replaced").await;
    assert_eq!(ch["before"]["parts"].as_array().map(Vec::len), Some(2), "{ch}");
    fits_version("energy_role", &ch["after"]);
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    let d = get(c, &sa, &format!("/devices/{old}")).await;
    assert!(d["parts"][0]["energy"].get("until").is_none(), "{d}");
    let d = get(c, &sa, &format!("/devices/{new}")).await;
    assert!(d["parts"][0].get("energy").is_none(), "{d}");
}

/// The home's energy settings change names the home.
#[tokio::test]
async fn the_energy_settings_change_names_the_home() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model).meta.name = "Our home".into();
    let r = send(c, &sa, "PATCH", "/energy/roles", json!({ "phases_apart": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_settings.changed").await;
    assert_eq!(ch["subject"]["name"], "Our home", "{ch}");
    assert_eq!(ch["subject"]["kind"], "energy_settings", "{ch}");
    fits_version("energy_settings", &ch["after"]);
}

/// The rights of an undo are the change's own: an invert alone is undone by
/// someone who may configure the device; a change that needs more is
/// refused before any of it is undone.
#[tokio::test]
async fn an_undo_takes_the_rights_of_its_change() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("plug", "plug", &["energy_meter"], &[])], true);
    let plug = id_of(c, "plug");
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(plug.clone(), Right::Configure)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    assert_eq!(
        set(c, &sa, &plug, "main", json!({ "invert": true })).await.status,
        StatusCode::OK
    );
    let ch = change_of(c, &sa, "device.changed").await;
    let undo = send(
        c,
        &sb,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    // A name and a role at once: bo may not undo the role, so nothing.
    let r = send(
        c,
        &sa,
        "PATCH",
        &format!("/devices/{plug}"),
        json!({ "name": "Kettle", "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "device.changed").await;
    let undo = send(
        c,
        &sb,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::FORBIDDEN, "{}", undo.json);
    let d = get(c, &sa, &format!("/devices/{plug}")).await;
    assert_eq!(d["name"], "Kettle", "nothing undone: {d}");
}

/// A net reading older than the newest is dropped, never split; a net
/// counter that starts again at 0 counts nothing.
#[tokio::test]
async fn an_older_net_reading_is_dropped_and_a_restart_counts_nothing() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "switch", &["energy_meter"], &["net"])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let t0 = at("2026-06-15T09:10:00Z");
    for (x, t) in [
        (1000.0, t0),
        (1500.0, t0 + 15 * MINUTE),
        (1200.0, t0 + 5 * MINUTE),
    ] {
        c.module_readings(
            MODULE,
            vec![reading("clamp", "main", "energy_meter", "net", x, t)],
        );
    }
    let value = |v: &str| {
        lock(&c.model)
            .values
            .get(&(clamp.clone(), "main".into(), "energy_meter".into(), v.into()))
            .and_then(|x| x.data.as_f64())
    };
    assert_eq!(
        (value("imported"), value("exported"), value("net")),
        (Some(500.0), Some(0.0), Some(1500.0))
    );
    // A restart of the counter: 5 MWh back to 0 within a minute.
    for (x, t) in [(5_000_000.0, t0 + 20 * MINUTE), (0.0, t0 + 21 * MINUTE)] {
        c.module_readings(
            MODULE,
            vec![reading("clamp", "main", "energy_meter", "net", x, t)],
        );
    }
    c.flush(true).await;
    let s = get(
        c,
        &sa,
        &format!(
            "/history/samples?device={clamp}&part=main&capability=energy_meter&value=net&from=2026-06-15T09:00:00Z&to=2026-06-15T09:59:59Z&resolution=1h"
        ),
    )
    .await;
    assert_eq!(s["points"][0][2], json!(["too_fast"]), "{s}");
    assert!(
        close(s["points"][0][1].as_f64().unwrap_or(f64::NAN), 500.0),
        "{s}"
    );
}

/// Clearing an asked part's role records the role its kind asks, whether or
/// not another device has that role now.
#[tokio::test]
async fn clearing_an_asked_role_declines_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("a", "power_meter", &["energy_meter"], &[]),
            device("b", "power_meter", &["energy_meter"], &[]),
        ],
        true,
    );
    let (a, b) = (id_of(c, "a"), id_of(c, "b"));
    for d in [&a, &b] {
        assert_eq!(
            set(c, &sa, d, "main", json!({ "role": "grid" })).await.status,
            StatusCode::OK
        );
    }
    let r = set(c, &sa, &b, "main", Json::Null).await;
    assert_eq!(
        r.json["parts"][0]["energy"]["declined"],
        json!(["grid"]),
        "{}",
        r.json
    );
}

/// A role part's device that reports a new serial asks whether its meter
/// was replaced; one whose serial goes away does not.
#[tokio::test]
async fn a_new_serial_asks_and_a_lost_one_does_not() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = |ids: Vec<Identifier>| {
        proto::Device::new(
            "p1",
            ids,
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new("energy_meter")])],
        )
        .kind("power_meter")
        .model("Test")
    };
    c.module_devices(MODULE, vec![meter(vec![Identifier::new("serial", "S1")])], true);
    let p1 = id_of(c, "p1");
    assert_eq!(
        set(c, &sa, &p1, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    c.module_devices(
        MODULE,
        vec![meter(vec![Identifier::new("vendor", "p1:usb")])],
        false,
    );
    assert_eq!(
        get(c, &sa, "/energy/roles").await["questions"],
        json!([]),
        "a serial gone is no new one"
    );
    c.module_devices(MODULE, vec![meter(vec![Identifier::new("serial", "S1")])], false);
    c.module_devices(MODULE, vec![meter(vec![Identifier::new("serial", "S2")])], false);
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"][0]["ask"], "replaced", "{roles}");
    assert_eq!(roles["questions"][0]["parts"], json!(["main"]), "{roles}");
}

/// One question covers every part of a device that asks the role, up to
/// 64.
#[tokio::test]
async fn one_question_covers_many_parts() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let ids: Vec<String> = (0..20).map(|i| format!("inv{i}")).collect();
    let parts: Vec<(&str, &[&str], Option<&str>)> = ids
        .iter()
        .map(|p| (p.as_str(), &["energy_meter"][..], None))
        .collect();
    c.module_devices(MODULE, vec![device_of("mi", "solar_inverter", &parts)], true);
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"].as_array().map(Vec::len), Some(1), "{roles}");
    assert_eq!(
        roles["questions"][0]["parts"].as_array().map(Vec::len),
        Some(20),
        "{roles}"
    );
}

/// An answer finds its question among them all, not only the first 100
/// listed.
#[tokio::test]
async fn an_answer_finds_a_question_past_the_first_100() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let list: Vec<proto::Device> = (0..101)
        .map(|i| device(&format!("pv{i:03}"), "solar_inverter", &["energy_meter"], &[]))
        .collect();
    c.module_devices(MODULE, list, true);
    let roles = get(c, &sa, "/energy/roles").await;
    let listed: Vec<&str> = roles["questions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|q| q["device"].as_str())
        .collect();
    let all: Vec<String> = (0..101).map(|i| id_of(c, &format!("pv{i:03}"))).collect();
    let past = all
        .iter()
        .find(|d| !listed.contains(&d.as_str()))
        .cloned()
        .unwrap_or_default();
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": past, "ask": "solar", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// A part found and not used is named once: the part, not also its helper.
#[tokio::test]
async fn a_part_found_and_not_used_is_named_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "p1",
            "power_meter",
            &["power_measurement", "energy_meter"],
            &[],
        )],
        true,
    );
    let p1 = id_of(c, "p1");
    let r = send(
        c,
        &sa,
        "POST",
        "/devices/helpers",
        json!({ "type": "energy", "name": "Mains", "inputs": [{ "device": p1, "part": "main", "capability": "power_measurement", "value": "power" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let a = get(
        c,
        &sa,
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z")),
    )
    .await;
    assert_eq!(
        a["unassigned"],
        json!([{ "device": p1, "part": "main", "why": "question" }]),
        "{a}"
    );
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(
        roles["unassigned"],
        json!([{ "device": p1, "part": "main", "why": "question" }]),
        "{roles}"
    );
}

/// A meter's phase has no kind of its own and its device one other part
/// that counts: a power-only part beside two meters, or with a kind of its
/// own, is no phase; a home meter of power alone takes `home` once a helper
/// counts its energy.
#[tokio::test]
async fn a_phase_has_no_kind_and_one_meter() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device_of(
                "two",
                "switch",
                &[
                    ("m1", &["energy_meter"], None),
                    ("m2", &["energy_meter"], None),
                    ("x", &["power_measurement"], None),
                ],
            ),
            device_of(
                "hybrid",
                "solar_inverter",
                &[
                    ("grid", &["energy_meter"], Some("grid_meter")),
                    ("load", &["power_measurement"], Some("home_meter")),
                ],
            ),
        ],
        true,
    );
    let (two, hybrid) = (id_of(c, "two"), id_of(c, "hybrid"));
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &two, "x")["role"], "consumer", "{roles}");
    assert_eq!(
        roles_entry(&roles, &hybrid, "load")["source"],
        "default",
        "{roles}"
    );
    assert_eq!(roles_entry(&roles, &hybrid, "grid")["source"], "asked", "{roles}");
    helper_on(c, &sa, &hybrid, "load").await;
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &hybrid, "load")["role"], "home", "{roles}");
}

/// Asked by kind or capability: a part of kind `home_battery` is asked
/// battery; a second grid meter is found, not used; of two home meters the
/// one added first takes `home`, the other is found.
#[tokio::test]
async fn kinds_ask_and_second_meters_are_found() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device_of(
                "bat",
                "switch",
                &[("main", &["energy_meter"], Some("home_battery"))],
            ),
            device("mains", "switch", &["energy_meter"], &[]),
            device_of("hy", "switch", &[("main", &["energy_meter"], Some("grid_meter"))]),
            device_of(
                "load1",
                "switch",
                &[("main", &["energy_meter"], Some("home_meter"))],
            ),
        ],
        true,
    );
    c.module_devices(
        MODULE,
        vec![device_of(
            "load2",
            "switch",
            &[("main", &["energy_meter"], Some("home_meter"))],
        )],
        false,
    );
    let (bat, mains, hy, load1, load2) = (
        id_of(c, "bat"),
        id_of(c, "mains"),
        id_of(c, "hy"),
        id_of(c, "load1"),
        id_of(c, "load2"),
    );
    // The second home meter came a second after the first.
    if let Some(d) = lock(&c.model).devices.get_mut(&load2) {
        d.added += 1000;
    }
    assert_eq!(
        set(c, &sa, &mains, "main", json!({ "role": "grid" }))
            .await
            .status,
        StatusCode::OK
    );
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &bat, "main")["source"], "asked", "{roles}");
    assert_eq!(roles_entry(&roles, &hy, "main")["source"], "found", "{roles}");
    assert_eq!(roles_entry(&roles, &load1, "main")["role"], "home", "{roles}");
    assert_eq!(roles_entry(&roles, &load2, "main")["source"], "found", "{roles}");
    let why: Vec<(String, String)> = roles["unassigned"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["device"].as_str().unwrap_or_default().to_owned(),
                u["why"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(
        why.contains(&(hy.clone(), "second_grid".into()))
            && why.contains(&(load2.clone(), "second_home".into())),
        "{roles}"
    );
}

/// A one-device answer gives a part without a role its source.
#[tokio::test]
async fn a_one_device_answer_gives_a_waiting_part_its_source() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("p1", "power_meter", &["energy_meter"], &[])],
        true,
    );
    let p1 = id_of(c, "p1");
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, x) in [100.0, 300.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "p1",
                "main",
                "energy_meter",
                "imported",
                x,
                t0 + i as i64 * HOUR,
            )],
        );
    }
    c.flush(true).await;
    let a = get(
        c,
        &sa,
        &format!(
            "{}&device={p1}",
            period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"))
        ),
    )
    .await;
    let p = part_of(&a, &p1);
    assert!(p.get("role").is_none(), "{a}");
    assert_eq!(p["source"], "asked", "{a}");
}

/// A helper reads the settings of the part it counts, a replacement's
/// included: the replaced hour is flagged when the new part is counted by
/// its helper.
#[tokio::test]
async fn a_helper_takes_its_parts_replacement() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["power_measurement"], &[]),
            device("new", "switch", &["power_measurement"], &[]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    for d in [&old, &new] {
        let r = send(
            c,
            &sa,
            "POST",
            "/devices/helpers",
            json!({ "type": "energy", "name": format!("Energy of {d}"), "inputs": [{ "device": d, "part": "main", "capability": "power_measurement", "value": "power" }] }),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let at_swap = now_ms() - 30 * MINUTE;
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": format_rfc3339(at_swap) }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = get(c, &sa, &period(at_swap - 2 * HOUR, now_ms())).await;
    assert_eq!(a["flags"]["replaced"], 1, "{a}");
}

/// For someone who may not see a part's parent, the part is top-level and
/// carries no parent; `EnergyRoles` and the home's figures fit the
/// contract.
#[tokio::test]
async fn a_parent_unseen_makes_its_part_top_level() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "switch", &["energy_meter"], &[]),
            device("circuit", "switch", &["energy_meter"], &[]),
            device("plug", "plug", &["energy_meter"], &[]),
        ],
        true,
    );
    let (mains, circuit, plug) = (id_of(c, "mains"), id_of(c, "circuit"), id_of(c, "plug"));
    assert_eq!(
        set(c, &sa, &mains, "main", json!({ "role": "grid" }))
            .await
            .status,
        StatusCode::OK
    );
    let r = set(
        c,
        &sa,
        &plug,
        "main",
        json!({ "parent": { "device": circuit, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, (m, ci, p)) in [(1000.0, 100.0, 100.0), (2000.0, 600.0, 300.0)]
        .into_iter()
        .enumerate()
    {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("mains", "main", "energy_meter", "imported", m, t),
                reading("circuit", "main", "energy_meter", "imported", ci, t),
                reading("plug", "main", "energy_meter", "imported", p, t),
            ],
        );
    }
    c.flush(true).await;
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"));
    let a = get(c, &sa, &q).await;
    super::tests::fits_the_contract(&a);
    assert!(
        close(wh(&a["rest"], "wh"), 500.0) && close(wh(part_of(&a, &circuit), "rest_wh"), 300.0),
        "{a}"
    );
    let roles = get(c, &sa, "/energy/roles").await;
    super::tests::fits_schema_of("EnergyRoles", &roles);
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(mains.clone(), Right::See), (plug.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(c, &session(c, &bo), &q).await;
    assert!(part_of(&a, &plug).get("parent").is_none(), "{a}");
    assert!(
        close(wh(&a["rest"], "wh"), 800.0),
        "the circuit's own energy in everything else: {a}"
    );
}

/// A replaced meter that reads energy out: each counts what it returned on
/// its side of the swap.
#[tokio::test]
async fn a_replaced_meter_counts_what_it_returned_on_its_side() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["energy_meter"], &["exported"]),
            device("new", "switch", &["energy_meter"], &["exported"]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let t0 = at("2026-06-15T09:30:00Z");
    for i in 0..=3 {
        let t = t0 + i * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("old", "main", "energy_meter", "imported", 0.0, t),
                reading(
                    "old",
                    "main",
                    "energy_meter",
                    "exported",
                    1000.0 + 100.0 * i as f64,
                    t,
                ),
                reading("new", "main", "energy_meter", "imported", 0.0, t),
                reading(
                    "new",
                    "main",
                    "energy_meter",
                    "exported",
                    5000.0 + 200.0 * i as f64,
                    t,
                ),
            ],
        );
    }
    c.flush(true).await;
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": "2026-06-15T11:00:00Z" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = get(
        c,
        &sa,
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T13:00:00Z")),
    )
    .await;
    let returned: Vec<f64> = a["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| wh(x, "returned_wh"))
        .collect();
    assert_eq!(returned, vec![0.0, 100.0, 200.0, 200.0], "{a}");
}

/// A replaced part's children count under the old part for the hours before
/// the swap's hour and under the new one from it, so neither shows a false
/// rest.
#[test]
fn a_replaced_parents_children_follow_the_swap() {
    let (h1, h2) = ("2026-06-15T10:00:00Z", "2026-06-15T11:00:00Z");
    let mut old = counted("d_old", Role::Consumer);
    old.until_hour = Some(at(h2));
    let mut new = counted("d_new", Role::Consumer);
    new.from_hour = Some(at(h2));
    new.replaces = Some(PartRef::new("d_old", "main"));
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_old", "main"));
    let a = answer(&work(
        vec![
            (old, hours(&[(h1, 500.0)])),
            (new, hours(&[(h2, 600.0)])),
            (plug, hours(&[(h1, 200.0), (h2, 300.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(part_of(&a, "d_old"), "rest_wh"), 300.0), "{a}");
    assert!(close(wh(part_of(&a, "d_new"), "rest_wh"), 300.0), "{a}");
    assert!(close(wh(&a, "measured_wh"), 1100.0), "{a}");
}

// ------------------------------------------------------------------ the second fix round

/// A helper on a part's power, made by `sa`; its id.
async fn helper_on(c: &Arc<Core>, sa: &str, d: &str, part: &str) -> String {
    let r = send(
        c,
        sa,
        "POST",
        "/devices/helpers",
        json!({ "type": "energy", "name": format!("Energy of {d} {part}"), "inputs": [{ "device": d, "part": part, "capability": "power_measurement", "value": "power" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap_or_default().to_owned()
}

/// (1) A part that declined its question is a consumer, never found: a
/// grid meter answered "Not this one" stays a consumer when another device
/// gets the grid.
#[tokio::test]
async fn a_declined_grid_meter_is_never_found() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device_of("hy", "switch", &[("main", &["energy_meter"], Some("grid_meter"))]),
            device("mains", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (hy, mains) = (id_of(c, "hy"), id_of(c, "mains"));
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": hy, "ask": "grid", "yes": false }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        set(c, &sa, &mains, "main", json!({ "role": "grid" }))
            .await
            .status,
        StatusCode::OK
    );
    let roles = get(c, &sa, "/energy/roles").await;
    let e = roles_entry(&roles, &hy, "main");
    assert_eq!(
        (e["role"].clone(), e["source"].clone()),
        (json!("consumer"), json!("default")),
        "{roles}"
    );
    assert_eq!(roles["unassigned"], json!([]), "{roles}");
}

/// (2) An undo whose energy settings would no longer hold (a cycle now) is
/// refused whole: nothing of it is undone.
#[tokio::test]
async fn an_undo_that_would_not_hold_is_refused_whole() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("a", "switch", &["energy_meter"], &[]),
            device("b", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (a, b) = (id_of(c, "a"), id_of(c, "b"));
    assert_eq!(
        set(
            c,
            &sa,
            &a,
            "main",
            json!({ "parent": { "device": b, "part": "main" } })
        )
        .await
        .status,
        StatusCode::OK
    );
    let r = send(
        c,
        &sa,
        "PATCH",
        &format!("/devices/{a}"),
        json!({ "name": "Kitchen", "parts": { "main": { "energy": null } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "device.changed").await;
    assert_eq!(
        set(
            c,
            &sa,
            &b,
            "main",
            json!({ "parent": { "device": a, "part": "main" } })
        )
        .await
        .status,
        StatusCode::OK
    );
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert!(undo.status.is_client_error(), "{}", undo.json);
    assert_eq!(undo.json["error"]["code"], "invalid", "{}", undo.json);
    let d = get(c, &sa, &format!("/devices/{a}")).await;
    assert_eq!(d["name"], "Kitchen", "nothing undone: {d}");
}

/// (3) A parent is resolved to the helper that counts it before it is
/// judged seen: someone who sees the helper and not the part it counts sees
/// the part below nested in the helper.
#[tokio::test]
async fn a_parent_is_seen_as_its_helper() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("clamp", "switch", &["power_measurement"], &[]),
            device("plug", "plug", &["energy_meter"], &[]),
        ],
        true,
    );
    let (clamp, plug) = (id_of(c, "clamp"), id_of(c, "plug"));
    let helper = helper_on(c, &sa, &clamp, "main").await;
    assert_eq!(
        set(
            c,
            &sa,
            &plug,
            "main",
            json!({ "parent": { "device": clamp, "part": "main" } })
        )
        .await
        .status,
        StatusCode::OK
    );
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, x) in [100.0, 300.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "plug",
                "main",
                "energy_meter",
                "imported",
                x,
                t0 + i as i64 * HOUR,
            )],
        );
    }
    c.flush(true).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(helper.clone(), Right::See), (plug.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(
        c,
        &session(c, &bo),
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z")),
    )
    .await;
    assert_eq!(part_of(&a, &plug)["parent"]["device"], helper.as_str(), "{a}");
}

/// (4) The first home meter is a part of that kind that counts and is no
/// phase.
#[tokio::test]
async fn the_first_home_meter_is_no_phase() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device_of(
            "load",
            "home_meter",
            &[
                ("l1", &["power_measurement"], None),
                ("main", &["energy_meter"], None),
            ],
        )],
        true,
    );
    let load = id_of(c, "load");
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &load, "l1")["source"], "phase", "{roles}");
    assert_eq!(roles_entry(&roles, &load, "main")["role"], "home", "{roles}");
}

/// (5) A part found and not used is named as the person may see it: the
/// helper, to someone who does not see the part it counts.
#[tokio::test]
async fn unassigned_names_what_the_person_sees() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "p1",
            "power_meter",
            &["power_measurement", "energy_meter"],
            &[],
        )],
        true,
    );
    let p1 = id_of(c, "p1");
    let helper = helper_on(c, &sa, &p1, "main").await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(helper.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(
        c,
        &session(c, &bo),
        &period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z")),
    )
    .await;
    assert_eq!(
        a["unassigned"],
        json!([{ "device": helper, "part": "main", "why": "question" }]),
        "{a}"
    );
}

/// (6) A one-device answer gives an excluded part no role, and its source;
/// a found part and a phase counted by a helper likewise.
#[tokio::test]
async fn a_one_device_answer_says_excluded_found_and_phase() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["energy_meter"], &[]),
            device("mains", "switch", &["energy_meter"], &[]),
            device_of("hy", "switch", &[("main", &["energy_meter"], Some("grid_meter"))]),
            device_of(
                "p1",
                "switch",
                &[
                    ("grid", &["energy_meter"], None),
                    ("l1", &["power_measurement"], None),
                ],
            ),
        ],
        true,
    );
    let (plug, mains, hy, p1) = (
        id_of(c, "plug"),
        id_of(c, "mains"),
        id_of(c, "hy"),
        id_of(c, "p1"),
    );
    assert_eq!(
        set(c, &sa, &plug, "main", json!({ "excluded": true }))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        set(c, &sa, &mains, "main", json!({ "role": "grid" }))
            .await
            .status,
        StatusCode::OK
    );
    let phase = helper_on(c, &sa, &p1, "l1").await;
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, x) in [100.0, 300.0].into_iter().enumerate() {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("plug", "main", "energy_meter", "imported", x, t),
                reading("hy", "main", "energy_meter", "imported", x, t),
            ],
        );
    }
    c.flush(true).await;
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T11:00:00Z"));
    for (d, who, want) in [(&plug, plug.clone(), "excluded"), (&hy, hy.clone(), "found")] {
        let a = get(c, &sa, &format!("{q}&device={d}")).await;
        let p = part_of(&a, &who);
        assert!(p.get("role").is_none() && p["source"] == want, "{a}");
    }
    // The phase, counted by a helper: its power read now.
    let now = now_ms();
    made_at(c, &phase, now - 40 * MINUTE);
    for (i, w) in [500.0, 600.0, 700.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "p1",
                "l1",
                "power_measurement",
                "power",
                w,
                now - 30 * MINUTE + i as i64 * 10 * MINUTE,
            )],
        );
    }
    c.flush(true).await;
    let a = get(c, &sa, &format!("{}&device={phase}", period(now - 2 * HOUR, now))).await;
    let p = part_of(&a, &phase);
    assert!(p.get("role").is_none() && p["source"] == "phase", "{a}");
}

/// (7) Children follow a chain of replacements by hour: under A before the
/// first swap, B from it, C from the second; where the part in force is not
/// seen, the child is at the top in those hours only.
#[test]
fn children_follow_a_chain_of_replacements() {
    let (h1, h2, h3) = (
        "2026-06-15T10:00:00Z",
        "2026-06-15T11:00:00Z",
        "2026-06-15T12:00:00Z",
    );
    let chain = |b_seen: bool| {
        let mut a = counted("d_a", Role::Consumer);
        a.until_hour = Some(at(h2));
        let mut b = counted("d_b", Role::Consumer);
        b.from_hour = Some(at(h2));
        b.until_hour = Some(at(h3));
        b.replaces = Some(PartRef::new("d_a", "main"));
        b.visible = b_seen;
        let mut cc = counted("d_c", Role::Consumer);
        cc.from_hour = Some(at(h3));
        cc.replaces = Some(PartRef::new("d_b", "main"));
        let mut plug = counted("d_plug", Role::Consumer);
        plug.parent = Some(PartRef::new("d_a", "main"));
        vec![
            (a, hours(&[(h1, 500.0)])),
            (b, hours(&[(h2, 600.0)])),
            (cc, hours(&[(h3, 700.0)])),
            (plug, hours(&[(h1, 100.0), (h2, 200.0), (h3, 300.0)])),
        ]
    };
    let a = answer(&work(chain(true), Vec::new()));
    for (d, rest) in [("d_a", 400.0), ("d_b", 400.0), ("d_c", 400.0)] {
        assert!(close(wh(part_of(&a, d), "rest_wh"), rest), "{d}: {a}");
    }
    assert!(close(wh(&a, "measured_wh"), 1800.0), "{a}");
    let a = answer(&work(chain(false), Vec::new()));
    assert!(
        close(wh(&a, "measured_wh"), 500.0 + 700.0 + 200.0),
        "the plug at the top while B is unseen: {a}"
    );
    assert!(close(wh(part_of(&a, "d_c"), "rest_wh"), 400.0), "{a}");
}

/// (15) A new part with its own meter and a helper resolves to its meter.
#[test]
fn a_new_part_with_a_meter_and_a_helper_resolves_to_its_meter() {
    let (h1, h2) = ("2026-06-15T10:00:00Z", "2026-06-15T11:00:00Z");
    let mut old = counted("d_old", Role::Consumer);
    old.until_hour = Some(at(h2));
    let mut new = counted("d_new", Role::Consumer);
    new.from_hour = Some(at(h2));
    new.replaces = Some(PartRef::new("d_old", "main"));
    let mut helper = counted("d_helper", Role::Consumer);
    helper.counts = Some(("d_new".into(), "main".into()));
    helper.from_hour = Some(at(h2));
    helper.replaces = Some(PartRef::new("d_old", "main"));
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_old", "main"));
    let a = answer(&work(
        vec![
            (old, hours(&[(h1, 500.0)])),
            (new, hours(&[(h2, 600.0)])),
            (helper, Hours::new()),
            (plug, hours(&[(h1, 100.0), (h2, 200.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(part_of(&a, "d_new"), "rest_wh"), 400.0), "{a}");
}

/// (8) A part's parent may not be the helper that counts it.
#[tokio::test]
async fn a_part_below_its_own_helper_is_refused() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "switch", &["power_measurement"], &[])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let helper = helper_on(c, &sa, &clamp, "main").await;
    let r = set(
        c,
        &sa,
        &clamp,
        "main",
        json!({ "parent": { "device": helper, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}

/// (9) Whole-home figures go to someone who may see any grid part, a nested
/// one included.
#[test]
fn a_nested_grid_part_seen_gives_the_home_figures() {
    let h = "2026-06-15T10:00:00Z";
    let mut main = counted("d_main", Role::Grid);
    main.visible = false;
    let mut sub = counted("d_sub", Role::Grid);
    sub.parent = Some(PartRef::new("d_main", "main"));
    let a = answer(&work(
        vec![(main, hours(&[(h, 1000.0)])), (sub, hours(&[(h, 400.0)]))],
        Vec::new(),
    ));
    assert!(close(wh(&a["grid"], "drawn_wh"), 1000.0), "{a}");
}

/// (10) One `replaced` question at a time for a device.
#[tokio::test]
async fn one_replaced_question_a_device() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = |serial: &str| {
        proto::Device::new(
            "p1",
            vec![Identifier::new("serial", serial)],
            Availability::Online,
            vec![
                Part::new("l1", vec![PartCapability::new("energy_meter")]),
                Part::new("l2", vec![PartCapability::new("energy_meter")]),
            ],
        )
        .kind("switch")
        .model("Test")
    };
    c.module_devices(MODULE, vec![meter("S1")], true);
    let p1 = id_of(c, "p1");
    for part in ["l1", "l2"] {
        assert_eq!(
            set(c, &sa, &p1, part, json!({ "role": "grid" })).await.status,
            StatusCode::OK
        );
    }
    c.module_devices(MODULE, vec![meter("S2")], false);
    let roles = get(c, &sa, "/energy/roles").await;
    let replaced: Vec<&Json> = roles["questions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|q| q["ask"] == "replaced")
        .collect();
    assert_eq!(replaced.len(), 1, "{roles}");
}

/// (11) A home part by itself takes the main fuse's limit and is asked
/// `replaced` on a new serial.
#[tokio::test]
async fn a_home_meter_by_itself_takes_the_main_fuse_and_is_asked_replaced() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = |serial: &str| {
        proto::Device::new(
            "load",
            vec![Identifier::new("serial", serial)],
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new("energy_meter")]).kind("home_meter".to_owned())],
        )
        .kind("switch")
        .model("Test")
    };
    c.module_devices(MODULE, vec![meter("S1")], true);
    let load = id_of(c, "load");
    // 100 kWh in an hour: above the main fuse's 43 kW, below 1 MW.
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, x) in [1000.0, 101_000.0, 1100.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "load",
                "main",
                "energy_meter",
                "imported",
                x,
                t0 + i as i64 * HOUR,
            )],
        );
    }
    c.flush(true).await;
    let s = get(
        c,
        &sa,
        &format!(
            "/history/samples?device={load}&part=main&capability=energy_meter&value=imported&from=2026-06-15T09:00:00Z&to=2026-06-15T11:59:59Z&resolution=1h"
        ),
    )
    .await;
    let flagged = s["points"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|p| p[2] == json!(["too_fast"]));
    assert!(flagged, "{s}");
    c.module_devices(MODULE, vec![meter("S2")], false);
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"][0]["ask"], "replaced", "{roles}");
}

/// (12) A power-only part of kind `ev_charger` is asked `charger`.
#[tokio::test]
async fn a_power_only_charger_is_asked() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("wb", "ev_charger", &["power_measurement"], &[])],
        true,
    );
    let wb = id_of(c, "wb");
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(
        roles["questions"],
        json!([{ "device": wb, "parts": ["main"], "ask": "charger", "since": roles["questions"][0]["since"] }]),
        "{roles}"
    );
}

/// A part set to `home` makes the home meters found.
#[tokio::test]
async fn a_part_set_to_home_makes_home_meters_found() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device_of(
                "load",
                "switch",
                &[("main", &["energy_meter"], Some("home_meter"))],
            ),
            device("sub", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (load, sub) = (id_of(c, "load"), id_of(c, "sub"));
    assert_eq!(
        set(c, &sa, &sub, "main", json!({ "role": "home" })).await.status,
        StatusCode::OK
    );
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &load, "main")["source"], "found", "{roles}");
}

/// The versions of a device's change and of an answered `replaced`
/// question fit the schema; a question of 70 parts covers 64, its record
/// too; the undo of a `replaced` yes brings the serial's question back; an
/// undo from settings that are not empty keeps what was there.
#[tokio::test]
async fn versions_fit_and_undos_bring_back_what_was() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let ids: Vec<String> = (0..70).map(|i| format!("inv{i}")).collect();
    let parts: Vec<(&str, &[&str], Option<&str>)> = ids
        .iter()
        .map(|p| (p.as_str(), &["energy_meter"][..], None))
        .collect();
    let meter = |serial: &str| {
        proto::Device::new(
            "p1",
            vec![Identifier::new("serial", serial)],
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new("energy_meter")])],
        )
        .kind("power_meter")
        .model("Test")
    };
    c.module_devices(
        MODULE,
        vec![device_of("mi", "solar_inverter", &parts), meter("S1")],
        true,
    );
    let (mi, p1) = (id_of(c, "mi"), id_of(c, "p1"));
    let roles = get(c, &sa, "/energy/roles").await;
    let q = roles["questions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["device"] == mi.as_str())
        .cloned()
        .unwrap_or(Json::Null);
    assert_eq!(q["parts"].as_array().map(Vec::len), Some(64), "{roles}");
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": mi, "ask": "solar", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_role.answered").await;
    assert_eq!(ch["after"]["parts"].as_array().map(Vec::len), Some(64), "{ch}");
    fits_version("energy_role", &ch["before"]);
    // Settings that are not empty: an invert first, then yes to grid.
    assert_eq!(
        set(c, &sa, &p1, "main", json!({ "invert": true })).await.status,
        StatusCode::OK
    );
    let ch = change_of(c, &sa, "device.changed").await;
    fits_version("device", &ch["before"]);
    fits_version("device", &ch["after"]);
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_role.answered").await;
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    let d = get(c, &sa, &format!("/devices/{p1}")).await;
    assert_eq!(
        d["parts"][0]["energy"],
        json!({ "invert": true }),
        "the invert stays: {d}"
    );
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "grid", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // A new serial: answered yes, then undone.
    c.module_devices(MODULE, vec![meter("S2")], false);
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/answer",
        json!({ "device": p1, "ask": "replaced", "yes": true }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "energy_role.answered").await;
    assert!(
        ch["before"]["parts"][0]["energy"]["new_serial"].is_string(),
        "{ch}"
    );
    fits_version("energy_role", &ch["before"]);
    fits_version("energy_role", &ch["after"]);
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    let roles = get(c, &sa, "/energy/roles").await;
    assert!(
        roles["questions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["device"] == p1.as_str() && q["ask"] == "replaced"),
        "{roles}"
    );
}

/// A net register's split each way, in history; a net counter that starts
/// again after 48 hours on a part with no role yet.
#[tokio::test]
async fn a_net_registers_split_is_kept_and_a_late_restart_counts() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "power_meter", &["energy_meter"], &["net"])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let t0 = at("2026-06-15T09:10:00Z");
    for (i, x) in [1000.0, 1500.0, 1200.0, 1700.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "clamp",
                "main",
                "energy_meter",
                "net",
                x,
                t0 + i as i64 * 15 * MINUTE,
            )],
        );
    }
    c.module_readings(
        MODULE,
        vec![reading(
            "clamp",
            "main",
            "energy_meter",
            "net",
            0.0,
            t0 + 48 * HOUR,
        )],
    );
    c.flush(true).await;
    let sum = |value: &str, from: &str, to: &str| {
        let (c, sa, path) = (
            c.clone(),
            sa.clone(),
            format!(
                "/history/samples?device={clamp}&part=main&capability=energy_meter&value={value}&from={from}&to={to}&resolution=1h"
            ),
        );
        async move {
            let s = get(&c, &sa, &path).await;
            s["points"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p[1].as_f64())
                .sum::<f64>()
        }
    };
    let (from, to) = ("2026-06-15T09:00:00Z", "2026-06-17T10:59:59Z");
    // In 09:00: 1,000 Wh in and 300 out; the restart's fall of 1,700 Wh over
    // 48 hours is out of the part, spread over the gap.
    assert!((sum("imported", from, to).await - 1000.0).abs() < 0.01);
    assert!((sum("exported", from, to).await - 2000.0).abs() < 0.01);
    assert!((sum("net", from, to).await + 1000.0).abs() < 0.01);
}

/// A net register's hour across a restart in mid-hour loses nothing: the
/// stop keeps the run of the register and of the imported and exported
/// split from it (`stat_run`), and after the start each goes on from its
/// stored rows and run, as totals do.
#[tokio::test]
async fn a_net_registers_hour_across_a_restart_loses_nothing() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![device("clamp", "power_meter", &["energy_meter"], &["net"])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let t0 = at("2026-06-15T09:00:00Z");
    let read = |c: &Arc<Core>, x: f64, t: i64| {
        c.module_readings(
            MODULE,
            vec![reading("clamp", "main", "energy_meter", "net", x, t)],
        );
    };
    read(c, 1000.0, t0 + 5 * MINUTE);
    read(c, 1300.0, t0 + 20 * MINUTE);
    // The orderly stop writes the hour that runs and each value's run.
    c.flush(true).await;
    let ids: Vec<i64> = {
        let m = lock(&c.model);
        ["net", "imported", "exported"]
            .iter()
            .filter_map(|v| {
                m.value_keys
                    .iter()
                    .find(|(_, k)| k.0 == clamp && k.1 == "main" && k.2 == "energy_meter" && k.3 == *v)
                    .map(|(id, _)| *id)
            })
            .collect()
    };
    assert_eq!(ids.len(), 3, "{ids:?}");
    let kept = ids.clone();
    let runs =
        c.db.call(move |dbs| {
            let mut n = 0;
            for v in &kept {
                n += dbs
                    .stats
                    .query_row("SELECT count(*) FROM stat_run WHERE value_id = ?1", [v], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(n)
        })
        .await
        .unwrap_or_default();
    assert_eq!(runs, 3, "each keeps its run");
    // Another core on the same data: a start.
    let c2 = Core::open(c.cfg.clone()).await.unwrap();
    read(&c2, 1100.0, t0 + 40 * MINUTE);
    read(&c2, 1600.0, t0 + 55 * MINUTE);
    c2.flush(true).await;
    let sa = session(&c2, &amy);
    let sum = |value: &str| {
        let (c, sa, path) = (
            c2.clone(),
            sa.clone(),
            format!(
                "/history/samples?device={clamp}&part=main&capability=energy_meter&value={value}&from=2026-06-15T09:00:00Z&to=2026-06-15T09:59:59Z&resolution=1h"
            ),
        );
        async move {
            let s = get(&c, &sa, &path).await;
            s["points"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p[1].as_f64())
                .sum::<f64>()
        }
    };
    // In 09:00: 300 Wh in, 200 out after the start, 500 in.
    for (value, want) in [("net", 600.0), ("imported", 800.0), ("exported", 200.0)] {
        let got = sum(value).await;
        assert!((got - want).abs() < 0.01, "{value}: {got}");
    }
}

/// A helper's first and last hours around a swap: the old part's helper
/// counts the hours before the swap's hour, the new one's from it.
#[tokio::test]
async fn helpers_count_each_side_of_a_swap() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["power_measurement"], &[]),
            device("new", "switch", &["power_measurement"], &[]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    let (ho, hn) = (
        helper_on(c, &sa, &old, "main").await,
        helper_on(c, &sa, &new, "main").await,
    );
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let now = now_ms();
    let start = now - now.rem_euclid(HOUR) - 3 * HOUR;
    made_at(c, &ho, start - 10 * MINUTE);
    made_at(c, &hn, start - 10 * MINUTE);
    // 1 kW on each, read every 30 minutes for three hours.
    for i in 0..=6 {
        let t = start + i * 30 * MINUTE;
        for d in ["old", "new"] {
            c.module_readings(
                MODULE,
                vec![reading(
                    d,
                    "main",
                    "power_measurement",
                    "power",
                    1000.0 + i as f64 / 10.0,
                    t,
                )],
            );
        }
    }
    c.flush(true).await;
    let swap = start + HOUR + 20 * MINUTE;
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": format_rfc3339(swap) }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = get(c, &sa, &period(start, start + 3 * HOUR)).await;
    let drawn: Vec<f64> = a["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| wh(x, "drawn_wh"))
        .collect();
    assert_eq!(drawn.len(), 3, "{a}");
    assert!(
        drawn.iter().all(|x| (x - 1000.0).abs() < 1.0),
        "one helper each hour, the old before the swap's hour: {a}"
    );
}

// ------------------------------------------------------------------ the third round

/// The structure is the home's, the view is the person's: two people who
/// see different devices of one home get the same grid and home, and each
/// the rest less what they see at the top; a chain of replacements (A, then
/// B, then C, a plug below A) goes on through B for someone who may not see
/// B, the plug at the top in B's hours alone.
#[tokio::test]
async fn two_people_see_one_home_through_a_chain_of_replacements() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("grid", "switch", &["energy_meter"], &[]),
            device("a", "switch", &["energy_meter"], &[]),
            device("b", "switch", &["energy_meter"], &[]),
            device("c", "switch", &["energy_meter"], &[]),
            device("plug", "plug", &["energy_meter"], &[]),
        ],
        true,
    );
    let ids: Vec<String> = ["grid", "a", "b", "c", "plug"]
        .iter()
        .map(|d| id_of(c, d))
        .collect();
    let (grid, a, b, cc, plug) = (&ids[0], &ids[1], &ids[2], &ids[3], &ids[4]);
    assert_eq!(
        set(c, &sa, grid, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let r = set(
        c,
        &sa,
        plug,
        "main",
        json!({ "parent": { "device": a, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Each hour from 10:00 to 14:00: the grid 3,000 Wh, A 500, B 600, C 700,
    // the plug 100.
    let t0 = at("2026-06-15T09:30:00Z");
    for i in 0..=4 {
        let t = t0 + i * HOUR;
        let x = i as f64;
        c.module_readings(
            MODULE,
            vec![
                reading(
                    "grid",
                    "main",
                    "energy_meter",
                    "imported",
                    10_000.0 + 3000.0 * x,
                    t,
                ),
                reading("a", "main", "energy_meter", "imported", 1000.0 + 500.0 * x, t),
                reading("b", "main", "energy_meter", "imported", 2000.0 + 600.0 * x, t),
                reading("c", "main", "energy_meter", "imported", 3000.0 + 700.0 * x, t),
                reading("plug", "main", "energy_meter", "imported", 100.0 + 100.0 * x, t),
            ],
        );
    }
    c.flush(true).await;
    for (from, to, when) in [(a, b, "2026-06-15T11:20:00Z"), (b, cc, "2026-06-15T12:20:00Z")] {
        let r = send(
            c,
            &sa,
            "POST",
            "/energy/roles/replace",
            json!({ "from": { "device": from, "part": "main" }, "to": { "device": to, "part": "main" }, "at": when }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let q = period(at("2026-06-15T09:00:00Z"), at("2026-06-15T14:00:00Z"));
    let sees = |name: &str, list: &[&String]| {
        let devices = list.iter().map(|d| ((*d).clone(), Right::See)).collect();
        let name = name.to_owned();
        async move {
            let who = person(
                c,
                &name,
                Rights {
                    home: Right::None,
                    devices,
                    ..Rights::default()
                },
            )
            .await;
            session(c, &who)
        }
    };
    let sb = sees("bo", &[grid, a, cc, plug]).await;
    let sc = sees("cy", &[grid, b]).await;
    // Everyone's home: 12,000 Wh; A counts 10:00, B 11:00, C 12:00 and 13:00.
    for (s, top, rests) in [
        (&sa, 2500.0, vec![(a, 400.0), (b, 500.0), (cc, 1200.0)]),
        (&sb, 2000.0, vec![(a, 400.0), (cc, 1200.0)]),
        (&sc, 600.0, vec![]),
    ] {
        let x = get(c, s, &q).await;
        super::tests::fits_the_contract(&x);
        assert!(close(wh(&x["grid"], "drawn_wh"), 12_000.0), "{x}");
        assert!(close(wh(&x["home"], "wh"), 12_000.0), "{x}");
        assert!(close(wh(&x["rest"], "wh"), 12_000.0 - top), "{top}: {x}");
        for (d, r) in rests {
            assert!(close(wh(part_of(&x, d), "rest_wh"), r), "{d}: {x}");
        }
    }
    let x = get(c, &sb, &q).await;
    assert_eq!(part_of(&x, plug)["parent"]["device"], cc.as_str(), "{x}");
}

/// (1) A helper keeps its part's replacement for someone who may not see
/// the part: the old part's helper counts the hours before the swap's, the
/// new one's from it, the same for everyone.
#[tokio::test]
async fn a_helper_keeps_its_parts_swap_for_who_cannot_see_the_part() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["power_measurement"], &[]),
            device("new", "switch", &["power_measurement"], &[]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    let (ho, hn) = (
        helper_on(c, &sa, &old, "main").await,
        helper_on(c, &sa, &new, "main").await,
    );
    let now = now_ms();
    let start = now - now.rem_euclid(HOUR) - 3 * HOUR;
    made_at(c, &ho, start - 10 * MINUTE);
    made_at(c, &hn, start - 10 * MINUTE);
    for i in 0..=6 {
        let t = start + i * 30 * MINUTE;
        for d in ["old", "new"] {
            c.module_readings(
                MODULE,
                vec![reading(
                    d,
                    "main",
                    "power_measurement",
                    "power",
                    1000.0 + i as f64 / 10.0,
                    t,
                )],
            );
        }
    }
    c.flush(true).await;
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" }, "at": format_rfc3339(start + HOUR + 20 * MINUTE) }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(ho.clone(), Right::See), (hn.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let q = period(start, start + 3 * HOUR);
    for s in [&sa, &session(c, &bo)] {
        let a = get(c, s, &q).await;
        assert!(
            (wh(&a, "measured_wh") - 3000.0).abs() < 3.0,
            "one helper each hour: {a}"
        );
        assert!((wh(part_of(&a, &ho), "wh") - 1000.0).abs() < 1.0, "{a}");
    }
}

/// (6) A helper beside its part's own meter counts the hours before the
/// meter's first, for someone who may not see the meter too.
#[tokio::test]
async fn a_helper_beside_its_meter_counts_until_it_for_anyone() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["power_measurement", "energy_meter"],
            &[],
        )],
        true,
    );
    let plug = id_of(c, "plug");
    let helper = helper_on(c, &sa, &plug, "main").await;
    let now = now_ms();
    let start = now - now.rem_euclid(HOUR) - 3 * HOUR;
    made_at(c, &helper, start - 10 * MINUTE);
    for i in 0..=6 {
        let t = start + i * 30 * MINUTE;
        c.module_readings(
            MODULE,
            vec![reading(
                "plug",
                "main",
                "power_measurement",
                "power",
                1000.0 + i as f64 / 10.0,
                t,
            )],
        );
    }
    // The plug's own meter reads from 1.30 hours on: its first hour is the
    // second.
    for (k, x) in [(3, 5000.0), (5, 6000.0)] {
        c.module_readings(
            MODULE,
            vec![reading(
                "plug",
                "main",
                "energy_meter",
                "imported",
                x,
                start + k * 30 * MINUTE,
            )],
        );
    }
    c.flush(true).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(helper.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let q = period(start, start + 3 * HOUR);
    for s in [&sa, &session(c, &bo)] {
        let a = get(c, s, &q).await;
        assert!(
            (wh(part_of(&a, &helper), "wh") - 1000.0).abs() < 1.0,
            "the helper's first hour alone: {a}"
        );
    }
}

/// (3) Nesting within a role follows the swaps: a grid part below a grid
/// meter that was replaced is inside the part in force each hour; in the
/// hours that part is gone (the old meter's device removed), at the top.
#[test]
fn nesting_within_a_role_follows_the_swaps() {
    let (h1, h2) = ("2026-06-15T10:00:00Z", "2026-06-15T11:00:00Z");
    let mut new = counted("d_new", Role::Grid);
    new.from_hour = Some(at(h2));
    new.replaces = Some(PartRef::new("d_old", "main"));
    let mut sub = counted("d_sub", Role::Grid);
    sub.parent = Some(PartRef::new("d_old", "main"));
    let a = answer(&work(
        vec![
            (new, hours(&[(h2, 1000.0)])),
            (sub, hours(&[(h1, 300.0), (h2, 400.0)])),
        ],
        Vec::new(),
    ));
    assert!(close(wh(&a["grid"], "drawn_wh"), 1300.0), "{a}");
}

/// (5) A nested part keeps its `parent` with no energy in the period: a
/// sub-circuit at 0 Wh with a plug below it, a charger that only gave
/// energy out.
#[test]
fn a_nested_part_keeps_its_parent_at_zero() {
    let h = "2026-06-15T10:00:00Z";
    let main = counted("d_main", Role::Consumer);
    let mut sub = counted("d_sub", Role::Consumer);
    sub.parent = Some(PartRef::new("d_main", "main"));
    let mut plug = counted("d_plug", Role::Consumer);
    plug.parent = Some(PartRef::new("d_sub", "main"));
    let mut car = counted("d_car", Role::Charger);
    car.parent = Some(PartRef::new("d_main", "main"));
    car.out = Some(2);
    let a = answer(&work(
        vec![
            (main, hours(&[(h, 1000.0)])),
            (sub, Hours::new()),
            (plug, hours(&[(h, 100.0)])),
            (car, Hours::new()),
        ],
        vec![Hours::new(), Hours::new(), Hours::new(), hours(&[(h, 50.0)])],
    ));
    assert_eq!(part_of(&a, "d_sub")["parent"]["device"], "d_main", "{a}");
    assert_eq!(part_of(&a, "d_car")["parent"]["device"], "d_main", "{a}");
    assert_eq!(part_of(&a, "d_plug")["parent"]["device"], "d_sub", "{a}");
}

/// (4) An undo whose energy step rests on its PATCH step holds: the
/// PATCH's version (the estimate back) is applied to a copy first and the
/// energy step (the role it fits by that estimate) checked on it.
#[tokio::test]
async fn an_undo_whose_check_rests_on_its_patch_holds() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("tv", "tv", &["onoff"], &[])], true);
    let tv = id_of(c, "tv");
    for body in [
        json!({ "parts": { "main": { "estimate": { "watts": 100 } } } }),
        json!({ "parts": { "main": { "energy": { "role": "consumer" } } } }),
        json!({ "name": "Kitchen TV", "parts": { "main": { "estimate": null, "energy": null } } }),
    ] {
        let r = send(c, &sa, "PATCH", &format!("/devices/{tv}"), body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let ch = change_of(c, &sa, "device.changed").await;
    assert_eq!(ch["undo"], "possible", "{ch}");
    let undo = send(
        c,
        &sa,
        "POST",
        &format!("/changes/{}/undo", ch["id"].as_str().unwrap_or_default()),
        json!({}),
    )
    .await;
    assert_eq!(undo.status, StatusCode::OK, "{}", undo.json);
    let d = get(c, &sa, &format!("/devices/{tv}")).await;
    assert_eq!(d["parts"][0]["estimate"]["watts"].as_f64(), Some(100.0), "{d}");
    assert_eq!(d["parts"][0]["energy"]["role"], "consumer", "{d}");
    assert_ne!(d["name"], "Kitchen TV", "{d}");
}

/// (7) The first `home_meter` counts energy: a part with an energy meter,
/// or a power-only part with an energy-from-power helper on it; never a
/// power-only part with no helper.
#[tokio::test]
async fn the_first_home_meter_counts_energy() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("power", "home_meter", &["power_measurement"], &[]),
            device("meter", "home_meter", &["energy_meter"], &[]),
        ],
        true,
    );
    let (power, meter) = (id_of(c, "power"), id_of(c, "meter"));
    {
        let mut m = lock(&c.model);
        for (d, added) in [(&power, 1), (&meter, 2)] {
            if let Some(d) = m.devices.get_mut(d) {
                d.added = added;
            }
        }
    }
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &meter, "main")["role"], "home", "{roles}");
    assert_eq!(roles_entry(&roles, &power, "main")["source"], "found", "{roles}");
    helper_on(c, &sa, &power, "main").await;
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles_entry(&roles, &power, "main")["role"], "home", "{roles}");
    assert_eq!(roles_entry(&roles, &meter, "main")["source"], "found", "{roles}");
}

/// (10) A change's versions are taken from the model when it is made: two
/// answers on one device written one after the other each record their own
/// before and after.
#[tokio::test]
async fn two_saves_of_one_device_record_their_own_versions() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device_of(
            "inv",
            "switch",
            &[
                ("pv", &["energy_meter"], Some("solar_inverter")),
                ("ev", &["energy_meter"], Some("ev_charger")),
            ],
        )],
        true,
    );
    let inv = id_of(c, "inv");
    let roles = get(c, &sa, "/energy/roles").await;
    assert_eq!(roles["questions"].as_array().map(Vec::len), Some(2), "{roles}");
    // Both answers change the model before either is written: the database
    // thread is busy first.
    let busy = c.db.call(|_| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        Ok(())
    });
    let answer = |ask: &'static str| {
        send(
            c,
            &sa,
            "POST",
            "/energy/roles/answer",
            json!({ "device": inv, "ask": ask, "yes": true }),
        )
    };
    let (_, r1, r2) = tokio::join!(busy, answer("solar"), answer("charger"));
    assert_eq!(
        (r1.status, r2.status),
        (StatusCode::OK, StatusCode::OK),
        "{} {}",
        r1.json,
        r2.json
    );
    let list = get(c, &sa, "/changes").await;
    let ids: Vec<String> = list["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["what"] == "energy_role.answered")
        .filter_map(|x| x["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(ids.len(), 2, "{list}");
    for id in ids {
        let ch = get(c, &sa, &format!("/changes/{id}")).await;
        let role = |v: &Json| v["parts"][0]["energy"]["role"].clone();
        assert!(role(&ch["before"]).is_null(), "its own before: {ch}");
        assert!(role(&ch["after"]).is_string(), "its own after: {ch}");
    }
}

/// (12) A device's version with an estimate fits the change schema.
#[tokio::test]
async fn a_device_version_with_an_estimate_fits() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("tv", "tv", &["onoff"], &[])], true);
    let tv = id_of(c, "tv");
    let r = send(
        c,
        &sa,
        "PATCH",
        &format!("/devices/{tv}"),
        json!({ "parts": { "main": { "estimate": { "watts": 100, "off_watts": 1 } } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let ch = change_of(c, &sa, "device.changed").await;
    assert_eq!(
        ch["after"]["parts"]["main"]["estimate"]["watts"].as_f64(),
        Some(100.0),
        "{ch}"
    );
    fits_version("device", &ch["before"]);
    fits_version("device", &ch["after"]);
}

/// A line of `/proc/self/status`, in kB.
fn status_kb(field: &str) -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix(field)?.strip_prefix(':'))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(f64::NAN)
}

/// (11) A year of 30 parts, each with an hourly row for every hour of the
/// year, a grid and a solar part among them and ten plugs below circuits,
/// answered and measured: the time of the request and its memory at its
/// peak (Decision 10: 300 ms and 4 MB on the smallest hub). A measure, run
/// alone in release: `cargo test --release -p homesm-core --lib
/// a_years_answer_of_30_parts -- --ignored --nocapture --test-threads=1`.
#[tokio::test]
#[ignore = "a measure: run alone, in release"]
async fn a_years_answer_of_30_parts_is_measured() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let names: Vec<String> = (0..30).map(|i| format!("m{i:02}")).collect();
    c.module_devices(
        MODULE,
        names
            .iter()
            .map(|n| device(n, "switch", &["energy_meter"], &[]))
            .collect(),
        true,
    );
    let ids: Vec<String> = names.iter().map(|n| id_of(c, n)).collect();
    for (k, energy) in [(0, json!({ "role": "grid" })), (1, json!({ "role": "solar" }))] {
        assert_eq!(set(c, &sa, &ids[k], "main", energy).await.status, StatusCode::OK);
    }
    for k in 20..30 {
        let r = set(
            c,
            &sa,
            &ids[k],
            "main",
            json!({ "parent": { "device": ids[k - 18], "part": "main" } }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let first = at("2025-01-01T00:00:00Z");
    for n in &names {
        c.module_readings(
            MODULE,
            vec![
                reading(n, "main", "energy_meter", "imported", 0.0, first - HOUR),
                reading(n, "main", "energy_meter", "exported", 0.0, first - HOUR),
            ],
        );
    }
    c.flush(true).await;
    let values: Vec<i64> = {
        let m = lock(&c.model);
        ids.iter()
            .enumerate()
            .flat_map(|(k, id)| {
                let ways: &[&str] = if k < 2 {
                    &["imported", "exported"]
                } else {
                    &["imported"]
                };
                ways.iter()
                    .filter_map(|w| {
                        m.value_ids
                            .get(&(
                                id.clone(),
                                "main".to_owned(),
                                "energy_meter".to_owned(),
                                (*w).to_owned(),
                            ))
                            .copied()
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    assert_eq!(values.len(), 32);
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut st = tx
                .prepare(&format!(
                    "INSERT OR REPLACE INTO stat_hour (d, value_id, start, sum, last, n, flags) VALUES (?2 / {}, ?1, ?2, ?3, ?4, 12, 0)",
                    crate::db::HOUR_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            for v in &values {
                for hour in 0..8760 {
                    let x = 100.0 + (hour % 24) as f64;
                    st.execute(rusqlite::params![v, first + hour * HOUR, x, x * (hour + 1) as f64])
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let q = period(first, at("2026-01-01T00:00:00Z"));
    // Its peak memory, from the resident set before it.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let before = status_kb("VmRSS");
    let t = std::time::Instant::now();
    let a = get(c, &sa, &q).await;
    let cold = t.elapsed();
    let peak = status_kb("VmHWM");
    let t = std::time::Instant::now();
    let _ = get(c, &sa, &q).await;
    let warm = t.elapsed();
    println!(
        "a year of 30 parts: {} ms the first time, {} ms the second; memory at its peak {:.1} MB above the {:.1} MB before",
        cold.as_millis(),
        warm.as_millis(),
        (peak - before) / 1024.0,
        before / 1024.0
    );
    assert!(wh(&a["grid"], "drawn_wh") > 0.0, "{}", a["grid"]);
    assert_eq!(a["parts"].as_array().map(Vec::len), Some(28), "{}", a["parts"]);
}

/// Only a part whose module declared no kind can be a meter's phase: a
/// declared kind is the part's own, the device's included. A Fronius GEN24
/// (a solar inverter: `solar` of power alone, kind `solar_inverter`;
/// `battery` of power alone, kind `home_battery`; `grid`, kind
/// `grid_meter`, counting energy) has no phase: solar and battery are asked
/// by their kinds, the grid by its grid meter's rule.
#[tokio::test]
async fn a_declared_kind_is_never_a_phase() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device_of(
            "gen24",
            "solar_inverter",
            &[
                ("solar", &["power_measurement"], Some("solar_inverter")),
                ("battery", &["power_measurement"], Some("home_battery")),
                ("grid", &["energy_meter"], Some("grid_meter")),
            ],
        )],
        true,
    );
    let gen24 = id_of(c, "gen24");
    let roles = get(c, &sa, "/energy/roles").await;
    for part in ["solar", "battery", "grid"] {
        let e = roles_entry(&roles, &gen24, part);
        assert_eq!(e["source"], "asked", "{part}: {roles}");
        assert!(e.get("phase_of").is_none(), "{part}: {roles}");
    }
    let asks: Vec<&str> = roles["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|q| q["device"] == gen24.as_str())
        .filter_map(|q| q["ask"].as_str())
        .collect();
    for ask in ["solar", "battery", "grid"] {
        assert!(asks.contains(&ask), "{ask}: {roles}");
    }
}

/// A 3 × 25 A main fuse gives a grid part a limit of 1.6 ×
/// 17,250 W = 27.6 kW: 30 kWh in an hour is too fast, 25 kWh is not; set and
/// taken away with `PATCH /energy/roles`, in the roles' settings.
#[tokio::test]
async fn a_3_x_25_a_fuse_gives_a_grid_part_a_27_6_kw_limit() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"], &[])],
        true,
    );
    let mains = id_of(c, "mains");
    let r = set(c, &sa, &mains, "main", json!({ "role": "grid" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = send(
        c,
        &sa,
        "PATCH",
        "/energy/roles",
        json!({ "main_fuse": { "amps": 25, "phases": 3 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["settings"],
        json!({ "phases_apart": false, "main_fuse": { "amps": 25, "phases": 3, "volts": 230 } }),
        "{}",
        r.json
    );
    let t0 = at("2026-06-15T09:30:00Z");
    for (i, x) in [1000.0, 31_000.0, 56_000.0].into_iter().enumerate() {
        c.module_readings(
            MODULE,
            vec![reading(
                "mains",
                "main",
                "energy_meter",
                "imported",
                x,
                t0 + i as i64 * HOUR,
            )],
        );
    }
    c.flush(true).await;
    let s = get(
        c,
        &sa,
        &format!(
            "/history/samples?device={mains}&part=main&capability=energy_meter&value=imported&from=2026-06-15T09:00:00Z&to=2026-06-15T11:59:59Z&resolution=1h"
        ),
    )
    .await;
    let flagged: Vec<bool> = s["points"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| p[2] == json!(["too_fast"]))
        .collect();
    assert!(flagged.iter().any(|f| *f), "30 kW is too fast: {s}");
    assert!(!flagged.iter().all(|f| *f), "25 kW is not: {s}");
    let changes = get(c, &sa, "/changes").await;
    assert!(
        changes.to_string().contains("energy_settings.changed"),
        "{changes}"
    );
    let r = send(c, &sa, "PATCH", "/energy/roles", json!({ "main_fuse": null })).await;
    assert_eq!(r.json["settings"], json!({ "phases_apart": false }), "{}", r.json);
    let r = send(
        c,
        &sa,
        "PATCH",
        "/energy/roles",
        json!({ "main_fuse": { "amps": 25, "phases": 2 } }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/main_fuse/phases", "{}", r.json);
}

/// (Review B.1, B.2) A replacement never goes back past a swap, and a part
/// is swapped once each way: an `at` before the part replaced came in is
/// refused at `/at`, a part already replaced and a part already replacing
/// another are refused `409`; spans that end before they start (stored so
/// by an older core) count nothing and never stop an answer.
#[tokio::test]
async fn a_replacement_never_goes_back_past_a_swap() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        ["a", "b", "x", "y"]
            .into_iter()
            .map(|d| device(d, "switch", &["energy_meter"], &[]))
            .collect(),
        true,
    );
    let [a, b, x, y] = ["a", "b", "x", "y"].map(|d| id_of(c, d));
    assert_eq!(
        set(c, &sa, &a, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    let t0 = at("2026-06-15T09:30:00Z");
    for i in 0..=4 {
        let t = t0 + i * HOUR;
        let r =
            |d: &str, base: f64| reading(d, "main", "energy_meter", "imported", base + 100.0 * i as f64, t);
        c.module_readings(
            MODULE,
            vec![r("a", 1000.0), r("b", 5000.0), r("x", 9000.0), r("y", 100.0)],
        );
    }
    c.flush(true).await;
    let replace = |from: &str, to: &str, at: &str| json!({ "from": { "device": from, "part": "main" }, "to": { "device": to, "part": "main" }, "at": at });
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        replace(&a, &b, "2026-06-15T11:20:00Z"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // b came in at 11:20: it is not replaced at 10:00.
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        replace(&b, &x, "2026-06-15T10:00:00Z"),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/at")),
        "{}",
        r.json
    );
    // a is replaced already; b replaces a already.
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        replace(&a, &x, "2026-06-15T12:00:00Z"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        replace(&y, &b, "2026-06-15T12:00:00Z"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // A span stored backwards (b out at 10:00 though it came in at 11:20,
    // x in from 10:00): every answer still comes.
    {
        let mut m = lock(&c.model);
        let back = at("2026-06-15T10:00:00Z");
        if let Some(e) = m
            .devices
            .get_mut(&b)
            .and_then(|d| d.parts.entry("main".into()).or_default().energy.as_mut())
        {
            e.until = Some(back);
        }
        if let Some(d) = m.devices.get_mut(&x) {
            d.parts.entry("main".into()).or_default().energy = Some(PartEnergy {
                role: Some(Role::Grid),
                replaces: Some(Swap {
                    device: b.clone(),
                    part: "main".into(),
                    at: back,
                }),
                ..PartEnergy::default()
            });
        }
    }
    let (from, to) = (at("2026-06-15T00:00:00Z"), at("2026-06-16T00:00:00Z"));
    for path in [
        period(from, to),
        period(from - 6 * 24 * HOUR, to),
        "/energy/profile?day=2026-06-15".to_owned(),
        format!(
            "/energy/export?from={}&to={}",
            format_rfc3339(from),
            format_rfc3339(to)
        ),
        "/energy/always-on".to_owned(),
        "/energy/power-down".to_owned(),
        "/energy/headline".to_owned(),
    ] {
        let r = call(c, As::Cookie(&sa), None, "GET", &path, None, &[]).await;
        assert!(
            r.status != StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {}",
            r.json
        );
    }
    // The rollup makes those days, on the database thread, and goes on.
    super::days::roll_at(c, now_ms()).await;
    let a = get(c, &sa, &period(from - 6 * 24 * HOUR, to)).await;
    assert!(a["grid"]["drawn_wh"].as_f64().is_some_and(|x| x >= 0.0), "{a}");
}

/// (Review B.3) One energy-from-power helper a part: a second is refused
/// `409`; of a pair an older core let be, the first by id counts and the
/// other is found, not used (`second_helper`).
#[tokio::test]
async fn one_energy_helper_a_part() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("clamp", "switch", &["power_measurement"], &[])],
        true,
    );
    let clamp = id_of(c, "clamp");
    let body = json!({
        "type": "energy",
        "name": "Mains",
        "inputs": [{ "device": clamp, "part": "main", "capability": "power_measurement", "value": "power" }],
    });
    let r = send(c, &sa, "POST", "/devices/helpers", body.clone()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let first = r.json["id"].as_str().unwrap().to_owned();
    let r = send(c, &sa, "POST", "/devices/helpers", body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // A pair kept from before: the second by id is found, not used.
    {
        let mut m = lock(&c.model);
        let mut twin = m.devices[&first].clone();
        twin.id = "d_zzzzzzzzzz".into();
        m.devices.insert(twin.id.clone(), twin);
    }
    let roles = get(c, &sa, "/energy/roles").await;
    let why: Vec<(String, String)> = roles["unassigned"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|u| {
            (
                u["device"].as_str().unwrap_or("").to_owned(),
                u["why"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert!(
        why.contains(&("d_zzzzzzzzzz".to_owned(), "second_helper".to_owned())),
        "{roles}"
    );
    assert!(!why.iter().any(|(d, _)| *d == first), "{roles}");
}

/// (Review nit 5) `GET /energy/roles` names a parent the asker may not see
/// as hidden, by neither device nor part.
#[tokio::test]
async fn a_parent_the_asker_may_not_see_is_hidden() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("circ", "switch", &["energy_meter"], &[]),
            device("plug", "plug", &["energy_meter"], &[]),
        ],
        true,
    );
    let (circ, plug) = (id_of(c, "circ"), id_of(c, "plug"));
    let r = set(
        c,
        &sa,
        &plug,
        "main",
        json!({ "parent": { "device": circ, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let bo = person(
        c,
        "bo",
        Rights {
            places: [(
                crate::model::FIRST_HOME.to_owned(),
                crate::model::Right::Configure,
            )]
            .into(),
            // The plug in no room, given; the circuit not.
            devices: [(plug.clone(), crate::model::Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let roles = get(c, &session(c, &bo), "/energy/roles").await;
    let entry = roles["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|x| x["device"] == plug.as_str())
        .cloned()
        .unwrap_or_default();
    assert_eq!(entry["parent_hidden"], true, "{roles}");
    assert!(entry.get("parent").is_none(), "{roles}");
    assert!(!roles.to_string().contains(&circ), "{roles}");
}

/// (Review nit 3) A replacement writes `home.db` first and changes the model
/// only once that succeeded: a write that fails leaves both as they were.
#[tokio::test]
async fn a_replacement_that_cannot_be_written_changes_nothing() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("old", "switch", &["energy_meter"], &[]),
            device("new", "switch", &["energy_meter"], &[]),
        ],
        true,
    );
    let (old, new) = (id_of(c, "old"), id_of(c, "new"));
    assert_eq!(
        set(c, &sa, &old, "main", json!({ "role": "grid" })).await.status,
        StatusCode::OK
    );
    c.db.call(|dbs| {
        dbs.home
            .execute_batch(
                "CREATE TRIGGER no_parts BEFORE UPDATE OF parts ON device BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let r = send(
        c,
        &sa,
        "POST",
        "/energy/roles/replace",
        json!({ "from": { "device": old, "part": "main" }, "to": { "device": new, "part": "main" } }),
    )
    .await;
    assert!(r.status.is_server_error(), "{}", r.json);
    let m = lock(&c.model);
    assert!(
        super::roles::stored(&m, &old, "main").is_some_and(|e| e.until.is_none()),
        "the model unchanged"
    );
    assert!(super::roles::stored(&m, &new, "main").is_none_or(|e| e.replaces.is_none()));
}
