//! Broken input never ends the module: what charge points and evcc send,
//! damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::Value;

use crate::{evcc, ocpp, server, site, store};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn charge_points_frames() {
    let seeds = [
        r#"[2,"19223201","BootNotification",{"chargePointVendor":"VendorX","chargePointModel":"One","firmwareVersion":"1.0"}]"#,
        r#"[2,"2","StatusNotification",{"connectorId":1,"errorCode":"NoError","status":"Charging","timestamp":"2026-11-07T21:30:00Z"}]"#,
        r#"[2,"3","StartTransaction",{"connectorId":1,"idTag":"homesm","meterStart":1000,"timestamp":"2026-11-07T21:30:00Z"}]"#,
        r#"[2,"4","StopTransaction",{"transactionId":3,"meterStop":8200,"reason":"Local","timestamp":"2026-11-07T21:30:00Z"}]"#,
        r#"[2,"5","MeterValues",{"connectorId":1,"transactionId":3,"meterValue":[{"timestamp":"2026-11-07T21:30:00Z","sampledValue":[
            {"value":"3680.5","measurand":"Power.Active.Import","unit":"W","phase":"L1"},{"value":"1.2","unit":"kWh"}]}]}]"#,
        r#"[3,"19223201",{"status":"Accepted"}]"#,
        r#"[4,"162376037","NotSupported","not implemented",{}]"#,
    ];
    let mut each = |t: &str| match ocpp::parse(t) {
        Ok(ocpp::Frame::Call { payload, .. }) => {
            if let Ok(b) = ocpp::payload::<ocpp::BootNotification>(&payload) {
                b.serial();
            }
            let _ = ocpp::payload::<ocpp::StatusNotification>(&payload);
            let _ = ocpp::payload::<ocpp::StartTransaction>(&payload);
            let _ = ocpp::payload::<ocpp::StopTransaction>(&payload);
            if let Ok(v) = serde_json::from_value::<Vec<ocpp::MeterValue>>(payload["meterValue"].clone()) {
                let m = ocpp::meter(&v);
                assert!(m.power.is_none_or(|p| p >= 0.0) && m.energy.is_none_or(|e| e >= 0.0));
            }
        }
        Ok(ocpp::Frame::Result { payload, .. }) => {
            ocpp::status_of(&payload);
        }
        _ => {}
    };
    broken::json("OCPP frame", &seeds, 20_000, &mut each);
    broken::text("OCPP frame", &seeds, 10_000, &mut each);
}

/// Before anybody has signed in: the address and the login of the request.
#[test]
fn a_charge_points_request() {
    broken::text(
        "charge point's address",
        &["/ocpp/CP-01", "/ocpp/a%20b%C3%A9"],
        20_000,
        |t| {
            server::charger_id(t);
        },
    );
    let seeds = ["Basic Q1AtMDE6MDEyMzQ1Njc4OWFiY2RlZg==", "basic Og=="];
    broken::text("charge point's login", &seeds, 20_000, |t| {
        if let Some((_, password)) = server::basic(t) {
            server::password_matches(&password, "0123456789abcdef0123456789abcdef01234567");
        }
        server::password_matches(t.as_bytes(), t);
    });
}

#[test]
fn evcc_states() {
    let seed = include_str!("../tests/fixtures/evcc_state.json");
    let first = evcc::State::from_api(&serde_json::from_str(seed).unwrap()).unwrap();
    broken::json("evcc", &[seed], 4_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let mut kept = first.clone();
        if let Some(o) = v.as_object() {
            kept.apply(o);
        }
        for s in evcc::State::from_api(&v).iter().chain([&kept]) {
            for lp in &s.loadpoints {
                evcc::charger_state(lp);
                evcc::charger_readings(lp);
            }
            for v in &s.vehicles {
                s.vehicle_readings(v);
                evcc::vehicle_slug(&v.title);
            }
            let values = s.site_values();
            for (key, kind, m) in site::site_list(&values) {
                let _ = (key.len(), kind.kind());
                evcc::grid_readings(m);
                evcc::home_readings(m);
                evcc::pv_readings(m);
                evcc::battery_readings(m, values.battery_mode.as_deref());
            }
            let p = site::site_profile(&values, &store::SiteProfile::default());
            site::describe_site("home", &p, "0.200", homesm_protocol::Availability::Online);
        }
    });
}
