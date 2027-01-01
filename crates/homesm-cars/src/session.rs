//! One account at a maker: its registration, its tokens or keys, what the
//! maker allows it (a budget of requests), and the request that carries
//! them: a 401 renews the token once and sends the request again, a 429
//! holds every request off for as long as the maker asks.

use std::collections::{BTreeMap, VecDeque};

use homesm_modkit::https::{Client, Request, Response};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{TokenError, Tokens};
use serde_json::Value as Json;

use crate::brands::Brand;

/// The largest answer taken.
pub const LIMIT: usize = 512 * 1024;
const MAX_HOLD_MS: i64 = 24 * 3600 * 1000;
/// An access token that ends this soon is renewed before a request.
const FRESH_MS: i64 = 60_000;

#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The sign-in or the key no longer works: the person signs in again
    /// or makes a new key. The text says why.
    SignedOut(String),
    /// Too many requests: none is sent for this long.
    Limited { wait_ms: i64, text: String },
    /// The maker refused this request, in its own words.
    Refused { status: u16, text: String },
    /// The car cannot be reached now (asleep, out of coverage).
    Offline(String),
    /// Not reached, a server error, an answer that cannot be read.
    Failed(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::SignedOut(t) | ApiError::Failed(t) | ApiError::Offline(t) => f.write_str(t),
            ApiError::Limited { text, .. } | ApiError::Refused { text, .. } => f.write_str(text),
        }
    }
}

impl From<TokenError> for ApiError {
    fn from(e: TokenError) -> ApiError {
        match e {
            TokenError::Refused(t) => ApiError::SignedOut(t),
            TokenError::Failed(t) => ApiError::Failed(t),
        }
    }
}

/// What a request counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Data,
    Command,
    /// Waking a sleeping car.
    Wake,
}

/// A maker's limit: at most `max` requests of `kind` (or of every kind) in
/// `window_ms`; a window of 0 is the day in UTC, from midnight.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    pub kind: Option<Kind>,
    pub window_ms: i64,
    pub max: usize,
}

const DAY_MS: i64 = 24 * 3600 * 1000;

/// The requests sent within each limit's window, and a hold from a 429.
#[derive(Debug)]
pub struct Budget {
    limits: &'static [Limit],
    spent: Vec<VecDeque<i64>>,
    held_until: i64,
}

impl Budget {
    pub fn new(limits: &'static [Limit]) -> Budget {
        Budget {
            limits,
            spent: limits.iter().map(|_| VecDeque::new()).collect(),
            held_until: 0,
        }
    }

    /// How long until a request of this kind may be sent: 0 for now.
    pub fn wait_ms(&mut self, now: i64, kind: Kind) -> i64 {
        let mut w = (self.held_until - now).max(0);
        for (l, q) in self.limits.iter().zip(self.spent.iter_mut()) {
            if l.kind.is_some_and(|k| k != kind) {
                continue;
            }
            if l.window_ms == 0 {
                let midnight = now - now.rem_euclid(DAY_MS);
                while q.front().is_some_and(|t| *t < midnight) {
                    q.pop_front();
                }
                if q.len() >= l.max {
                    w = w.max(midnight + DAY_MS - now);
                }
                continue;
            }
            while q.front().is_some_and(|t| now - t >= l.window_ms) {
                q.pop_front();
            }
            if q.len() >= l.max {
                w = w.max(q.front().map_or(0, |t| t + l.window_ms - now));
            }
        }
        w
    }

    pub fn spend(&mut self, now: i64, kind: Kind) {
        for (l, q) in self.limits.iter().zip(self.spent.iter_mut()) {
            if l.kind.is_none_or(|k| k == kind) {
                q.push_back(now);
            }
        }
    }

    /// The requests sent since midnight UTC, for a maker whose limit is a
    /// day's (kept across restarts): `None` for the others.
    pub fn day_spent(&mut self, now: i64) -> Option<usize> {
        let i = self.limits.iter().position(|l| l.window_ms == 0)?;
        let _ = self.wait_ms(now, self.limits[i].kind.unwrap_or(Kind::Data));
        self.spent.get(i).map(VecDeque::len)
    }

    /// Takes back the count of a day's requests kept before a restart:
    /// counted from that day's midnight, when it is today.
    pub fn restore_day(&mut self, now: i64, day: i64, count: usize) {
        if day != now.div_euclid(DAY_MS) {
            return;
        }
        let midnight = day * DAY_MS;
        for (l, q) in self.limits.iter().zip(self.spent.iter_mut()) {
            if l.window_ms == 0 {
                q.extend(std::iter::repeat_n(midnight, count.min(l.max)));
            }
        }
    }

    pub fn hold(&mut self, until: i64) {
        self.held_until = self.held_until.max(until);
    }
}

/// A registration at a maker: built into HomeSM, or the person's own.
#[derive(Debug, Clone, Default)]
pub struct Reg {
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub api_key: Option<Secret>,
    /// The person entered it.
    pub own: bool,
}

