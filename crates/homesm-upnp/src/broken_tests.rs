//! Broken input never ends the module: what players and routers describe,
//! answer and announce, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::Availability;

use crate::profile::{Family, Profile};
use crate::url::Url;
use crate::{denon, desc, gena, library, media, soap};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const SONOS: &str = include_str!("../tests/data/sonos-one.xml");
const ROUTER: &str = include_str!("../tests/data/igd-fritzbox.xml");
const CHANGE: &str = include_str!("../tests/data/sonos-avtransport-lastchange.xml");
const SCPD: &str = r#"<scpd xmlns="urn:schemas-upnp-org:service-1-0"><actionList>
    <action><name>SetVolume</name></action><action><name>Pause</name></action></actionList><serviceStateTable>
    <stateVariable><name>Volume</name><dataType>ui2</dataType><allowedValueRange><minimum>0</minimum><maximum>80</maximum><step>2</step></allowedValueRange></stateVariable>
    </serviceStateTable></scpd>"#;

fn base() -> Url {
    Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap()
}

/// A volume there and back, on whatever scale the device says it has.
fn volumes(p: &Profile) {
    for raw in [i64::MIN, -1, 0, 17, i64::MAX] {
        assert!((0.0..=100.0).contains(&p.percent(raw)));
    }
    for percent in [f64::NAN, -1.0, 0.0, 33.0, 100.0] {
        p.raw(percent);
    }
}

#[test]
fn descriptions() {
    let scpd = desc::scpd(SCPD, "Volume").unwrap();
    let mut each = |t: &str| {
        let Ok(d) = desc::parse(&base(), t) else { return };
        d.all();
        let Some(mut p) = Profile::from_description(&base(), &d) else {
            return;
        };
        p.take_scpd(Some(&scpd), Some(&scpd));
        p.device_id();
        p.may_be_receiver();
        p.describe(Availability::Online, true);
        volumes(&p);
    };
    let receiver = SONOS
        .replace("ZonePlayer", "MediaRenderer")
        .replace("Sonos, Inc.", "Denon");
    let seeds = [SONOS, ROUTER, &receiver];
    broken::xml("description", &seeds, 3_000, &mut each);
    broken::text("description", &seeds, 1_500, &mut each);
}

#[test]
fn service_descriptions() {
    let d = desc::parse(&base(), SONOS).unwrap();
    let mut p = Profile::from_description(&base(), &d).unwrap();
    assert_eq!(p.family, Family::Sonos);
    broken::xml("service description", &[SCPD], 10_000, |t| {
        let Ok(s) = desc::scpd(t, "Volume") else { return };
        p.take_scpd(Some(&s), Some(&s));
        volumes(&p);
    });
}

#[test]
fn events_and_answers() {
    let mut seeds = broken::samples(include_str!("gena.rs"), "<");
    seeds.extend(broken::samples(include_str!("soap.rs"), "<"));
    seeds.extend(broken::samples(include_str!("library.rs"), "DIDL"));
    seeds.extend(broken::samples(include_str!("media.rs"), "<"));
    seeds.push(CHANGE);
    let mut each = |t: &str| {
        for (_, v) in gena::propertyset(t).into_iter().flatten() {
            let _ = media::last_change(&v);
        }
        if let Ok(vars) = media::last_change(t) {
            let mut s = media::Transport::default();
            s.apply(&vars);
            let _ = (s.coordinator(), s.cannot_pause(), s.now_playing(&base()));
            media::master(&vars);
        }
        media::didl(t);
        let _ = media::zone_groups(t);
        media::rincon(t);
        for action in ["GetVolume", "Browse", "GetZoneGroupState"] {
            let _ = soap::response(t, action);
        }
        soap::fault(t);
        library::page(t, &base());
    };
    broken::xml("event", &seeds, 4_000, &mut each);
    broken::text("event", &seeds, 4_000, &mut each);
}

#[test]
fn addresses_and_receivers_lines() {
    let seeds = [
        "http://192.168.1.20:1400/xml/d.xml?v=2",
        "/ctl/wan",
        "wan.xml",
        "http://Router.local",
    ];
    broken::text("address", &seeds, 40_000, |t| {
        if let Some(u) = Url::parse(t) {
            let _ = (u.join("x"), u.join("/x"), u.authority());
        }
        base().join(t);
    });
    let seeds = [
        "MV505",
        "MV50",
        "Z2MUON",
        "Z255",
        "SISAT/CBL",
        "SSFUNSAT/CBL Cable box",
        "SSSODCD USE",
        "MSDOLBY AUDIO",
    ];
    broken::text("receiver's line", &seeds, 40_000, |t| {
        denon::parse(t);
        denon::sound_mode(t);
        denon::input_name(t);
    });
}
