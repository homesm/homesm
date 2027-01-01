//! The credit for energy returned (docs/contracts/api.md, "Energy",
//! Directions, `grid.credit`; "Standing charges"; "Tariffs"): returned
//! energy at the home's `electricity_export` tariff each hour, fixed, a
//! share of a time-of-use import price, a device's price through its
//! formula, negative; none without an export tariff; the export's standing
//! charge beside the import's in the net total; each day's credit.

use axum::http::StatusCode;
use homesm_base::time::parse_rfc3339;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn num(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// The home's grid meter, counting both ways, with its role set, and a
/// person who may see everything: its session and the meter's id.
async fn grid_home(c: &Arc<Core>) -> (String, String) {
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "p1",
                vec![Identifier::new("zigbee_ieee", "p1")],
                Availability::Online,
                vec![Part::new(
                    "main",
                    vec![PartCapability::new("energy_meter").with_values(&["exported"])],
                )],
            )
            .kind("switch")
            .model("Test"),
        ],
        true,
    );
    let p1 = id_of(c, "p1");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{p1}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    (sa, p1)
}

/// The grid meter's registers at these moments: (when, imported, exported).
fn registers(c: &Arc<Core>, list: &[(&str, f64, f64)]) {
    for (t, imp, exp) in list {
        c.module_readings(
            MODULE,
            ["imported", "exported"]
                .into_iter()
                .zip([*imp, *exp])
                .map(|(value, x)| {
                    Reading::new("p1", "main", "energy_meter", value, Data::Number(x))
                        .at(at(t))
                        .quality(Quality::Fresh)
                })
                .collect(),
        );
    }
}

async fn set_tariffs(c: &Arc<Core>, sa: &str, media: Json) {
    let r = call(
        c,
        As::Cookie(sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": media })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

async fn energy(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.json);
    r.json
}

fn fixed(per_unit: f64, daily: Option<f64>) -> Json {
    let mut t = json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": per_unit } });
    if let Some(d) = daily {
        t["standing_charge"] = json!({ "amount": d, "per": "day" });
    }
    json!({ "tariffs": [t] })
}

/// 500 Wh drawn and 2,000 Wh returned in an hour of 15 June.
const AN_HOUR: [(&str, f64, f64); 2] = [
    ("2026-06-15T09:30:00Z", 1000.0, 5000.0),
    ("2026-06-15T10:30:00Z", 1500.0, 7000.0),
];
const THAT_DAY: &str = "period=day&at=2026-06-15T12:00:00Z";

/// A fixed export price: the 2 kWh returned at 0.08 are a credit of 0.16,
/// the day's too, taken off the energy's cost of 0.5 kWh at 0.3.
#[tokio::test]
async fn returned_energy_at_a_fixed_export_price() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    set_tariffs(
        c,
        &sa,
        json!({ "electricity": fixed(0.3, None), "electricity_export": fixed(0.08, None) }),
    )
    .await;
    registers(c, &AN_HOUR);
    c.flush(true).await;
    let a = energy(c, &sa, THAT_DAY).await;
    assert!(close(num(&a["grid"], "returned_wh"), 2000.0), "{a}");
    assert!(close(num(&a["grid"], "credit"), 0.16), "{a}");
    assert!(close(num(&a["days"][0], "credit"), 0.16), "{a}");
    assert!(close(num(&a, "energy_cost"), 0.15), "{a}");
    assert!(close(num(&a, "cost"), 0.15 - 0.16), "the net total: {a}");
}

/// A share of a time-of-use import price: half of the day's 0.3 for the
/// 2 kWh returned at noon, half of the night's 0.2 for the 1 kWh returned at
/// 03:00 (the home's time, UTC+2).
#[tokio::test]
async fn a_share_of_the_time_of_use_import_price() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    set_tariffs(
        c,
        &sa,
        json!({
            "electricity": { "tariffs": [{ "valid_from": null, "price": { "kind": "time_of_use", "bands": [
                { "days": "every_day", "from": "06:00", "to": "22:00", "per_unit": 0.3 },
                { "days": "every_day", "from": "22:00", "to": "06:00", "per_unit": 0.2 },
            ] } }] },
            "electricity_export": { "tariffs": [{ "valid_from": null, "price": { "kind": "share", "share": 0.5 } }] },
        }),
    )
    .await;
    registers(
        c,
        &[
            ("2026-06-15T00:30:00Z", 1000.0, 5000.0),
            ("2026-06-15T01:30:00Z", 1000.0, 6000.0),
            ("2026-06-15T09:30:00Z", 1000.0, 6000.0),
            ("2026-06-15T10:30:00Z", 1000.0, 8000.0),
        ],
    );
    c.flush(true).await;
    let a = energy(c, &sa, THAT_DAY).await;
    assert!(close(num(&a["grid"], "returned_wh"), 3000.0), "{a}");
    assert!(close(num(&a["grid"], "credit"), 2.0 * 0.15 + 1.0 * 0.1), "{a}");
    assert!(close(num(&a, "cost"), -0.4), "{a}");
}

