//! The surplus manager's decisions (energy/surplus.rs): loads switched in
//! order, `min_on` through a cloud, the batteries first below their level,
//! daily minutes from the grid, a load switched by hand, stale figures, a
//! restart, one switch a step.

use homesm_base::time::{DAY, HOUR, MINUTE, SECOND};

use super::*;
use crate::energy::live::{Node, Snapshot};

const DELAY: i64 = 60 * SECOND;

fn rule(watts: f64) -> Rule {
    Rule {
        watts,
        min_on: 10 * MINUTE,
        min_off: 5 * MINUTE,
        daily: None,
    }
}

/// The moment `t` of day 0 with `surplus`, each load reporting `reported`.
fn at(t: i64, surplus: Option<f64>, reported: &[Option<bool>]) -> Moment {
    Moment {
        t,
        day: 0,
        midnight: 0,
        next_midnight: DAY,
        surplus,
        reported: reported.to_vec(),
        by: vec![None; reported.len()],
        grid_at: None,
    }
}

/// Runs the decisions every 10 s from `from` to `to` with `surplus(t)`,
/// each load reporting what the helper switched: the switches made.
fn run(
    rules: &[Rule],
    st: &mut State,
    (from, to): (i64, i64),
    surplus: impl Fn(i64) -> Option<f64>,
) -> Vec<(i64, usize, bool, Reason)> {
    let mut out = Vec::new();
    let mut t = from;
    while t < to {
        let reported: Vec<Option<bool>> = (0..rules.len())
            .map(|i| st.loads.get(i).map(on_now).or(Some(false)))
            .collect();
        let d = decide(rules, DELAY, st, &at(t, surplus(t), &reported));
        if let Some((i, on, why)) = d.switch {
            out.push((t, i, on, why));
        }
        t += 10 * SECOND;
    }
    out
}

/// Two loads go on in order on a rising surplus, a delay apart, and off in
/// reverse on a falling one, each after its `min_on`.
#[test]
fn two_loads_on_in_order_and_off_in_reverse() {
    let rules = [rule(1500.0), rule(800.0)];
    let mut st = State::default();
    let rising = |t: i64| Some(if t < 10 * MINUTE { 1800.0 } else { 2500.0 });
    let on = run(&rules, &mut st, (0, 20 * MINUTE), rising);
    assert_eq!(
        on.iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(),
        vec![(0, true), (1, true)],
        "{on:?}"
    );
    assert_eq!(on[0].0, DELAY);
    assert!(on[1].0 >= on[0].0 + DELAY);
    let off = run(&rules, &mut st, (20 * MINUTE, 40 * MINUTE), |_| Some(-500.0));
    assert_eq!(
        off.iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(),
        vec![(1, false), (0, false)],
        "{off:?}"
    );
    assert!(off[1].0 >= off[0].0 + DELAY);
}

/// A cloud right after a load went on: it stays on for its `min_on`.
#[test]
fn min_on_keeps_a_load_on_through_a_cloud() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    let on = run(&rules, &mut st, (0, 2 * MINUTE), |_| Some(2000.0));
    assert_eq!(on.len(), 1);
    let at_on = on[0].0;
    let off = run(&rules, &mut st, (2 * MINUTE, 30 * MINUTE), |_| Some(-300.0));
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0].0 >= at_on + 10 * MINUTE, "{off:?}");
}

/// The grid returns 1,500 W and the battery charges 400 W at 62 % with
/// `battery_min` 50: 1,800 W of surplus; at 45 % the charge does not count:
/// 1,400 W, and the 1,500 W heater waits. A battery that gives counts
/// whatever its level.
#[test]
fn below_battery_min_the_batteries_charge_first() {
    let snap = |level: f64, b: f64| Snapshot {
        grid: Some(Node {
            w: -1500.0,
            stale: false,
        }),
        battery: Some(Node { w: b, stale: false }),
        level: Some(level),
        ..Snapshot::default()
    };
    assert_eq!(surplus_of(&snap(62.0, -400.0), 50.0, 100.0), Some(1800.0));
    assert_eq!(surplus_of(&snap(45.0, -400.0), 50.0, 100.0), Some(1400.0));
    assert_eq!(surplus_of(&snap(45.0, 300.0), 50.0, 100.0), Some(1100.0));
    let rules = [rule(1500.0)];
    let mut st = State::default();
    assert!(run(&rules, &mut st, (0, 5 * MINUTE), |_| Some(1400.0)).is_empty());
}

