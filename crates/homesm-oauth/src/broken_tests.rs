//! Broken input never ends a module: the answers of sign-in services and
//! the addresses people paste, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::Value;

use crate::oauth::{Tokens, read_answer, token_error};
use crate::{parse_query, unpercent};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn answers() {
    let seeds = [
        r#"{"access_token":"a","expires_in":3600,"refresh_token":"r","scope":"x €"}"#,
        r#"{"error":"invalid_grant","error_description":"The code has expired €"}"#,
    ];
    let now = 1_795_000_000_000;
    broken::json("a token answer", &seeds, 15_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        if let Some(t) = Tokens::from_answer(&v, now, None) {
            assert!(t.renew_at(now) >= now && t.renew_at(now) <= t.expires_at);
        }
        token_error("the maker", 400, Some(&v));
    });
}

#[test]
fn pasted_addresses() {
    let seeds = [
        "https://example.org/done?code=a%20b%E2%82%AC&state=s1#x=1",
        "code=abc&state=s1",
        "error=access_denied&%",
    ];
    broken::text("a pasted address", &seeds, 15_000, |t| {
        let _ = read_answer(t, "s1", "the maker");
        unpercent(t);
        parse_query(t);
    });
}
