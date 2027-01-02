//! Broken input never ends the module: Ring's lists and the alarm's
//! messages, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::Value;

use crate::alarm::{self, FromAlarm};
use crate::model::{self, Alarm};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn doorbells_and_cameras() {
    let seeds = [
        r#"{"doorbots":[{"id":101,"description":"Front door","kind":"doorbell_v3","battery_life":"84","firmware_version":"Up to Date","location_id":"loc-1","alerts":{"connection":"online"}}],"authorized_doorbots":[],"stickup_cams":[{"id":202,"description":"Garden €","kind":"hp_cam_v1","battery_life":null,"led_status":"off","ring_cam_light_installed":"true","siren_status":{"seconds_remaining":0},"alerts":{"connection":"offline"},"location_id":"loc-1"}],"chimes":[{"id":303,"kind":"chime"}]}"#,
    ];
    broken::json("Ring's list", &seeds, 8_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        for l in model::parse_devices(&v) {
            model::model(&l.cam);
            model::cam_device(&l, true);
            model::cam_values(&l);
        }
    });
    broken::text("a device's id", &["ring_101", "armed_home"], 5_000, |t| {
        model::ring_id(t);
        model::ring_mode(t);
        model::alarm_id(t);
    });
}

#[test]
fn alarm_messages() {
    let seeds = [
        r#"{"channel":"DataUpdate","msg":{"msg":"DataUpdate","datatype":"DeviceInfoDocType","src":"a1","body":[{"general":{"v2":{"zid":"p1","deviceType":"security-panel","name":"Alarm €"}},"device":{"v1":{"mode":"none","alarmInfo":{"state":"entry-delay"},"transitionDelayEndTimestamp":2000}}},{"general":{"v2":{"zid":"c1","deviceType":"sensor.contact","name":"Back door","batteryLevel":90,"batteryStatus":"ok","commStatus":"ok"}},"device":{"v1":{"faulted":false}}},{"general":{"v2":{"zid":"m1","deviceType":"sensor.motion","batteryStatus":"low"}},"device":{"v1":{"faulted":true}}}]}}"#,
        r#"{"channel":"message","msg":{"msg":"DeviceInfoSet","seq":7,"body":[{"zid":"p","status":0}]}}"#,
    ];
    broken::json("an alarm's message", &seeds, 8_000, |t| {
        let Some(FromAlarm::Docs { body, .. }) = alarm::read("l", t) else {
            return;
        };
        let mut a = Alarm::default();
        a.take(&body);
        let changed = a.take(&body);
        a.panel();
        for zid in &changed {
            a.kind(zid);
            model::alarm_device(&a, zid, true);
            for now in [0, 1_795_000_000_000, i64::MAX] {
                model::alarm_values(&a, zid, now);
                model::panel_state(&a.docs[zid], now);
            }
        }
    });
}