/// One account's state at its maker, held by the account's worker.
#[derive(Debug)]
pub struct Session {
    pub brand: Brand,
    /// Where the tests' fake stands in for every host of the maker.
    pub over: Option<String>,
    pub redirect: String,
    pub reg: Reg,
    pub tokens: Option<Tokens>,
    pub issued_at: i64,
    /// Keys by VIN (Škoda), and the connection's user (Smartcar).
    pub keys: BTreeMap<String, Secret>,
    /// What the maker's code keeps of the account that is not secret: the
    /// region's address, a container's id, the brand.
    pub state: Json,
    pub budget: Budget,
    /// The tokens were renewed, or the state changed, since the module
    /// last kept them.
    pub renewed: bool,
    pub state_changed: bool,
}

impl Session {
    pub fn new(brand: Brand, over: Option<String>, redirect: String, reg: Reg) -> Session {
        Session {
            brand,
            over,
            redirect,
            reg,
            tokens: None,
            issued_at: 0,
            keys: BTreeMap::new(),
            state: Json::Object(Default::default()),
            budget: Budget::new(brand.limits()),
            renewed: false,
            state_changed: false,
        }
    }

    /// `base` and `path`, or the fake's address and `path`.
    pub fn url(&self, base: &str, path: &str) -> String {
        format!("{}{path}", self.over.as_deref().unwrap_or(base))
    }

    /// A value of the state.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.state.get(key).and_then(Json::as_str)
    }

    pub fn set(&mut self, key: &str, value: Json) {
        if self.state.get(key) != Some(&value) {
            if let Some(o) = self.state.as_object_mut() {
                o.insert(key.to_owned(), value);
            }
            self.state_changed = true;
        }
    }

    /// The day's count of requests kept in the state, taken back after a
    /// restart, so that a maker's daily limit holds across it.
    pub fn restore_budget(&mut self, now: i64) {
        let day = self.state.pointer("/day/0").and_then(Json::as_i64);
        let count = self.state.pointer("/day/1").and_then(Json::as_u64);
        if let (Some(d), Some(n)) = (day, count) {
            self.budget.restore_day(now, d, n as usize);
        }
    }

    pub fn use_tokens(&mut self, t: Tokens, issued: i64) {
        self.tokens = Some(t);
        self.issued_at = issued;
        self.renewed = true;
    }

    /// Renews the tokens now, as the maker does it.
    pub async fn renew(&mut self, client: &Client) -> Result<(), ApiError> {
        let now = homesm_base::time::now_ms();
        let t = crate::brands::renew(self, client).await?;
        self.use_tokens(t, now);
        Ok(())
    }

    /// Sends one request, with the access token when there is one: a 401
    /// renews it once and sends the request again.
    pub async fn send(&mut self, client: &Client, req: Request, kind: Kind) -> Result<Response, ApiError> {
        let maker = self.brand.maker();
        for attempt in 0..2 {
            let now = homesm_base::time::now_ms();
            let wait = self.budget.wait_ms(now, kind);
            if wait > 0 {
                return Err(ApiError::Limited {
                    wait_ms: wait,
                    text: format!(
                        "{maker}'s request limit was reached; requests again in {}",
                        in_words(wait)
                    ),
                });
            }
            if self
                .tokens
                .as_ref()
                .is_some_and(|t| t.expires_at - now < FRESH_MS)
            {
                self.renew(client).await?;
            }
            self.budget.spend(now, kind);
            if let Some(n) = self.budget.day_spent(now) {
                self.set("day", serde_json::json!([now.div_euclid(DAY_MS), n]));
            }
            let mut r = req.clone();
            if let Some(t) = &self.tokens {
                r = r.header("Authorization", t.bearer());
            }
            let res = client
                .send(&r)
                .await
                .map_err(|e| ApiError::Failed(format!("{maker} could not be reached: {e}")))?;
            let status = crate::brands::status_of(self.brand, &res);
            match status {
                200..=299 => return Ok(res),
                401 if attempt == 0 && self.tokens.is_some() => self.renew(client).await?,
                401 => return Err(ApiError::SignedOut(said(maker, &res))),
                429 => {
                    let wait = res
                        .retry_after_ms(now)
                        .unwrap_or_else(|| crate::brands::default_hold(self.brand, now))
                        .clamp(1000, MAX_HOLD_MS);
                    self.budget.hold(now + wait);
                    return Err(ApiError::Limited {
                        wait_ms: wait,
                        text: format!("{}; requests again in {}", said(maker, &res), in_words(wait)),
                    });
                }
                408 => return Err(ApiError::Offline(said(maker, &res))),
                400..=499 => {
                    return Err(ApiError::Refused {
                        status,
                        text: said(maker, &res),
                    });
                }
                _ => {
                    return Err(ApiError::Failed(format!("{maker} answered {}", res.status)));
                }
            }
        }
        Err(ApiError::Failed(format!(
            "{maker} did not take the renewed token"
        )))
    }

    /// The same, the answer as JSON.
    pub async fn json(&mut self, client: &Client, req: Request, kind: Kind) -> Result<Json, ApiError> {
        let maker = self.brand.maker();
        let r = self.send(client, req, kind).await?;
        if r.body.is_empty() {
            return Ok(Json::Null);
        }
        r.json()
            .ok_or_else(|| ApiError::Failed(format!("{maker}'s answer cannot be read")))
    }
}

