//! Broken input never ends the module: what cameras answer, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use crate::url::{self, Url};
use crate::{address, digest, discovery, onvif, soap};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn the_answers_to_the_search() {
    let seeds = broken::samples(include_str!("discovery.rs"), "<");
    broken::xml("ONVIF search answer", &seeds, 6_000, |t| {
        discovery::matches(t);
    });
    broken::text("ONVIF search answer", &seeds, 6_000, |t| {
        discovery::matches(t);
    });
}

#[test]
fn onvif_answers() {
    let mut seeds = broken::samples(include_str!("onvif.rs"), "<");
    seeds.extend(broken::samples(include_str!("soap.rs"), "<"));
    let account = soap::Account::new("admin", "pw");
    let mut each = |t: &str| {
        // The camera's clock, and a request signed by it.
        if let Some(ms) = onvif::utc_time(t) {
            account.set_offset(ms.saturating_sub(homesm_base::time::now_ms()));
            soap::envelope(Some(&account), None, "<x/>");
        }
        let left = onvif::ends_at(t) - homesm_base::time::now_ms();
        assert!(left < 366 * homesm_base::time::DAY, "{left}");
        onvif::services(t);
        onvif::capabilities(t);
        onvif::profile_tokens(t);
        onvif::topic_set(t);
        onvif::notices(t);
        soap::fault(t);
        soap::text_in(t, "Reason", "Text");
    };
    broken::xml("ONVIF answer", &seeds, 3_000, &mut each);
    broken::text("ONVIF answer", &seeds, 3_000, &mut each);
}

#[test]
fn challenges() {
    let seeds = [
        r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c""#,
        r#"Digest realm="a \"b\"", algorithm=SHA-256, nonce=n1, stale=TRUE"#,
        r#"Basic realm="cam""#,
    ];
    broken::text("login challenge", &seeds, 20_000, |t| {
        if let Some(c) = digest::best_challenge([t, seeds[0]].into_iter()) {
            digest::authorization(&c, 1, "cnonce", "user", "password", "GET", "/x");
        }
    });
}

#[test]
fn addresses() {
    let seeds = [
        "http://192.168.1.21:8000/onvif/device_service",
        "https://[fe80::1]:443/x?a=1#f",
        "rtsp://admin:p%40ss@192.168.1.21:554/h264Preview_01_main?user=a&password=b",
        "rtsp://cam/x%",
        "http://cam/cgi-bin/api.cgi?cmd=Snap&user=admin&password=€",
    ];
    broken::text("address", &seeds, 20_000, |t| {
        if let Some(u) = Url::parse(t) {
            let _ = (u.host_header(), u.on_host("10.0.0.5").to_string());
        }
        url::host_and_port(t);
        url::rtsp_without_login(t);
        url::rtsp_on_host(t, "10.0.0.5");
        url::decode(t);
        address::without_login_params(t);
        let _ = address::parse_picture(t);
        let _ = address::parse_stream(t);
    });
}