/// `daily` 120 minutes by 16:00 after a cloudy morning that gave 30: at
/// 14:30 the heater goes on from the grid, and stays on until its minutes
/// are done, whatever the surplus.
#[test]
fn daily_minutes_run_from_the_grid_by_their_hour() {
    let rules = [Rule {
        daily: Some((120 * MINUTE, 16 * 60)),
        ..rule(1500.0)
    }];
    let mut st = State::default();
    let by = |t: i64, s: Option<f64>, r: bool| Moment {
        by: vec![Some(16 * HOUR)],
        ..at(t, s, &[Some(r)])
    };
    // 30 minutes on the surplus in the morning.
    let d = decide(&rules, DELAY, &mut st, &by(10 * HOUR, Some(2000.0), false));
    assert!(d.switch.is_none());
    decide(
        &rules,
        DELAY,
        &mut st,
        &by(10 * HOUR + DELAY, Some(2000.0), false),
    );
    assert_eq!(st.loads[0].pending.map(|p| p.0), Some(true));
    // The load reports what it was told a second later.
    decide(
        &rules,
        DELAY,
        &mut st,
        &by(10 * HOUR + DELAY + SECOND, Some(2000.0), true),
    );
    assert!(st.loads[0].on);
    decide(
        &rules,
        DELAY,
        &mut st,
        &by(10 * HOUR + DELAY + 30 * MINUTE, Some(-200.0), true),
    );
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &by(10 * HOUR + 2 * DELAY + 30 * MINUTE, Some(-200.0), true),
    );
    assert_eq!(d.switch, Some((0, false, Reason::Off)));
    // It reports off a second later.
    decide(
        &rules,
        DELAY,
        &mut st,
        &by(10 * HOUR + 2 * DELAY + 30 * MINUTE + SECOND, Some(-200.0), false),
    );
    let ran = st.loads[0].today_ms;
    assert!((30 * MINUTE..32 * MINUTE).contains(&ran), "{ran}");
    // Clouds all afternoon: at 14:30 (16:00 less the 90 minutes it lacks)
    // it goes on from the grid.
    let d = decide(&rules, DELAY, &mut st, &by(14 * HOUR, Some(-300.0), false));
    assert!(d.switch.is_none());
    let latest = 16 * HOUR - (120 * MINUTE - st.loads[0].today_ms);
    assert_eq!(d.due, Some(latest));
    let d = decide(&rules, DELAY, &mut st, &by(latest, Some(-300.0), false));
    assert_eq!(d.switch, Some((0, true, Reason::Daily)));
    decide(&rules, DELAY, &mut st, &by(latest + SECOND, Some(-300.0), true));
    // The shortage never switches it off before its minutes are done.
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &by(latest + 30 * MINUTE, Some(-800.0), true),
    );
    assert!(d.switch.is_none() && d.reasons == vec![Reason::Daily]);
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &by(16 * HOUR + SECOND, Some(2000.0), true),
    );
    assert_eq!(
        d.reasons,
        vec![Reason::Surplus],
        "its minutes done, a load on the surplus again"
    );
    // ... which a shortage now switches off.
    decide(
        &rules,
        DELAY,
        &mut st,
        &by(16 * HOUR + 2 * SECOND, Some(-800.0), true),
    );
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &by(16 * HOUR + 2 * SECOND + DELAY, Some(-800.0), true),
    );
    assert_eq!(d.switch, Some((0, false, Reason::Off)));
}

/// A load switched by hand is held: the helper leaves it until it is back
/// in the state the helper gave it.
#[test]
fn a_load_switched_by_hand_is_left_alone() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    run(&rules, &mut st, (0, 2 * MINUTE), |_| Some(2000.0));
    assert!(st.loads[0].on);
    // A person turns it off: held, never on again for the surplus.
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(3 * MINUTE, Some(2000.0), &[Some(false)]),
    );
    assert_eq!(d.reasons, vec![Reason::Held]);
    for k in 1..60 {
        let d = decide(
            &rules,
            DELAY,
            &mut st,
            &at(3 * MINUTE + k * 10 * SECOND, Some(2000.0), &[Some(false)]),
        );
        assert!(d.switch.is_none());
    }
    // Back to what the helper gave it: the helper's again.
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(20 * MINUTE, Some(2000.0), &[Some(true)]),
    );
    assert_eq!(d.reasons, vec![Reason::Surplus]);
    // A new day lets go of any hold.
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(21 * MINUTE, Some(2000.0), &[Some(false)]),
    );
    assert_eq!(d.reasons, vec![Reason::Held]);
    let mut next = at(DAY + MINUTE, Some(-100.0), &[Some(false)]);
    next.day = 1;
    let d = decide(&rules, DELAY, &mut st, &next);
    assert_eq!(d.reasons, vec![Reason::Off]);
}

