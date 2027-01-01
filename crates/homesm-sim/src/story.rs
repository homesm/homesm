//! Tests of the demo story's home file, `demo/home.yaml`: it reads, every
//! device in it builds, and what its other files count on holds.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use homesm_base::time::parse_rfc3339;
use homesm_base::{Cause, CauseBy, Data};
use homesm_house::What;
use homesm_protocol::CommandParams;
use serde_json::json;

use crate::clock;
use crate::home::{self, HomeFile};
use crate::sim::{Behaviour, Sim};

fn file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/home.yaml")
}

fn story() -> HomeFile {
    home::load(&file()).unwrap().unwrap()
}

/// A module's data folder with the story's home file in it.
fn folder() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-sim-story-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(file(), dir.join(crate::sim::HOME_FILE)).unwrap();
    dir
}

/// The core numbers a second device of a name in one home, and every device
/// first appears in the first home: each label stands once in the file.
#[test]
fn every_device_has_a_label_of_its_own() {
    let mut seen = HashSet::new();
    for d in story().devices {
        assert!(!d.id.is_empty());
        let label = d.label.unwrap_or_else(|| panic!("{} has no label", d.id));
        assert!(seen.insert(label.to_lowercase()), "{label} is used twice");
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn every_device_of_the_story_starts() {
    let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
    let dir = folder();
    let mut s = Sim::new(&dir, notifier);
    let n = s.home.devices.len();
    s.start().await;
    assert_eq!(s.broken, None);
    assert_eq!(s.devices.len(), n);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The core calls a new device by its `suggested_name`, else by the first of
/// its parts' labels (module protocol, "A new device's name").
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn every_device_joins_under_its_label() {
    let dir = folder();
    let s = begun(&dir, "2026-12-30T10:00:00+00:00").await;
    let mut wrong = Vec::new();
    for d in s.devices.values() {
        let of = &d.device;
        let name = of
            .suggested_name
            .as_ref()
            .or_else(|| of.parts.iter().find_map(|p| p.label.as_ref()));
        if name != d.spec.label.as_ref() {
            wrong.push((d.id.clone(), name.cloned()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    // One without a label is called by its model, never "Now".
    let mut plain = d_of(&s, "weather").spec.clone();
    plain.label = None;
    assert_eq!(crate::types::own_name(&plain), Some(plain.ty.model()));
    let _ = std::fs::remove_dir_all(&dir);
}

fn d_of<'a>(s: &'a Sim, id: &str) -> &'a crate::sim::SimDevice {
    &s.devices[&s.by_id[id]]
}

fn ms(rfc3339: &str) -> i64 {
    parse_rfc3339(rfc3339).unwrap()
}

/// The story's home begun at `at`, which is the real time then.
async fn begun(dir: &Path, at: &str) -> Sim {
    clock::start_at(at);
    let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
    let mut s = Sim::new(dir, notifier);
    s.start().await;
    assert_eq!(s.broken, None);
    s
}

fn data(s: &Sim, id: &str, key: &str) -> Data {
    let (c, v) = key.split_once('.').unwrap();
    let d = &s.devices[&s.by_id[id]];
    let i = d.idx(c, v).unwrap_or_else(|| panic!("{id} has no {key}"));
    d.values[i].data.clone()
}

fn num(s: &Sim, id: &str, key: &str) -> f64 {
    data(s, id, key)
        .as_f64()
        .unwrap_or_else(|| panic!("{id} {key} is no number"))
}

fn is(s: &Sim, id: &str, key: &str, word: &str) -> bool {
    data(s, id, key).as_str() == Some(word)
}

fn on(s: &Sim, id: &str) -> bool {
    data(s, id, "onoff.on") == Data::Bool(true)
}

/// Lets the time pass, the timers running as they are due.
async fn pass(s: &mut Sim, seconds: u64) {
    let mut left = seconds;
    while left > 0 {
        let step = left.min(2);
        tokio::time::advance(Duration::from_secs(step)).await;
        s.fire();
        left -= step;
    }
}

fn command(s: &mut Sim, by: CauseBy, id: &str, what: &str, args: serde_json::Value) {
    let (c, cmd) = what.split_once('.').unwrap();
    let op = format!("op_{}", homesm_base::ids::random(6));
    s.command(
        CommandParams::new(op, id, "main", c, cmd)
            .args(serde_json::from_value(args).unwrap())
            .cause(Cause::new(by, "x_1")),
    )
    .unwrap();
}

/// What the household itself says, to hold the devices against.
fn model(s: &Sim) -> homesm_house::House {
    let made = s.home.house.as_ref().unwrap().made.as_deref().unwrap();
    homesm_house::House::new(homesm_house::Params::of(homesm_house::Kind::Family, ms(made)))
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_powers_of_a_moment_are_those_of_one_house_and_totals_go_on() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let house = model(&s);
    let mut before: Option<(i64, f64, f64)> = None;
    for at in ["06:42", "10:15", "12:30", "18:40", "23:59"] {
        let t = ms(&format!("2026-12-30T{at}:00+00:00"));
        s.set_clock(Some(t), &[]).await.unwrap();
        let now = house.at(t);
        let w = |id: &str| num(&s, id, "power_measurement.power");
        assert!(
            (w("grid_meter") - now.grid()).abs() < 13.5,
            "{at}: {}",
            w("grid_meter")
        );
        assert!((w("solar_inverter") + now.get(What::Solar)).abs() < 1.0, "{at}");
        assert!((w("heat_pump") - now.get(What::HeatPump)).abs() < 1.0, "{at}");
        assert!(
            (w("home_battery").abs() - now.battery().abs()).abs() < 1.0,
            "{at}"
        );
        // The meters count what the model counts, from where they stood.
        let (grid, sun) = (
            num(&s, "grid_meter", "energy_meter.imported"),
            num(&s, "solar_inverter", "energy_meter.exported"),
        );
        if let Some((t0, grid0, sun0)) = before {
            let used = house.total(What::GridIn, t) - house.total(What::GridIn, t0);
            assert!(
                (grid - grid0 - used).abs() < 1.01,
                "{at}: {} {used}",
                grid - grid0
            );
            let made = house.total(What::Solar, t) - house.total(What::Solar, t0);
            assert!((sun - sun0 - made).abs() < 1.01, "{at}: {} {made}", sun - sun0);
        }
        before = Some((t, grid, sun));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first start writes when the households began into the file, and every
/// later one counts from there.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_households_begin_once() {
    let dir = folder();
    let s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let count = num(&s, "grid_meter", "energy_meter.imported");
    drop(s);
    let file = home::load(&dir.join(crate::sim::HOME_FILE)).unwrap().unwrap();
    assert_eq!(
        file.house.unwrap().made.as_deref().map(ms),
        Some(ms("2026-12-30T04:00:00+00:00"))
    );
    let s = begun(&dir, "2026-12-30T10:00:00+00:00").await;
    assert_eq!(
        s.home.house.as_ref().unwrap().made.as_deref().map(ms),
        Some(ms("2026-12-30T04:00:00+00:00"))
    );
    let used = num(&s, "grid_meter", "energy_meter.imported") - count;
    let house = model(&s);
    let right = house.total(What::GridIn, ms("2026-12-30T10:00:00+00:00"))
        - house.total(What::GridIn, ms("2026-12-30T04:00:00+00:00"));
    // Both ends are told in whole watt-hours.
    assert!((used - right).abs() <= 1.0, "{used} {right}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Everything the clock leads, as it stands: no radar's walkers, no noise.
fn stands(s: &Sim) -> Vec<(String, Data)> {
    let mut out = Vec::new();
    for d in s.devices.values() {
        for v in &d.values {
            let led = matches!(
                v.behaviour,
                Behaviour::Held | Behaviour::Fed { .. } | Behaviour::Times { .. } | Behaviour::Ahead
            );
            if led && !matches!(v.capability, "target_position" | "occupancy") || v.capability == "location" {
                out.push((
                    format!("{} {} {}.{}", d.id, v.part, v.capability, v.value),
                    v.data.clone(),
                ));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn same(a: &[(String, Data)], b: &[(String, Data)]) {
    assert_eq!(a.len(), b.len());
    let differ: Vec<String> = a
        .iter()
        .zip(b)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| format!("{}: {:?} {:?}", a.0, a.1, b.1))
        .collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
}

/// The clock set through a day and given back leaves what a module shows
/// whose clock was never set, whatever was done to the devices meanwhile.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_jump_and_back_leaves_what_a_module_without_one_shows() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;

    s.set_clock(Some(ms("2026-12-28T10:15:00+00:00")), &[])
        .await
        .unwrap();
    command(
        &mut s,
        CauseBy::Person,
        "living_shutter",
        "window_covering.set_position",
        json!({"position": 30}),
    );
    command(&mut s, CauseBy::Rule, "guest_lamp", "onoff.turn_on", json!({}));
    command(
        &mut s,
        CauseBy::Person,
        "ev_charger",
        "ev_charger.start",
        json!({}),
    );
    pass(&mut s, 4).await;
    s.set_clock(Some(ms("2026-12-28T17:20:00+00:00")), &[])
        .await
        .unwrap();
    command(
        &mut s,
        CauseBy::Person,
        "bedroom_radiator",
        "thermostat.set_setpoint",
        json!({"setpoint": 23}),
    );
    s.set_clock(Some(ms("2026-12-29T21:30:00+00:00")), &[])
        .await
        .unwrap();
    s.set_clock(None, &[]).await.unwrap();
    // Another module of the same home, with nothing kept but its beginning.
    let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
    let mut plain = Sim::new(&dir, notifier);
    plain.start().await;
    same(&stands(&s), &stands(&plain));
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the timers make of a morning is what a jump to its end shows.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_jump_shows_what_the_time_would_have_made() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-28T06:20:00+00:00").await;
    pass(&mut s, 95 * 60).await;
    let lived = stands(&s);
    let end = clock::now_ms();
    drop(s);
    let mut s = begun(&dir, "2026-12-28T06:20:00+00:00").await;
    s.set_clock(Some(end), &[]).await.unwrap();
    same(&lived, &stands(&s));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_clock_goes_forward_only_and_leaves_nothing_on_its_way() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let at = ms("2026-12-29T09:15:00+00:00");
    s.set_clock(Some(at), &[]).await.unwrap();
    assert_eq!(clock::now_ms(), at);
    // An empty house: nobody seen, the door locked, the alarm armed, the
    // robot on its round.
    assert_eq!(data(&s, "living_radar", "occupancy.occupied"), Data::Bool(false));
    assert_eq!(data(&s, "eva_phone", "presence.present"), Data::Bool(false));
    assert!(is(&s, "front_door_lock", "lock.state", "locked"));
    assert!(is(&s, "alarm", "alarm_panel.state", "armed_away"));
    assert!(is(&s, "robot_vacuum", "vacuum.state", "cleaning"));
    // It runs on from there.
    pass(&mut s, 60).await;
    assert_eq!(clock::now_ms(), at + 60_000);
    assert!(
        s.set_clock(Some(at - 1), &[])
            .await
            .unwrap_err()
            .contains("forward")
    );
    assert_eq!(clock::now_ms(), at + 60_000, "a refused time changes nothing");

    // A blind on its way, and a command not answered yet.
    command(
        &mut s,
        CauseBy::Person,
        "skylight_blind",
        "window_covering.set_position",
        json!({"position": 40}),
    );
    pass(&mut s, 2).await;
    command(&mut s, CauseBy::Person, "guest_lamp", "onoff.turn_on", json!({}));
    s.set_clock(Some(at + 120_000), &[]).await.unwrap();
    assert!(is(&s, "skylight_blind", "window_covering.moving", "stopped"));
    assert_eq!(num(&s, "skylight_blind", "window_covering.position"), 100.0);
    assert!(!on(&s, "guest_lamp"));
    let before = stands(&s);
    pass(&mut s, 4).await;
    assert_eq!(data(&s, "guest_lamp", "onoff.on"), Data::Bool(false));
    assert_eq!(before.len(), stands(&s).len());

    // After it was given back it may be set to any time again.
    s.set_clock(None, &[]).await.unwrap();
    s.set_clock(Some(at), &[]).await.unwrap();
    s.set_clock(None, &[]).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the home made a while before the clock's moment stays: a lamp a rule
/// lit is lit and draws its power, until its time is over or its plan says
/// something else.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn what_the_home_made_before_the_moment_stays() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let keep = |device: &str, value: &str, to: Data, minutes: i64| {
        let (capability, value) = value.split_once('.').unwrap();
        crate::sim::Keep {
            device: device.into(),
            capability: capability.into(),
            value: value.into(),
            to,
            for_ms: minutes * 60_000,
        }
    };
    let at = ms("2026-12-29T14:30:00+00:00");
    s.set_clock(Some(at), &[]).await.unwrap();
    assert!(!on(&s, "living_strip") && !on(&s, "hall_lamp"));
    assert!(!is(&s, "living_speaker", "media_playback.state", "playing"));
    let kept = [
        keep("living_strip", "onoff.on", Data::Bool(true), 40),
        keep("hall_lamp", "onoff.on", Data::Bool(true), 6 * 60),
        keep(
            "living_speaker",
            "media_playback.state",
            Data::Text("playing".into()),
            40,
        ),
        // What a device does not have is left out.
        keep("hall_lamp", "lock.state", Data::Text("locked".into()), 40),
        keep("nobody", "onoff.on", Data::Bool(true), 40),
    ];
    s.set_clock(Some(at + 60_000), &kept).await.unwrap();
    assert!(on(&s, "living_strip") && on(&s, "hall_lamp"));
    assert!(is(&s, "living_speaker", "media_playback.state", "playing"));
    pass(&mut s, 30 * 60).await;
    assert!(on(&s, "living_strip"));
    pass(&mut s, 15 * 60).await;
    assert!(!on(&s, "living_strip"), "its time is over");
    assert!(!is(&s, "living_speaker", "media_playback.state", "playing"));
    assert!(on(&s, "hall_lamp"));
    // Good night, and the night after it: nothing of the day before is left.
    pass(&mut s, 11 * 3600).await;
    assert!(!on(&s, "hall_lamp"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// In the warm months nothing heats a room, and the rooms are as warm as
/// they are then; in winter they are what they are heated to.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn nothing_heats_in_summer() {
    let dir = folder();
    let mut s = begun(&dir, "2027-07-14T18:30:00+01:00").await;
    let heaters = [
        "living_thermostat",
        "bedroom_radiator",
        "kids_radiator",
        "gm_radiator",
        "heat_pump",
        "cb_heater",
        "cb_radiator",
    ];
    // The cabin is empty, and as warm as the day.
    let sensors = ["living_climate", "kids_climate"];
    let rooms: Vec<&str> = heaters[..5].iter().chain(&sensors).copied().collect();
    let heats = |s: &Sim, id: &str| is(s, id, "thermostat.action", "heating");
    let warm = |s: &Sim, id: &str| num(s, id, "temperature_measurement.temperature");
    let from = clock::now_ms();
    for hours in 0..30 {
        s.set_clock(Some(from + hours * 3_600_000), &[]).await.unwrap();
        pass(&mut s, 600).await;
        for id in heaters {
            assert!(!heats(&s, id), "{id}, {hours} h on");
        }
        for id in &heaters[..4] {
            assert!(is(&s, id, "thermostat.mode", "off"), "{id}, {hours} h on");
        }
        for id in &rooms {
            let t = warm(&s, id);
            assert!((19.5..27.0).contains(&t), "{id}: {t}, {hours} h on");
        }
    }
    drop(s);
    let mut s = begun(&dir, "2027-07-14T18:30:00+01:00").await;
    s.set_clock(Some(ms("2027-01-12T18:30:00+00:00")), &[])
        .await
        .unwrap();
    let t = warm(&s, "living_thermostat");
    assert!((20.5..22.0).contains(&t), "{t}");
    // Its thermostats are on again: they were off for the summer.
    assert!(is(&s, "living_thermostat", "thermostat.mode", "heat"));
    assert!(warm(&s, "bedroom_radiator") < 20.0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The making of a demo waits for hundreds of answers: they come at once
/// while its clock is set, and take their time again when it is given back.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_device_answers_at_once_only_while_the_clock_is_set() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T10:15:00+00:00").await;
    let lit = |s: &mut Sim| {
        command(s, CauseBy::Person, "guest_lamp", "onoff.turn_on", json!({}));
        s.fire();
        on(s, "guest_lamp")
    };
    let looked_up = |s: &mut Sim| {
        let op = format!("op_{}", homesm_base::ids::random(6));
        s.firmware_check(homesm_protocol::FirmwareCheckParams::new(op))
            .unwrap();
        s.fire();
        s.fw_checks.is_empty()
    };
    s.set_clock(Some(ms("2026-12-30T10:20:00+00:00")), &[])
        .await
        .unwrap();
    assert!(!on(&s, "guest_lamp"));
    assert!(lit(&mut s), "at once while the clock is set");
    assert!(looked_up(&mut s), "and its look for a new version too");
    s.set_clock(None, &[]).await.unwrap();
    command(&mut s, CauseBy::Person, "guest_lamp", "onoff.turn_off", json!({}));
    pass(&mut s, 2).await;
    assert!(!on(&s, "guest_lamp"));
    assert!(!lit(&mut s), "a device takes its time");
    assert!(!looked_up(&mut s), "and for the look too");
    pass(&mut s, 2).await;
    assert!(on(&s, "guest_lamp"));
    assert!(s.fw_checks.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_command_shows_for_a_while_then_the_household_leads_again() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T10:15:00+00:00").await;
    let house = model(&s);
    let grid = |s: &Sim| num(s, "grid_meter", "power_measurement.power");
    let free = |t: i64| house.at(t).grid();

    // The kettle: on at once, its power on the home's meter, and off by
    // itself once the water boils.
    assert!(!on(&s, "kitchen_kettle"));
    command(
        &mut s,
        CauseBy::Person,
        "kitchen_kettle",
        "onoff.turn_on",
        json!({}),
    );
    pass(&mut s, 2).await;
    assert!(on(&s, "kitchen_kettle"));
    let w = num(&s, "kitchen_kettle", "power_measurement.power");
    assert!(w > 1_900.0, "{w}");
    assert!(grid(&s) - free(clock::now_ms()) > 1_900.0, "{}", grid(&s));
    pass(&mut s, 200).await;
    assert!(!on(&s, "kitchen_kettle"), "the water boils after three minutes");
    assert!((grid(&s) - free(clock::now_ms())).abs() < 60.0);

    // The freezer's socket switched off by a visitor: four minutes.
    command(
        &mut s,
        CauseBy::Person,
        "zigbee_socket",
        "onoff.turn_off",
        json!({}),
    );
    pass(&mut s, 200).await;
    assert!(!on(&s, "zigbee_socket"));
    assert_eq!(num(&s, "zigbee_socket", "power_measurement.power"), 0.0);
    pass(&mut s, 60).await;
    assert!(on(&s, "zigbee_socket"), "the household has it on again");

    // A lamp with a plan of its own: a person's change for four minutes, a
    // rule's until the plan says something new.
    assert!(!on(&s, "living_ceiling"));
    command(
        &mut s,
        CauseBy::Person,
        "living_ceiling",
        "onoff.turn_on",
        json!({}),
    );
    command(&mut s, CauseBy::Rule, "kitchen_lamp", "onoff.turn_on", json!({}));
    pass(&mut s, 200).await;
    assert!(on(&s, "living_ceiling") && on(&s, "kitchen_lamp"));
    pass(&mut s, 60).await;
    assert!(!on(&s, "living_ceiling"));
    assert!(on(&s, "kitchen_lamp"));
    // The plan is looked at every ten minutes, and says nothing new.
    pass(&mut s, 700).await;
    assert!(on(&s, "kitchen_lamp"));
    // What a person makes of it after the rule ends as a person's does.
    command(
        &mut s,
        CauseBy::Person,
        "kitchen_lamp",
        "onoff.turn_off",
        json!({}),
    );
    pass(&mut s, 2).await;
    command(
        &mut s,
        CauseBy::Person,
        "kitchen_lamp",
        "onoff.turn_on",
        json!({}),
    );
    pass(&mut s, 200).await;
    assert!(on(&s, "kitchen_lamp"));
    pass(&mut s, 60).await;
    assert!(!on(&s, "kitchen_lamp"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A machine runs its program by itself, with its phases, and ends.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_machine_runs_its_program_and_ends() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T11:00:00+00:00").await;
    let state = |s: &Sim| {
        data(s, "washer", "operational_state.state")
            .as_str()
            .map(str::to_owned)
    };
    let mut phases: Vec<String> = Vec::new();
    let (mut progress, mut ended) = (0.0, false);
    for _ in 0..300 {
        pass(&mut s, 60).await;
        if state(&s).as_deref() == Some("running") {
            let p = num(&s, "washer", "operational_state.progress");
            assert!(p >= progress, "{p} after {progress}");
            progress = p;
            assert!(is(&s, "washer", "operational_state.program", "Eco 40-60"));
            let phase = data(&s, "washer", "operational_state.phase")
                .as_str()
                .unwrap()
                .to_owned();
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
        } else if progress > 0.0 {
            ended = true;
            break;
        }
    }
    assert!(ended && progress > 95.0, "{progress}");
    assert_eq!(phases, ["Washing", "Rinsing", "Spinning"]);
    assert!(
        is(&s, "washer", "operational_state.state", "finished"),
        "{:?}",
        state(&s)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The kettle's plug breaks and another takes its place: the household
/// counts that one as its kettle, and the file has it alone.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_plug_that_takes_the_kettles_place_is_the_kettle() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-29T04:00:00+00:00").await;
    s.act(
        crate::sim::Action::Replacement {
            dev: "kitchen_kettle".into(),
            ty: None,
        },
        None,
    )
    .await
    .unwrap();
    s.replaced("kitchen_kettle", "kitchen_kettle_new").unwrap();
    s.remove("kitchen_kettle").unwrap();
    let house = model(&s);
    let from = ms("2026-12-30T04:00:00+00:00");
    let boils = (0..24 * 60)
        .map(|m| from + m * 60_000)
        .find(|t| house.at(*t).get(What::Kettle) > 500.0)
        .unwrap();
    s.set_clock(Some(boils), &[]).await.unwrap();
    assert!(on(&s, "kitchen_kettle_new"));
    assert!(num(&s, "kitchen_kettle_new", "power_measurement.power") > 1_500.0);
    let count = num(&s, "kitchen_kettle_new", "energy_meter.imported");
    s.set_clock(Some(boils + 10 * 60_000), &[]).await.unwrap();
    assert!(!on(&s, "kitchen_kettle_new"));
    assert!(num(&s, "kitchen_kettle_new", "energy_meter.imported") > count + 20.0);
    s.set_clock(None, &[]).await.unwrap();
    let file = home::load(&dir.join(crate::sim::HOME_FILE)).unwrap().unwrap();
    let roles = &file.house.unwrap().homes["family"].roles;
    assert_eq!(
        roles.get("kitchen_kettle_new").map(String::as_str),
        Some("kettle")
    );
    assert_eq!(roles.get("kitchen_kettle"), None);
    assert!(!file.devices.iter().any(|d| d.id == "kitchen_kettle"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Who drives the car is where the car is, and nobody jumps across town.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn people_and_the_car_move_as_the_day_has_them() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-29T06:50:00+00:00").await;
    let at = |s: &Sim, id: &str| (num(s, id, "location.latitude"), num(s, id, "location.longitude"));
    let home = at(&s, "mark_phone");
    let mut last = home;
    let (mut away, mut drove) = (false, false);
    for _ in 0..90 {
        pass(&mut s, 60).await;
        let here = at(&s, "mark_phone");
        let step = crate::plan::metres(last, here);
        assert!(step < 1_200.0, "{step} m in a minute");
        assert!(
            crate::plan::metres(here, at(&s, "car_tracker")) < 40.0,
            "the car is with him"
        );
        drove |= step > 100.0;
        away = data(&s, "mark_phone", "presence.present") == Data::Bool(false);
        last = here;
    }
    assert!(drove && away);
    assert!(crate::plan::metres(home, last) > 1_500.0);
    assert!(
        is(&s, "ev_charger", "ev_charger.state", "available"),
        "its car is away"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every picture the file names is among the demo's, and one can be read.
#[test]
fn every_picture_the_cameras_name_is_there() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/pictures");
    let mut n = 0;
    for d in story().devices {
        for file in d
            .pictures
            .iter()
            .chain(d.occasions.values())
            .flat_map(home::Pictures::files)
        {
            crate::stills::read(&folder, file).unwrap();
            n += 1;
        }
    }
    assert_eq!(n, 21);
}

/// By the sun and the season; for an occasion while it lasts; the snow at
/// the lake; and Grandma at the door when she comes.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_camera_shows_the_light_the_season_and_the_occasion() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let sees = |s: &Sim, id: &str| {
        let d = &s.devices[&s.by_id[id]];
        s.view(d)
            .unwrap()
            .trim_start_matches("cameras/")
            .trim_end_matches(".jpg")
            .to_owned()
    };
    assert_eq!(sees(&s, "front_camera"), "front_winter_night");
    assert_eq!(sees(&s, "doorbell"), "doorbell_winter_night");
    s.set_clock(Some(ms("2026-12-30T11:20:00+00:00")), &[])
        .await
        .unwrap();
    assert_eq!(sees(&s, "front_camera"), "front_winter");
    assert_eq!(sees(&s, "garden_camera"), "garden_winter");
    assert_eq!(sees(&s, "cb_camera"), "lake_snow");

    let show = |name: &str| crate::sim::Action::Occasion {
        dev: "front_camera".into(),
        name: name.into(),
    };
    assert!(s.act(show("nothing"), None).await.is_err());
    s.act(show("front_parcel"), None).await.unwrap();
    assert_eq!(sees(&s, "front_camera"), "front_winter_parcel");
    pass(&mut s, 290).await;
    assert_eq!(sees(&s, "front_camera"), "front_winter_parcel");
    pass(&mut s, 12).await;
    assert_eq!(sees(&s, "front_camera"), "front_winter");

    // The Sunday she comes to dinner.
    let house = model(&s);
    let sunday = (1..15)
        .map(|d| house.plan(ms("2026-12-30T12:00:00+00:00") - d * 86_400_000))
        .find_map(|p| {
            p.visits
                .iter()
                .find(|v| v.who == homesm_house::Who::Vera)
                .map(|v| v.from)
        })
        .unwrap();
    s.set_clock(None, &[]).await.unwrap();
    s.set_clock(Some(sunday - 60_000), &[]).await.unwrap();
    assert_eq!(sees(&s, "doorbell"), "doorbell_grandma_winter_night");
    s.set_clock(Some(sunday + 300_000), &[]).await.unwrap();
    assert_eq!(sees(&s, "doorbell"), "doorbell_winter_night");
    s.set_clock(Some(ms("2026-12-30T11:20:00+00:00")), &[])
        .await
        .unwrap();
    let rings = crate::sim::Action::Occasion {
        dev: "doorbell".into(),
        name: "doorbell_grandma".into(),
    };
    s.act(rings, None).await.unwrap();
    assert_eq!(sees(&s, "doorbell"), "doorbell_grandma_winter");

    // Summer, by day and by night.
    s.set_clock(Some(ms("2027-06-15T11:00:00+01:00")), &[])
        .await
        .unwrap();
    assert_eq!(sees(&s, "front_camera"), "front");
    assert_eq!(sees(&s, "cb_camera"), "lake");
    s.act(show("front_parcel"), None).await.unwrap();
    assert_eq!(sees(&s, "front_camera"), "front_parcel");
    s.set_clock(Some(ms("2027-06-15T23:50:00+01:00")), &[])
        .await
        .unwrap();
    assert_eq!(
        sees(&s, "front_camera"),
        "front_night",
        "a parcel is gone at a jump"
    );
    s.set_clock(None, &[]).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every device says how it is connected, and a mesh looks like one: every
/// device on it is reached, routers hear each other, qualities differ.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn every_device_says_how_it_is_connected_and_the_mesh_holds_together() {
    use homesm_protocol::MapEnd;
    let dir = folder();
    let s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let nets = s.networks();
    for d in s.devices.values() {
        match &d.device.network {
            Some(n) => assert!(
                nets.iter().any(|x| x.id == *n && x.kind.is_some()),
                "{}: {n}",
                d.id
            ),
            None => assert_eq!(d.device.service, Some(true), "{}", d.id),
        }
        let radio = !matches!(d.spec.network.as_deref(), Some("lan" | "service"));
        assert_eq!(d.idx("signal", "quality").is_some(), radio, "{}", d.id);
    }
    let kinds: Vec<_> = nets.iter().map(|n| n.kind.as_deref().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "zigbee",
            "zigbee",
            "bluetooth",
            "zwave",
            "thread",
            "matter",
            "lan"
        ]
    );

    let links = s.links("zigbee").unwrap();
    let on: Vec<&String> = s
        .devices
        .values()
        .filter(|d| d.spec.network.as_deref() == Some("zigbee"))
        .map(|d| &d.id)
        .collect();
    // From the radio down, everything is reached.
    let mut reached = vec![MapEnd::Radio("smhub".into())];
    let mut i = 0;
    while let Some(at) = reached.get(i).cloned() {
        for l in links
            .iter()
            .filter(|l| l.from == at && l.relation.as_deref() == Some("child"))
        {
            assert!(!reached.contains(&l.to), "{:?} is the child of two", l.to);
            reached.push(l.to.clone());
        }
        i += 1;
    }
    assert_eq!(reached.len(), on.len() + 1);
    let siblings = links
        .iter()
        .filter(|l| l.relation.as_deref() == Some("sibling"))
        .count();
    assert!(siblings > 10, "{siblings}");
    let own = links.iter().filter(|l| l.from == reached[0]).count();
    assert!(own > 3 && own < on.len() / 2, "{own} of {}", on.len());
    let lqi: HashSet<_> = links.iter().filter_map(|l| l.lqi).collect();
    assert!(lqi.len() > 20 && lqi.iter().any(|q| *q < 110) && lqi.iter().any(|q| *q > 220));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The vacuum cleans the rooms it is told by name, for as long as they take,
/// and refuses a room its map does not have.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_vacuum_cleans_rooms_by_name() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T18:00:00+00:00").await;
    let ask = |rooms: &str| {
        CommandParams::new("op_r", "robot_vacuum", "main", "vacuum", "clean_rooms")
            .args(serde_json::from_value(json!({ "rooms": rooms })).unwrap())
    };
    assert!(s.command(ask("Kitchen, Attic")).is_err());
    assert!(s.command(ask(" , ")).is_err());
    assert!(is(&s, "robot_vacuum", "vacuum.state", "docked"));
    s.command(ask("Kitchen, Hall")).unwrap();
    // Two of its five rooms: 22 of its 55 minutes.
    pass(&mut s, 21 * 60).await;
    assert!(is(&s, "robot_vacuum", "vacuum.state", "cleaning"));
    pass(&mut s, 3 * 60).await;
    assert!(!is(&s, "robot_vacuum", "vacuum.state", "cleaning"));
    pass(&mut s, 5 * 60).await;
    assert!(is(&s, "robot_vacuum", "vacuum.state", "docked"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// It goes out by itself when nobody is in.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_vacuum_goes_out_when_the_home_is_empty() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-29T08:15:00+00:00").await;
    assert!(is(&s, "robot_vacuum", "vacuum.state", "docked"));
    pass(&mut s, 45 * 60).await;
    assert!(is(&s, "robot_vacuum", "vacuum.state", "cleaning"));
    pass(&mut s, 65 * 60).await;
    assert!(is(&s, "robot_vacuum", "vacuum.state", "docked"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A speaker that plays names the song, who plays it and the record, and
/// goes on to another; stopped, it names none.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_speaker_names_what_it_plays() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T10:00:00+00:00").await;
    let player = json!({});
    command(
        &mut s,
        CauseBy::Person,
        "cb_speaker",
        "media_playback.play",
        player.clone(),
    );
    pass(&mut s, 4).await;
    let songs = s.devices[&s.by_id["cb_speaker"]].spec.songs.clone().unwrap();
    let playing = |s: &Sim| {
        let of = |v: &str| {
            data(s, "cb_speaker", &format!("media_playback.{v}"))
                .as_str()
                .map(str::to_owned)
        };
        (of("title"), of("artist"), of("album"))
    };
    let first = playing(&s);
    assert!(
        songs
            .iter()
            .any(|x| first == (Some(x.title.clone()), x.artist.clone(), x.album.clone())),
        "{first:?}"
    );
    command(
        &mut s,
        CauseBy::Person,
        "cb_speaker",
        "media_playback.next",
        player.clone(),
    );
    pass(&mut s, 4).await;
    assert_ne!(playing(&s).0, first.0);
    command(
        &mut s,
        CauseBy::Person,
        "cb_speaker",
        "media_playback.stop",
        player,
    );
    pass(&mut s, 4).await;
    assert_eq!(playing(&s), (None, None, None));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The printer prints now and then in working hours, and is idle again.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_printer_prints_now_and_then() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T10:00:00+00:00").await;
    let mut printed = 0;
    for _ in 0..160 {
        pass(&mut s, 30).await;
        printed += i32::from(is(&s, "printer", "printer.state", "printing"));
    }
    assert!((4..=6).contains(&printed), "{printed}");
    assert!(is(&s, "printer", "printer.state", "idle"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The whole home tells fewer than ten readings a second in the evening,
/// when most of it is in use; its radars, which tell where people move, are
/// counted apart.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_whole_home_tells_fewer_than_ten_readings_a_second() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T18:00:00+00:00").await;
    crate::sim::TOLD.with_borrow_mut(|t| t.clear());
    pass(&mut s, 1800).await;
    let (mut all, mut radars) = (Vec::new(), 0);
    crate::sim::TOLD.with_borrow(|t| {
        for ((id, capability, value), n) in t {
            if id.ends_with("radar") {
                radars += n;
            } else {
                all.push((*n, id.clone(), *capability, *value));
            }
        }
    });
    all.sort_by(|a, b| b.cmp(a));
    let sum: u32 = all.iter().map(|x| x.0).sum();
    println!(
        "{:.2} a second, radars {:.2}",
        f64::from(sum) / 1800.0,
        f64::from(radars) / 1800.0
    );
    assert!(sum < 10 * 1800, "{sum} in half an hour: {:?}", &all[..10]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Such a load may have times of its own: a person's change of it stays as
/// long as of a lamp, then its plan leads again.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_load_with_times_goes_back_to_its_plan() {
    let dir = folder();
    let path = dir.join(crate::sim::HOME_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    let plain = "power_w: 300, standby_w: 0.3}";
    assert_eq!(text.matches(plain).count(), 1);
    let timed = "power_w: 300, standby_w: 0.3, values: {onoff.on: {times: [{at: '06:00', to: true}, {at: '22:00', to: false}]}}}";
    std::fs::write(&path, text.replace(plain, timed)).unwrap();
    let mut s = begun(&dir, "2026-12-30T10:15:00+00:00").await;
    let house = model(&s);
    let more = |s: &Sim| num(s, "grid_meter", "power_measurement.power") - house.at(clock::now_ms()).grid();
    pass(&mut s, 12).await;
    assert!(on(&s, "towel_heater") && more(&s) > 250.0);
    command(
        &mut s,
        CauseBy::Person,
        "towel_heater",
        "onoff.turn_off",
        json!({}),
    );
    pass(&mut s, 2).await;
    assert!(!on(&s, "towel_heater") && more(&s) < 50.0, "{}", more(&s));
    pass(&mut s, 200).await;
    assert!(!on(&s, "towel_heater"));
    pass(&mut s, 60).await;
    assert!(on(&s, "towel_heater"), "its plan has it on again");
    pass(&mut s, 12).await;
    assert!(more(&s) > 250.0, "{}", more(&s));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The question the rule Good morning asks, without the events of the day.
fn good_morning() -> (String, usize) {
    fn find(v: &serde_json::Value) -> Option<&serde_json::Value> {
        match v {
            serde_json::Value::Object(o) if o.get("do").is_some_and(|d| d == "ask_ai") => Some(v),
            serde_json::Value::Object(o) => o.values().find_map(find),
            serde_json::Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../demo/rules.json");
    let rules: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let ask = find(&rules).unwrap();
    let question = ask["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["text"].as_str())
        .collect();
    (question, ask["max_words"].as_u64().unwrap() as usize)
}

/// The note on the kitchen panel is one of the prepared texts, the next one
/// each morning, with the weather the card has, and as short as was asked.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_model_answers_good_morning_with_the_day_s_weather() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let (question, words) = good_morning();
    let texts = {
        let model = s.home.devices.iter().find(|d| d.id == "assistant").unwrap();
        let (n, group) = crate::replies::group(&model.replies, &question).unwrap();
        assert_eq!(n, 0, "the rule's question is for the first group");
        assert_eq!(model.replies.len(), 2);
        group.say.clone()
    };
    assert!(texts.len() >= 7);
    // What the calendar decides is not the model's to say.
    for no in [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Eva",
        "Mark",
        "Mia",
        "Leo",
        "Vera",
        "school",
        "birthday",
    ] {
        assert!(!texts.iter().any(|t| t.contains(no)), "{no}");
    }
    let longest = crate::ahead::Today {
        condition: "partly_cloudy",
        high: -10.0,
        low: -10.0,
    };
    for t in &texts {
        let n = crate::replies::fill(t, &longest).split_whitespace().count();
        assert!(n <= words, "{n} words: {t}");
    }
    let mut said = Vec::new();
    for day in 0..texts.len() as i64 {
        s.set_clock(Some(ms("2026-12-30T06:30:00+00:00") + day * 86_400_000), &[])
            .await
            .unwrap();
        command(
            &mut s,
            CauseBy::Rule,
            "assistant",
            "language_model.ask",
            json!({"prompt": question, "max_words": words}),
        );
        pass(&mut s, 2).await;
        let Data::Text(answer) = data(&s, "assistant", "language_model.answer") else {
            panic!("no answer");
        };
        assert!(!answer.contains(['{', '}']), "{answer}");
        let text = texts
            .iter()
            .find(|t| answer.starts_with(t.split('{').next().unwrap()))
            .unwrap();
        for (name, value) in [("{high}", "temperature_max"), ("{low}", "temperature_min")] {
            let Data::Number(n) = told(&s, "weather", "today", value) else {
                panic!("no {value}");
            };
            let minus = if n <= -0.5 { "\u{2212}" } else { "" };
            let shown = format!(" {minus}{:.0}\u{a0}°C", n.abs().round());
            assert!(
                !text.contains(name) || answer.contains(&shown),
                "{answer} without {shown}"
            );
        }
        said.push(answer);
    }
    let different: HashSet<_> = said
        .iter()
        .map(|a| a.chars().take(20).collect::<String>())
        .collect();
    assert_eq!(different.len(), texts.len(), "each had its turn: {said:#?}");

    // Anything else has the last group.
    command(
        &mut s,
        CauseBy::Rule,
        "assistant",
        "language_model.ask",
        json!({"prompt": "Who are you?"}),
    );
    pass(&mut s, 2).await;
    let answer = data(&s, "assistant", "language_model.answer");
    assert!(answer.as_str().unwrap().contains("demo home"), "{answer:?}");
    s.set_clock(None, &[]).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The energy page takes a power it did not hear for a minute as no longer
/// known: also the sun's at night, the car's when it is full and the
/// freezer's at rest are told again within that, and not all at once.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn what_the_energy_page_shows_is_told_again_within_a_minute() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T21:00:00+00:00").await;
    let told = || {
        crate::sim::TOLD.with_borrow(|t| {
            t.iter()
                .filter(|((_, _, value), _)| matches!(*value, "power" | "flow"))
                .map(|((id, capability, _), n)| ((id.clone(), *capability), *n))
                .collect::<std::collections::HashMap<_, _>>()
        })
    };
    let metered: Vec<(String, &str)> = s
        .devices
        .values()
        .flat_map(|d| {
            [
                ("power_measurement", "power"),
                ("ev_charger", "power"),
                ("water_meter", "flow"),
            ]
            .into_iter()
            .filter(|(c, v)| d.idx(c, v).is_some())
            .map(|(c, _)| (d.id.clone(), c))
        })
        .collect();
    for id in [
        "grid_meter",
        "solar_inverter",
        "home_battery",
        "heat_pump",
        "zigbee_socket",
        "towel_heater",
        "washer",
        "cb_meter",
        "st_desk_1",
    ] {
        let key = (id.to_owned(), "power_measurement");
        assert!(metered.contains(&key), "{id} has no power");
    }
    assert!(metered.contains(&("ev_charger".to_owned(), "ev_charger")));
    assert_eq!(num(&s, "solar_inverter", "power_measurement.power"), 0.0);

    let mut last: std::collections::HashMap<_, _> = metered.iter().map(|k| (k.clone(), 0)).collect();
    let (mut before, mut most) = (told(), 0);
    let mut suns = 0;
    for t in (2..=900).step_by(2) {
        pass(&mut s, 2).await;
        let now = told();
        let new: Vec<_> = metered.iter().filter(|k| now.get(*k) != before.get(*k)).collect();
        most = most.max(new.len());
        for k in new {
            suns += u32::from(k.0 == "solar_inverter");
            last.insert(k.clone(), t);
        }
        for (k, at) in &last {
            assert!(t - at <= 54, "{k:?} is silent since {} s", t - at);
        }
        before = now;
    }
    assert!(
        (17..=30).contains(&suns),
        "the sun was told {suns} times in 15 minutes"
    );
    assert!(
        most * 2 < metered.len(),
        "{most} of {} at the same time",
        metered.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// What is given the sun to spare: off by itself, and once it is on the
/// grid's meter has it until it is switched off again.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_load_of_its_own_is_on_the_grids_meter_while_it_is_on() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T10:15:00+00:00").await;
    let house = model(&s);
    let more = |s: &Sim| num(s, "grid_meter", "power_measurement.power") - house.at(clock::now_ms()).grid();
    let loads = [
        ("water_heater", 2_000.0),
        ("laundry_dehumidifier", 260.0),
        ("towel_heater", 300.0),
    ];
    let mut now = 0.0;
    for (id, w) in loads {
        assert!(!on(&s, id), "{id} is off by itself");
        command(&mut s, CauseBy::Rule, id, "onoff.turn_on", json!({}));
        pass(&mut s, 2).await;
        assert!(on(&s, id));
        now += w;
        assert!((more(&s) - now).abs() < 40.0, "{id}: {} and {now}", more(&s));
    }
    let heater = num(&s, "towel_heater", "power_measurement.power");
    assert!((heater - 300.0).abs() < 5.0, "{heater}");

    // Longer than a visitor's change of what the household leads.
    pass(&mut s, 900).await;
    assert!((more(&s) - now).abs() < 60.0, "{} and {now}", more(&s));
    for (id, w) in loads {
        assert!(on(&s, id), "{id} stays on");
        command(&mut s, CauseBy::Person, id, "onoff.turn_off", json!({}));
        pass(&mut s, 2).await;
        now -= w;
        assert!((more(&s) - now).abs() < 40.0, "{id}: {} and {now}", more(&s));
    }
    pass(&mut s, 900).await;
    assert!(loads.iter().all(|(id, _)| !on(&s, id)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// What one part of a weather device says.
fn told(s: &Sim, id: &str, part: &str, value: &str) -> Data {
    let d = &s.devices[&s.by_id[id]];
    d.values
        .iter()
        .find(|v| v.part == part && v.value == value)
        .unwrap_or_else(|| panic!("{id} has no {value} on {part}"))
        .data
        .clone()
}

/// The answer of the running module for ten days at a point.
async fn asked(s: &mut Sim, at: (f64, f64), from: i64) -> homesm_protocol::WeatherForecast {
    let (reply, answer) = tokio::sync::oneshot::channel();
    let params = homesm_protocol::WeatherForecastParams::new(at.0, at.1, from, from + 240 * 3_600_000);
    s.handle(homesm_modkit::Request::WeatherForecast { params, reply })
        .await;
    answer.await.unwrap().unwrap()
}

/// The weather beside an event is the weather of the cards: every hour and
/// day a weather device tells, the forecast at its place tells as well.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_forecast_at_a_place_is_the_weather_of_its_household() {
    const DAY: i64 = 86_400_000;
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let zone = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let number = |d: Data| match d {
        Data::Number(n) => n,
        d => panic!("{d:?} is no number"),
    };
    let mut wet_days = 0;
    for now in [
        "2026-12-30T13:10:00+00:00",
        "2027-02-11T20:40:00+00:00",
        "2027-04-20T07:05:00+01:00",
        "2027-07-14T16:30:00+01:00",
    ] {
        s.set_clock(Some(ms(now)), &[]).await.unwrap();
        let midnight = zone.at_day_time(zone.local_day(ms(now)), 0);
        // Their own places, and an event's nearby.
        for (id, places) in [
            ("weather", [(51.51, -0.13), (51.54, -0.17)]),
            ("cb_weather", [(51.939, -3.269), (51.95, -3.21)]),
        ] {
            let f = asked(&mut s, places[0], midnight).await;
            assert_eq!(f, asked(&mut s, places[1], midnight).await);
            assert_eq!(f.points.len(), 240);
            assert_eq!(ms(&f.until), midnight + 10 * DAY);
            let begins = |p: &homesm_protocol::ForecastPoint| ms(&p.starts);

            for part in (1..=12).map(|k| format!("hour_{k}")) {
                let Data::Text(starts) = told(&s, id, &part, "starts") else {
                    panic!("{part} of {id} has no beginning");
                };
                let p = f.points.iter().find(|p| begins(p) == ms(&starts)).unwrap();
                let same = [
                    ("temperature", p.temperature),
                    ("precipitation", p.precipitation),
                    ("wind_speed", p.wind_speed),
                ];
                for (value, there) in same {
                    let here = number(told(&s, id, &part, value));
                    assert_eq!(Some(here), there, "{now} {id} {part} {value}");
                }
                let sky = told(&s, id, &part, "condition");
                assert_eq!(sky, Data::Text(p.condition.clone()), "{now} {id} {part}");
            }

            // Now is the quarter of an hour, and the forecast's step the hour.
            let running = f.points.iter().rfind(|p| begins(p) <= ms(now)).unwrap();
            let here = number(told(&s, id, "now", "temperature"));
            let there = running.temperature.unwrap();
            assert!((here - there).abs() < 1.2, "{now} {id}: {here} and {there}");

            for (d, part) in (0..7).map(|d| match d {
                0 => (d, "today".to_owned()),
                1 => (d, "tomorrow".to_owned()),
                d => (d, format!("day_{d}")),
            }) {
                let day = midnight + d * DAY..midnight + (d + 1) * DAY;
                let hours: Vec<_> = f.points.iter().filter(|p| day.contains(&begins(p))).collect();
                assert_eq!(hours.len(), 24);
                let of = |f: fn(&homesm_protocol::ForecastPoint) -> Option<f64>| {
                    hours.iter().map(|p| f(p).unwrap()).collect::<Vec<_>>()
                };
                let (warm, wet, wind) = (
                    of(|p| p.temperature),
                    of(|p| p.precipitation),
                    of(|p| p.wind_speed),
                );
                let most = |v: &[f64]| v.iter().copied().fold(f64::MIN, f64::max);
                let least = warm.iter().copied().fold(f64::MAX, f64::min);
                let says = |value: &str| number(told(&s, id, &part, value));
                assert_eq!(says("temperature_max"), most(&warm), "{now} {id} {part}");
                assert_eq!(says("temperature_min"), least, "{now} {id} {part}");
                assert_eq!(says("wind_speed"), most(&wind), "{now} {id} {part}");
                // Each hour's rain is rounded by itself.
                let rain = says("precipitation");
                let sum: f64 = wet.iter().sum();
                assert!((rain - sum).abs() < 1.3, "{now} {id} {part}: {rain} and {sum}");
                // A day named by its rain or snow has hours that are.
                let falls = |c: &str| ["rain", "snow", "sleet", "thunder"].iter().any(|w| c.contains(w));
                let Data::Text(sky) = told(&s, id, &part, "condition") else {
                    panic!("{part} of {id} has no sky");
                };
                assert_eq!(falls(&sky), rain >= 1.0, "{now} {id} {part}: {sky}, {rain} mm");
                if falls(&sky) {
                    assert!(hours.iter().any(|p| falls(&p.condition)));
                    wet_days += 1;
                }
            }
        }
        let town = asked(&mut s, (51.51, -0.13), midnight).await;
        let lake = asked(&mut s, (51.94, -3.27), midnight).await;
        assert_ne!(town, lake, "the lake has a weather of its own");
    }
    assert!(wet_days > 4, "only {wet_days} of 56 days were wet");
    s.set_clock(None, &[]).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// What feels the weather goes by the same one: the light in the hall by
/// the sun through its clouds, the awning by its rain.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_light_indoors_and_the_awning_go_by_the_same_weather() {
    let dir = folder();
    let mut s = begun(&dir, "2026-12-30T04:00:00+00:00").await;
    let house = model(&s);
    let number = |d: Data| match d {
        Data::Number(n) => n,
        d => panic!("{d:?} is no number"),
    };

    // The brightest and the dullest noon of three summer weeks.
    let noons = || (0..21).map(|d| ms("2027-06-10T13:00:00+01:00") + d * 86_400_000);
    let sun = |t: &i64| house.weather(*t).sun;
    let bright = noons().max_by(|a, b| sun(a).total_cmp(&sun(b))).unwrap();
    let dull = noons().min_by(|a, b| sun(a).total_cmp(&sun(b))).unwrap();
    let mut seen = Vec::new();
    for t in [bright, dull] {
        s.set_clock(None, &[]).await.unwrap();
        s.set_clock(Some(t), &[]).await.unwrap();
        let lux = number(data(&s, "hall_motion", "illuminance_measurement.illuminance"));
        let light = 160.0 * (sun(&t) / 800.0).powf(0.8);
        assert!((lux - light).abs() <= light * 0.05 + 1.0, "{lux} and {light}");
        seen.push(lux);
    }
    assert!(seen[0] > seen[1] * 2.0, "{seen:?}");

    // Someone is at home in the afternoon: it is out unless it was wet.
    s.set_clock(None, &[]).await.unwrap();
    let (mut out, mut wet) = (0, 0);
    for d in 0..60 {
        let t = ms("2027-06-10T12:50:00+01:00") + d * 86_400_000;
        let hours = || (0..5).map(|q| crate::ahead::hour_of(&house, t - 40 * 60_000 + q * 600_000).rain);
        let dry = hours().all(|r| r < 0.05);
        let rains = hours().all(|r| r >= 0.05);
        s.set_clock(Some(t), &[]).await.unwrap();
        let position = number(data(&s, "awning", "window_covering.position"));
        if rains {
            assert_eq!(position, 0.0, "in the rain, {d} days on");
            wet += 1;
        } else if dry && position > 0.0 {
            out += 1;
        }
    }
    assert!(wet > 0 && out > 10, "{wet} wet days, out on {out}");
    s.set_clock(None, &[]).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