/// A device's export price through its formula: its 0.12 less a surcharge
/// of 0.02, so the 2 kWh returned are credited at 0.10.
#[tokio::test]
async fn a_device_export_price_through_its_formula() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "prices",
                vec![Identifier::new("zigbee_ieee", "prices")],
                Availability::Online,
                vec![Part::new(
                    "now",
                    vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
                )],
            )
            .kind("power_grid")
            .model("Test"),
        ],
        false,
    );
    let prices = id_of(c, "prices");
    for t in [
        "2026-06-15T08:01:00Z",
        "2026-06-15T09:01:00Z",
        "2026-06-15T10:01:00Z",
    ] {
        c.module_readings(
            MODULE,
            vec![
                Reading::new("prices", "now", "electricity_price", "price", Data::Number(0.12))
                    .at(at(t))
                    .quality(Quality::Fresh),
            ],
        );
    }
    set_tariffs(
        c,
        &sa,
        json!({
            "electricity": fixed(0.3, None),
            "electricity_export": { "tariffs": [{ "valid_from": null, "price": {
                "kind": "device", "device": prices, "factor": 1, "surcharge": -0.02, "vat": 0, "fallback": 0.05,
            } }] },
        }),
    )
    .await;
    registers(c, &AN_HOUR);
    c.flush(true).await;
    let a = energy(c, &sa, THAT_DAY).await;
    assert!(close(num(&a["grid"], "credit"), 0.2), "{a}");
}

/// A negative export price gives a negative credit, which adds to the net
/// total.
#[tokio::test]
async fn a_negative_export_price_is_a_negative_credit() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    set_tariffs(
        c,
        &sa,
        json!({ "electricity": fixed(0.3, None), "electricity_export": fixed(-0.05, None) }),
    )
    .await;
    registers(c, &AN_HOUR);
    c.flush(true).await;
    let a = energy(c, &sa, THAT_DAY).await;
    assert!(close(num(&a["grid"], "credit"), -0.1), "{a}");
    assert!(close(num(&a, "cost"), 0.15 + 0.1), "{a}");
}

/// Returned energy with no export tariff earns no credit: none in the grid
/// or the days, and the net total is the energy's cost.
#[tokio::test]
async fn no_export_tariff_no_credit() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    set_tariffs(c, &sa, json!({ "electricity": fixed(0.3, Some(0.35)) })).await;
    registers(c, &AN_HOUR);
    c.flush(true).await;
    let a = energy(c, &sa, THAT_DAY).await;
    assert!(close(num(&a["grid"], "returned_wh"), 2000.0), "{a}");
    assert!(a["grid"].get("credit").is_none(), "{a}");
    assert!(a["days"][0].get("credit").is_none(), "{a}");
    assert!(close(num(&a, "cost"), 0.15 + 0.35), "{a}");
}

/// The net total with the credit and both standing charges, over two days:
/// the import's 0.35 and the export's 0.1 a day in `fixed_cost`, each day
/// its own credit.
#[tokio::test]
async fn the_net_total_with_the_credit_and_both_standing_charges() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = grid_home(c).await;
    set_tariffs(
        c,
        &sa,
        json!({ "electricity": fixed(0.3, Some(0.35)), "electricity_export": fixed(0.08, Some(0.1)) }),
    )
    .await;
    registers(
        c,
        &[
            AN_HOUR[0],
            AN_HOUR[1],
            ("2026-06-16T09:30:00Z", 1500.0, 7000.0),
            ("2026-06-16T10:30:00Z", 1500.0, 8000.0),
        ],
    );
    c.flush(true).await;
    // The home's two local days of 15 and 16 June (UTC+1).
    let a = energy(c, &sa, "from=2026-06-14T23:00:00Z&to=2026-06-16T23:00:00Z").await;
    assert!(close(num(&a["days"][0], "credit"), 0.16), "{a}");
    assert!(close(num(&a["days"][1], "credit"), 0.08), "{a}");
    assert!(close(num(&a["grid"], "credit"), 0.24), "{a}");
    assert!(close(num(&a, "fixed_cost"), 2.0 * (0.35 + 0.1)), "{a}");
    assert_eq!(a["days_charged"], 2, "{a}");
    assert!(
        close(num(&a, "cost"), 0.15 + 0.9 - 0.24),
        "energy, standing charges, less the credit: {a}"
    );
}