/// Stale grid figures: nothing goes on, a load on goes off once it ran its
/// `min_on`, every load says `stale`; a battery part stale is the same.
#[test]
fn a_stale_grid_part_stops_it() {
    let rules = [rule(1500.0), rule(500.0)];
    let mut st = State::default();
    run(&rules, &mut st, (0, 3 * MINUTE), |_| Some(2500.0));
    assert!(st.loads[0].on && st.loads[1].on);
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(4 * MINUTE, None, &[Some(true), Some(true)]),
    );
    assert_eq!(d.switch, None, "not before min_on");
    assert_eq!(d.reasons, vec![Reason::Stale, Reason::Stale]);
    let off = run(&rules, &mut st, (4 * MINUTE, 30 * MINUTE), |_| None);
    assert_eq!(
        off.iter().map(|x| (x.1, x.2, x.3)).collect::<Vec<_>>(),
        vec![(1, false, Reason::Stale), (0, false, Reason::Stale)]
    );
    let snap = Snapshot {
        grid: Some(Node {
            w: -2000.0,
            stale: true,
        }),
        ..Snapshot::default()
    };
    assert_eq!(surplus_of(&snap, 0.0, 100.0), None);
    let snap = Snapshot {
        grid: Some(Node {
            w: -2000.0,
            stale: false,
        }),
        battery: Some(Node {
            w: -300.0,
            stale: true,
        }),
        ..Snapshot::default()
    };
    assert_eq!(surplus_of(&snap, 0.0, 100.0), None);
    assert_eq!(surplus_of(&Snapshot::default(), 0.0, 100.0), None, "no grid part");
}

/// A restart keeps each load's minutes today: the state as `home.db` keeps
/// it goes on counting.
#[test]
fn a_restart_keeps_todays_minutes() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    run(&rules, &mut st, (0, 40 * MINUTE), |_| Some(2000.0));
    let before = st.loads[0].today_ms;
    assert!(before > 30 * MINUTE);
    let text = serde_json::to_string(&st).unwrap();
    let mut back: State = serde_json::from_str(&text).unwrap();
    decide(
        &rules,
        DELAY,
        &mut back,
        &at(50 * MINUTE, Some(2000.0), &[Some(true)]),
    );
    assert_eq!(back.loads[0].today_ms, before + 10 * MINUTE + 10 * SECOND);
}

/// However large the surplus, one switch a step, the next a delay later.
#[test]
fn one_switch_a_step() {
    let rules = [rule(100.0), rule(100.0), rule(100.0)];
    let mut st = State::default();
    let on = run(&rules, &mut st, (0, 10 * MINUTE), |_| Some(10_000.0));
    assert_eq!(on.len(), 3);
    for p in on.windows(2) {
        assert!(p[1].0 - p[0].0 >= DELAY, "{on:?}");
    }
}