/// A wait in words: "40 s", "3 minutes", "2 hours".
pub fn in_words(ms: i64) -> String {
    let s = (ms + 999) / 1000;
    match s {
        0..=90 => format!("{} s", s.max(1)),
        91..=5400 => format!("{} minutes", (s + 59) / 60),
        _ => format!("{} hours", (s + 3599) / 3600),
    }
}

/// What the maker said in an error answer, in plain words: the first of
/// the fields makers put it in, or the status.
pub fn said(maker: &str, r: &Response) -> String {
    let v = r.json();
    let pick = |v: &Json| -> Option<String> {
        for p in [
            "/error_description",
            "/error/message",
            "/error/description",
            "/detail",
            "/description",
            "/message",
            "/exveErrorMsg",
            "/errors/0/description",
            "/errors/0/detail",
            "/errors/0/message",
            "/title",
            "/error",
        ] {
            if let Some(s) = v
                .pointer(p)
                .and_then(Json::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(s.trim().chars().take(200).collect());
            }
        }
        None
    };
    match v.as_ref().and_then(pick) {
        Some(s) => format!("{maker} said: {s}"),
        None => format!("{maker} answered {}", r.status),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    static LIMITS: [Limit; 3] = [
        Limit {
            kind: None,
            window_ms: 60_000,
            max: 3,
        },
        Limit {
            kind: Some(Kind::Wake),
            window_ms: 60_000,
            max: 1,
        },
        Limit {
            kind: None,
            window_ms: 0,
            max: 5,
        },
    ];

    #[test]
    fn budgets_keep_the_makers_limits() {
        let mut b = Budget::new(&LIMITS);
        let t = 10 * DAY_MS + 1000;
        assert_eq!(b.wait_ms(t, Kind::Wake), 0);
        b.spend(t, Kind::Wake);
        assert_eq!(b.wait_ms(t + 10, Kind::Wake), 60_000 - 10);
        assert_eq!(b.wait_ms(t + 10, Kind::Data), 0);
        b.spend(t + 20, Kind::Data);
        b.spend(t + 30, Kind::Data);
        assert_eq!(b.wait_ms(t + 40, Kind::Data), 60_000 - 40);
        // A minute later the minute's window is open; the day's has 2 left.
        let t2 = t + 61_000;
        assert_eq!(b.wait_ms(t2, Kind::Data), 0);
        assert_eq!(b.day_spent(t2), Some(3));
        b.spend(t2, Kind::Data);
        b.spend(t2, Kind::Data);
        assert_eq!(
            b.wait_ms(t2 + 1, Kind::Data),
            11 * DAY_MS - t2 - 1,
            "until midnight UTC"
        );
        assert_eq!(b.wait_ms(11 * DAY_MS, Kind::Data), 0);
        b.hold(11 * DAY_MS + 5000);
        assert_eq!(b.wait_ms(11 * DAY_MS, Kind::Data), 5000);
        assert_eq!(b.day_spent(11 * DAY_MS), Some(0), "a new day");
    }

    #[test]
    fn a_days_count_holds_across_a_restart() {
        let now = 20 * DAY_MS + 3_600_000;
        let mut b = Budget::new(&LIMITS);
        b.restore_day(now, 20, 4);
        assert_eq!(b.day_spent(now), Some(4));
        assert_eq!(b.wait_ms(now, Kind::Data), 0);
        b.spend(now, Kind::Data);
        assert_eq!(
            b.wait_ms(now, Kind::Data),
            21 * DAY_MS - now,
            "five of five: until midnight"
        );
        let mut b = Budget::new(&LIMITS);
        b.restore_day(now, 19, 4);
        assert_eq!(b.day_spent(now), Some(0), "yesterday's count does not count");
        let mut minute = Budget::new(&LIMITS[..1]);
        assert_eq!(minute.day_spent(now), None);
    }

    #[test]
    fn waits_in_words() {
        assert_eq!(in_words(500), "1 s");
        assert_eq!(in_words(40_000), "40 s");
        assert_eq!(in_words(180_000), "3 minutes");
        assert_eq!(in_words(7_200_000), "2 hours");
    }

    #[test]
    fn errors_in_the_makers_words() {
        let r = |body: &str, status: u16| Response {
            status,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        };
        assert_eq!(
            said(
                "Tesla",
                &r(r#"{"response":null,"error":"vehicle unavailable"}"#, 408)
            ),
            "Tesla said: vehicle unavailable"
        );
        assert_eq!(
            said(
                "Škoda",
                &r(
                    r#"{"type":"x","title":"Unauthorized","detail":"The API key expired."}"#,
                    401
                )
            ),
            "Škoda said: The API key expired."
        );
        assert_eq!(said("Ford", &r("", 503)), "Ford answered 503");
    }
}
