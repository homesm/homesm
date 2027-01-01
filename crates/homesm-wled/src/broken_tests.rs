//! Broken input never ends the module: what WLED lights answer and push,
//! in clear text, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, CommandParams};
use serde_json::Value;

use crate::api::{self, Info, Profile};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn a_lights_answers() {
    let seeds = [
        include_str!("../tests/fixtures/info.json"),
        include_str!("../tests/fixtures/state.json"),
        include_str!("../tests/fixtures/eff.json"),
        include_str!("../tests/fixtures/presets.json"),
    ];
    let whole = Info::parse(&serde_json::from_str(seeds[0]).unwrap()).unwrap();
    broken::json("WLED's answer", &seeds, 3_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let info = Info::parse(&v);
        let info = info.as_ref().unwrap_or(&whole);
        api::signal(info);
        let mut p = Profile::from_info(info);
        p.effects = api::parse_effects(&v);
        p.presets = api::parse_presets(&v);
        (p.rgb, p.cct) = (true, true);
        api::describe("wled_x", &info.mac, &p, Availability::Online);
        api::words(&api::readings(&v, &p));
        let seg = api::main_segment_id(Some(&v));
        for (capability, command, arg, data) in [
            (
                "color",
                "set_color",
                "color",
                Data::Color(homesm_base::Color::rgb(1, 2, 3)),
            ),
            ("light_effect", "set_effect", "effect", Data::Text("Solid".into())),
            ("stored_scenes", "recall", "scene", Data::Text("Preset 1".into())),
        ] {
            let mut c = CommandParams::new("op", "wled_x", "main", capability, command);
            c.args = BTreeMap::from([(arg.to_owned(), data)]);
            let _ = api::command_json(&c, &p, seg);
        }
    });
}