/// Through the API: a surplus manager over a plug that takes `onoff`, every
/// default written, its parts a `load_<n>` per load; a second in the home
/// is `limit_reached`; a part without `onoff` is `invalid`.
#[tokio::test]
async fn a_surplus_manager_through_the_api() {
    use axum::http::StatusCode;
    use homesm_protocol::{Availability, Identifier, Part, PartCapability};
    use serde_json::json;

    use crate::api::tests::{As, call, home, person, session};
    use crate::model::Rights;

    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let dev = |id: &str, caps: Vec<PartCapability>| {
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .kind("plug")
        .model("Test")
    };
    c.module_devices(
        "zigbee",
        vec![
            dev("heater", vec![PartCapability::new("onoff")]),
            dev("meter", vec![PartCapability::new("energy_meter")]),
        ],
        true,
    );
    let id = |m: &str| {
        lock(&c.model)
            .device_id_for("zigbee", m)
            .cloned()
            .unwrap_or_default()
    };
    let (heater, meter) = (id("heater"), id("meter"));
    let add = async |load: &str| {
        let body = json!({ "name": "Surplus", "type": "surplus",
            "loads": [{ "device": load, "part": "main", "watts": 1500, "daily": { "minutes": 120, "by": "16:00" } }] });
        call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/devices/helpers",
            Some(body),
            &[],
        )
        .await
    };
    let r = add(&meter).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = add(&heater).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let helper = r.json["id"].as_str().unwrap_or_default().to_owned();
    let s = lock(&c.helpers).settings.get(&helper).cloned().unwrap();
    assert_eq!(
        (s.margin, s.delay, s.battery_min),
        (Some(100.0), Some(60), Some(0.0))
    );
    assert_eq!(s.loads.unwrap()[0].min_on.as_deref(), Some("PT10M"));
    assert!(lock(&c.model).devices[&helper].part("load_1").is_some());
    let r = add(&heater).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json);
    // Its parts take no commands.
    let r = crate::helpers::command(
        c,
        &crate::commands::Who::system(),
        &helper,
        "load_1",
        "onoff",
        "turn_on",
        std::collections::BTreeMap::new(),
        homesm_base::Cause::new(homesm_base::CauseBy::System, "test"),
    );
    assert!(r.is_err_and(|e| e.code == "invalid"));
}

// ------------------------------------------------------------------ after the review

/// A load handed back after a hold is the helper's as it is: on, a load on
/// the surplus that a shortage switches off; at midnight a held load that
/// is on is handed back so too.
#[test]
fn a_load_handed_back_on_can_be_switched_off() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    run(&rules, &mut st, (0, 2 * MINUTE), |_| Some(2000.0));
    decide(
        &rules,
        DELAY,
        &mut st,
        &at(3 * MINUTE, Some(-500.0), &[Some(false)]),
    );
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(4 * MINUTE, Some(-500.0), &[Some(true)]),
    );
    assert_eq!(d.reasons, vec![Reason::Surplus]);
    let off = run(&rules, &mut st, (4 * MINUTE, 30 * MINUTE), |_| Some(-500.0));
    assert_eq!(
        off.iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(),
        vec![(0, false)],
        "{off:?}"
    );
    let mut st = State::default();
    decide(&rules, DELAY, &mut st, &at(HOUR, Some(-500.0), &[Some(true)]));
    assert!(st.loads[0].held, "on when it was added: the person's");
    let mut next = at(DAY + MINUTE, Some(-500.0), &[Some(true)]);
    next.day = 1;
    next.midnight = DAY;
    next.next_midnight = 2 * DAY;
    // The helper's again: the shortage since the evening switches it off.
    let d = decide(&rules, DELAY, &mut st, &next);
    assert!(!st.loads[0].held);
    assert_eq!(d.switch, Some((0, false, Reason::Off)));
}

/// The helper's own switch is never a hold: a report of the old state
/// right after it is waited out, and a switch never reported failed, with
/// no hold.
#[test]
fn the_helpers_own_switch_is_never_a_hold() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    decide(&rules, DELAY, &mut st, &at(0, Some(2000.0), &[Some(false)]));
    let d = decide(&rules, DELAY, &mut st, &at(DELAY, Some(2000.0), &[Some(false)]));
    assert_eq!(d.switch, Some((0, true, Reason::Surplus)));
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(DELAY + 5 * SECOND, Some(2000.0), &[Some(false)]),
    );
    assert_eq!(d.reasons, vec![Reason::Surplus], "waiting for its report");
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(DELAY + CONFIRM_MS, Some(2000.0), &[Some(false)]),
    );
    assert!(
        !st.loads[0].held && st.loads[0].pending.is_none(),
        "{:?}",
        st.loads[0]
    );
    assert_eq!(d.reasons, vec![Reason::Off]);
}

/// A daily run ends with its day: at midnight `daily` is cleared and the
/// new day's minutes start afresh.
#[test]
fn a_daily_run_ends_at_midnight() {
    let rules = [Rule {
        daily: Some((120 * MINUTE, 24 * 60)),
        ..rule(1500.0)
    }];
    let mut st = State::default();
    let late = 23 * HOUR;
    let m = |t: i64, day: i64, r: bool| Moment {
        day,
        midnight: day * DAY,
        next_midnight: (day + 1) * DAY,
        by: vec![Some((day + 1) * DAY)],
        ..at(t, Some(-200.0), &[Some(r)])
    };
    let d = decide(&rules, DELAY, &mut st, &m(late, 0, false));
    assert_eq!(d.switch, Some((0, true, Reason::Daily)));
    decide(&rules, DELAY, &mut st, &m(late + 2 * SECOND, 0, true));
    let d = decide(&rules, DELAY, &mut st, &m(DAY + MINUTE, 1, true));
    assert!(
        !st.loads[0].daily && st.loads[0].today_ms == MINUTE,
        "{:?}",
        st.loads[0]
    );
    // A load on the surplus again, which the night's shortage switches off.
    assert_eq!(d.switch, Some((0, false, Reason::Off)));
}

