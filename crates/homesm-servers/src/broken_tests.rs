//! Broken input never ends the module: what UPS servers (in clear), a
//! Synology and AdGuard Home answer, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_protocol::Availability;
use serde_json::Value;

use crate::store::Ups;
use crate::{adguard, nut, synology};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn lines_of_a_ups_server() {
    let seeds = [
        r#"VAR ups ups.status "OL CHRG""#,
        r#"UPS myups "Back-UPS \"ES\" \\ 600 €""#,
        "ERR ACCESS-DENIED",
        "OL CHRG LB",
    ];
    broken::text("a UPS server's line", &seeds, 20_000, |t| {
        if let Some(w) = nut::words(t) {
            w.iter().for_each(|w| drop(nut::word(w)));
        }
        nut::events(Some("OL"), t);
        nut::events(Some(t), "OB LB");
    });
}

#[test]
fn variables_of_a_ups() {
    let seeds = [
        include_str!("../tests/fixtures/nut/BACKUPSES600M1.json"),
        include_str!("../tests/fixtures/nut/EATON5P1550.json"),
    ];
    broken::json("a UPS's variables", &seeds, 1_200, |t| {
        let Ok(Value::Object(m)) = serde_json::from_str(t) else {
            return;
        };
        let vars: BTreeMap<String, String> = m
            .into_iter()
            .map(|(k, v)| (k, v.as_str().map_or_else(|| v.to_string(), str::to_owned)))
            .collect();
        nut::state(&vars);
        nut::readings(&vars);
        let ups = Ups {
            name: "ups".into(),
            device: "ups_1".into(),
            description: String::new(),
            seen: nut::seen(&vars),
        };
        nut::describe(&ups, "server", Availability::Online);
    });
}

const NAS: &str = r#"{"info":{"model":"DS1821+","ram":32768,"serial":"2150ABC123","temperature":58,"uptime":123456,"version_string":"DSM 7.2.2-72806 €"},
    "utilization":{"cpu":{"user_load":3,"system_load":2},"memory":{"real_usage":21,"memory_size":4194304},"network":[{"device":"total","rx":10,"tx":20}]},
    "storage":{"volumes":[{"id":"volume_1","device_type":"btrfs","num_id":1,"vol_path":"/volume1","size":{"total":"24000277250048","used":"12000138625024"},"status":"normal"}],
    "disks":[{"id":"sata1","name":"Drive 1","vendor":"Seagate","model":"ST24000NT002-3N1101","device":"/dev/sata1","temp":32,"status":"normal","smart_status":"normal"}]},
    "apis":{"SYNO.API.Auth":{"maxVersion":7,"minVersion":1,"path":"entry.cgi"}},"success":false,"error":{"code":119}}"#;
const FILTER: &str = r#"{"status":{"version":"v0.107.50","running":true,"dns_port":53,"protection_enabled":true},
    "stats":{"num_dns_queries":666,"num_blocked_filtering":1337,"num_replaced_safebrowsing":42,"num_replaced_parental":13,"num_replaced_safesearch":18,"avg_processing_time":0.03141},
    "filtering":{"enabled":true},"safebrowsing":{"enabled":false},"parental":{"enabled":true}}"#;

#[test]
fn a_nas_and_a_filter() {
    broken::json("a server's answers", &[NAS, FILTER], 5_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        synology::apis(&v["apis"]);
        let _ = synology::answer(&v);
        let part = |k: &str| v.get(k).cloned();
        let r = synology::Read {
            info: v["info"].clone(),
            utilization: part("utilization"),
            storage: part("storage"),
            storage_refused: false,
        };
        let s = synology::seen(&r);
        synology::describe("nas_1", "nas", &s, Availability::Online);
        let mut since = None;
        for now in [1_795_000_000_000, 0] {
            synology::readings(&r, &s, &mut since, now);
        }
        let r = adguard::Read {
            status: v["status"].clone(),
            stats: part("stats"),
            filtering: part("filtering"),
            safebrowsing: part("safebrowsing"),
            parental: part("parental"),
            safesearch: part("safesearch"),
        };
        adguard::describe("adguard_1", "dns", &adguard::seen(&r), Availability::Online);
        adguard::readings(&r);
        r.on("filtering");
    });
}
