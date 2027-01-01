//! Broken input never ends the module: address templates and the answers of
//! the address services, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_modkit::https::Response;

use crate::{address, provider, template};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn templates() {
    let saved = "https://amy:s3cret@ddns.example.org/update?host=home.example.org&token=abc€&ip={ipv4}";
    let seeds = [
        saved,
        "https://amy:***@ddns.example.org/update?host=home.example.org&token=***&ip={ipv4}",
        "https://k@h.example/{ipv6}/key/***#x",
    ];
    let v4 = "93.184.216.34".parse().ok();
    let v6 = "2606:2800::1".parse().ok();
    broken::text("a template", &seeds, 15_000, |t| {
        template::mask(t);
        template::secret_values(t);
        let _ = template::unmask(t, saved);
        let _ = template::unmask(saved, t);
        template::fill(t, v4, v6);
        template::split_user(t);
        let _ = template::check(t);
        provider::template_host(t);
        provider::zones_of(t);
    });
}

#[test]
fn answers() {
    let seeds = [
        "good 93.184.216.34",
        "nochg",
        "badauth",
        "OK",
        "KO",
        "{\"detail\":\"Request was throttled €\"}",
        "93.184.216.34\n",
    ];
    let secrets = ["s3cret".to_owned(), "€".to_owned()];
    broken::text("a service's answer", &seeds, 12_000, |t| {
        template::refused(t);
        address::echo_answer(t.as_bytes());
        for status in [200, 401, 429, 500] {
            let r = Response {
                status,
                headers: vec![("retry-after", t.chars().take(20).collect())],
                body: t.as_bytes().to_vec(),
            };
            let now = 1_795_000_000_000;
            provider::read_dyndns2(&r, "No-IP", provider::Unknown::Refused, &secrets, now);
            provider::read_duckdns(&r, now);
            provider::read_desec(&r, &secrets, now);
            provider::read_template(&r, &secrets, now);
        }
    });
}