/// The helper wakes when a grid or battery part it reads turns stale.
#[test]
fn it_wakes_when_a_role_part_turns_stale() {
    let part = |role: live::Role, at: i64| live::PartNow {
        device: "d".into(),
        part: "main".into(),
        role: Some(role),
        asked: None,
        top: true,
        w: Some(0.0),
        estimated: false,
        stale: false,
        at: Some(at),
    };
    let parts = [
        part(live::Role::Grid, 10 * SECOND),
        part(live::Role::Battery, 5 * SECOND),
        part(live::Role::Solar, 0),
    ];
    assert_eq!(stale_due(&parts, 20 * SECOND), Some(65 * SECOND));
}

/// A change of settings keeps every load that stays, whatever its place; a
/// new one starts afresh.
#[test]
fn a_change_keeps_each_loads_state_by_device_and_part() {
    let load = |d: &str| Load {
        device: d.into(),
        part: "main".into(),
        watts: 1000.0,
        min_on: None,
        min_off: None,
        daily: None,
    };
    let ls = |d: &str, ms: i64| LoadState {
        device: d.into(),
        part: "main".into(),
        today_ms: ms,
        ..LoadState::default()
    };
    let old = State {
        loads: vec![ls("d_a", 7), ls("d_b", 9)],
        ..State::default()
    };
    let s = Settings {
        kind: KIND.into(),
        loads: Some(vec![load("d_new"), load("d_b"), load("d_a")]),
        ..Settings::default()
    };
    let k = kept_for(&old, &s);
    assert!(k.loads[0].fresh);
    assert_eq!((k.loads[1].today_ms, k.loads[2].today_ms), (9, 7));
}

/// A load already on when it is added is the person's until it is off.
#[test]
fn a_load_on_when_added_is_held_until_off() {
    let rules = [rule(1500.0)];
    let mut st = State::default();
    let d = decide(&rules, DELAY, &mut st, &at(0, Some(-500.0), &[Some(true)]));
    assert_eq!(d.reasons, vec![Reason::Held]);
    assert!(run(&rules, &mut st, (0, 30 * MINUTE), |_| Some(-500.0)).is_empty());
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &at(31 * MINUTE, Some(-500.0), &[Some(false)]),
    );
    assert_eq!(d.reasons, vec![Reason::Off]);
}

/// A second switch on waits for a grid reading newer than the last switch;
/// a battery with no level counts its charge only when the minimum is 0.
#[test]
fn a_second_switch_waits_for_a_new_grid_reading() {
    let rules = [rule(500.0), rule(500.0)];
    let mut st = State::default();
    let m = |t: i64, grid: i64, r: [bool; 2]| Moment {
        grid_at: Some(grid),
        ..at(t, Some(5000.0), &[Some(r[0]), Some(r[1])])
    };
    decide(&rules, DELAY, &mut st, &m(0, 0, [false, false]));
    let d = decide(&rules, DELAY, &mut st, &m(DELAY, DELAY - 1, [false, false]));
    assert_eq!(d.switch, Some((0, true, Reason::Surplus)));
    let d = decide(&rules, DELAY, &mut st, &m(3 * DELAY, DELAY - 1, [true, false]));
    assert!(d.switch.is_none(), "no grid reading since the switch");
    let d = decide(
        &rules,
        DELAY,
        &mut st,
        &m(3 * DELAY + SECOND, 3 * DELAY, [true, false]),
    );
    assert_eq!(d.switch, Some((1, true, Reason::Surplus)));
    let snap = |min: f64| {
        surplus_of(
            &Snapshot {
                grid: Some(Node { w: 0.0, stale: false }),
                battery: Some(Node {
                    w: -400.0,
                    stale: false,
                }),
                ..Snapshot::default()
            },
            min,
            0.0,
        )
    };
    assert_eq!((snap(0.0), snap(20.0)), (Some(400.0), Some(0.0)));
}
