//! Broken input never ends the module: a FRITZ!Box's answers, damaged
//! (`homesm-base/src/broken.rs`), over the home network in clear.

#![allow(clippy::unwrap_used)]

use crate::model::{Dect, dect_values, describe_dect, describe_host, line_state};
use crate::{aha, auth, tr064, xml};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn smart_home_devices() {
    let seeds = [include_str!("../tests/fixtures/devicelist.xml")];
    broken::xml("the device list", &seeds, 700, |t| {
        for d in aha::devices(t).unwrap_or_default() {
            let known = Dect::of(&d);
            describe_dect(&known, "fritz_1");
            dect_values(&d, &known);
        }
    });
}

#[test]
fn hosts_and_services() {
    let mut seeds = vec![
        include_str!("../tests/fixtures/hostlist.xml"),
        include_str!("../tests/fixtures/tr64desc.xml"),
    ];
    seeds.extend(broken::samples(include_str!("tr064.rs"), "Envelope"));
    assert!(seeds.len() >= 4);
    broken::xml("hosts and services", &seeds, 1_500, |t| {
        for h in tr064::hosts(t).unwrap_or_default() {
            describe_host("fritz_h", &h.mac, &h.name, "fritz_1");
            tr064::mac_colons(&h.mac);
        }
        if let Ok(d) = tr064::Description::parse(t) {
            d.guest_wifi();
        }
        for status in [200, 500] {
            if let Ok(a) = tr064::answer(status, t, "GetInfo") {
                tr064::arg(&a, "UpTime");
            }
        }
        let _ = xml::parse(t);
    });
}

#[test]
fn sign_ins() {
    let seeds = [
        "2$10$5A1711$20$5A1722",
        "1234567z",
        "Digest realm=\"HTTPS Access\", nonce=\"A1€\",algorithm=MD5,qop=\"auth\"",
        "00:04:0E:AA:BB:CC",
    ];
    broken::text("a sign-in's challenge", &seeds, 10_000, |t| {
        // Iterations of a real length are left out: they take their time.
        if !t.starts_with("2$") || t.split('$').all(|p| p.len() < 4 || p.starts_with(['5', 'A'])) {
            auth::pbkdf2_response(t, "äbc");
        }
        auth::md5_response(t, "pass€");
        if let Some(c) = auth::challenge(t) {
            auth::authorization(&c, "u", "p", "POST", "/x", 1, "00");
        }
        tr064::mac12(t);
        line_state(t);
    });
}
