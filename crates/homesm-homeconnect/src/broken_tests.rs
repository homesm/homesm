//! Broken input never ends the module: Home Connect's event stream and the
//! values in it, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::Availability;
use serde_json::Value;

use crate::model::{self, Live};
use crate::sse::Reader;
use crate::store::Known;

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn the_event_stream() {
    let seeds = [
        "event: STATUS\nid: BOSCH-1\ndata: {\"items\":[]}\n\n:ping\r\n\r\ndata:a\ndata: €\n\n".as_bytes(),
        b"event:KEEP-ALIVE\ndata:\n\n",
    ];
    broken::bytes("an event stream", &seeds, 15_000, |b| {
        let mut out = Vec::new();
        let mut r = Reader::default();
        for part in b.chunks(7) {
            if r.push(part, &mut out).is_err() {
                break;
            }
        }
    });
}

/// An appliance, and what it reports.
const DISHWASHER: &str = r#"{"known":{"id":"BOSCH-1","type":"Dishwasher","brand":"Bosch","vib":"SMV","enumber":"SMV/74",
    "programs":[{"key":"Dishcare.Dishwasher.Program.Eco50","name":"Eco 50°"}],"commands":["BSH.Common.Command.PauseProgram"],
    "settings":["BSH.Common.Setting.PowerState"],"status":["BSH.Common.Status.OperationState","BSH.Common.Status.DoorState"]},
    "items":{"BSH.Common.Status.OperationState":"BSH.Common.EnumType.OperationState.Run","BSH.Common.Status.DoorState":"BSH.Common.EnumType.DoorState.Closed",
    "BSH.Common.Option.RemainingProgramTime":3600,"BSH.Common.Option.ProgramProgress":20,"BSH.Common.Root.ActiveProgram":"Dishcare.Dishwasher.Program.Eco50",
    "BSH.Common.Setting.PowerState":"BSH.Common.EnumType.PowerState.On","Cooking.Oven.Status.CurrentCavityTemperature":180}}"#;

#[test]
fn appliances() {
    broken::json("an appliance's values", &[DISHWASHER], 5_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        let Ok(mut known) = serde_json::from_value::<Known>(v["known"].clone()) else {
            return;
        };
        let mut live = Live {
            connected: true,
            ..Live::default()
        };
        for (k, value) in v["items"].as_object().into_iter().flatten() {
            live.set(k, value.clone(), Some("°F".into()), 1_795_000_000_000);
        }
        for kind in ["Dishwasher", "Oven", "FridgeFreezer"] {
            known.kind = kind.into();
            model::op_state(&live);
            model::values(&known, &live);
            model::parts(&known);
            model::device(&known, Availability::Online, None);
            model::program_key(&known, "Eco 50°");
        }
    });
}
