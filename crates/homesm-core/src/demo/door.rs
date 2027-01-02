//! A demo's door (architecture.md, A59; docs/contracts/api.md, "The door";
//! docs/development/security.md, "What protects a public demo"): whoever has
//! no pass is given nothing of the demo.
//!
//! - [`stand`] is a layer around every other of the core's service but
//!   `web::headers` ([`crate::app`]). It refuses first: what a request
//!   without a pass is answered is named in [`Named`], and a route added
//!   later is closed by itself.
//! - A **challenge** and a **pass** are [`Ticket`]s: a moment and random
//!   bytes, signed, with nothing kept of them but the challenges that were
//!   used ([`Used`]). Each has a key of its own.
//! - The **work** on a challenge ([`solves`]) is done by the door's own page
//!   (door/page.html, form.html, city.html, page.css, page.js, and the languages' `door.`
//!   texts), which the core makes whole for each answer and lets run nothing
//!   else ([`Page`]).
//! - In a preview ([`Opens::WithPassword`]) the page also asks for this
//!   week's password (door/password.rs). It comes from the demo's key, and so
//!   does the key of the passes: they outlive a restart and end with the key.
//! - The page also asks for the visitor's **city**, where the demo has a list
//!   (demo/cities.rs), which that page alone may search without a pass; and it
//!   says which **version** the demo runs and whether that is the newest
//!   (door/newest.rs).
//! - The demo's **website** shows the password to its visitors: their browser
//!   asks for it at [`PASSWORD_PATH`], for the same work. That address and
//!   the challenge's are the only ones that answer another site's page
//!   ([`Door::asked`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, machine_ms};
use homesm_words::{LANGUAGES, key, text};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use super::{Budget, TheMaker, cities, cookies, tried};
use crate::api::ApiError;
use crate::core::{Core, lock};

mod newest;
mod password;
use password::Secret;
pub use password::password_of;

/// The problem code of everything the door keeps closed.
pub const CODE: &str = "demo_door";
/// Where a browser gets a challenge and hands in its answer.
pub const PATH: &str = "/api/v1/demo/door";
/// Where the demo's website asks for this week's password.
pub const PASSWORD_PATH: &str = "/api/v1/demo/door/password";
/// The cookie that is the pass.
pub const PASS: &str = "homesm_demo_pass";
/// The cookie in which the door's page keeps the language chosen on it.
const LANGUAGE: &str = "homesm_demo_lang";

/// How long a pass lasts at most, without and with a password.
const PASS_MS: i64 = 12 * HOUR;
const PASS_WITH_PASSWORD_MS: i64 = 7 * DAY;
/// How long a challenge may be answered.
const CHALLENGE_MS: i64 = 5 * MINUTE;
/// The work: this many numbers, each with a hash that starts with this many
/// zero bits, together about a million hashes. Several smaller numbers in
/// place of one large one make the wait much the same each time.
const NUMBERS: usize = 8;
const ZERO_BITS: u8 = 17;
/// From so many challenges answered within [`CHALLENGE_MS`] the work is
/// twice as much, and from so many four times, never more. What counts is
/// work that was done: requests alone make it dearer for nobody.
const TWICE_FROM: usize = 500;
const FOUR_TIMES_FROM: usize = 2000;
/// Used challenges kept until they are too old.
const MAX_USED: usize = 4096;
/// The longest body of an answer.
const MAX_BODY: usize = 4 * 1024;
/// The longest password that is looked at.
const MAX_PASSWORD: usize = 64;
/// The most websites a demo is given.
const MAX_SITES: usize = 4;
/// How often something is let through: so many at once, then one in so long.
pub(super) type Rate = (u32, Duration);
/// Wrong passwords, from one address and from all together. The second is
/// for wrong ones alone: a right one opens however many strangers guess.
const WRONG_EACH: Rate = (6, Duration::from_secs(60));
const WRONG_ALL: Rate = (60, Duration::from_secs(2));
/// The password told to visitors of the website, to one address. All
/// together have no limit: strangers could use it up, and it would keep
/// nothing from them, since each is told the same few letters for the work.
const TOLD_EACH: Rate = (10, Duration::from_secs(30));
/// Addresses told apart; the one that was counted longest ago is forgotten
/// for another.
const MAX_APART: usize = 256;

/// How a demo's door opens.
#[derive(Debug, Clone, Default)]
pub enum Opens {
    /// To every browser that does the work (`--demo`).
    #[default]
    WithWork,
    /// Also only with this week's password, which comes from the key in this
    /// file (`--demo-password`).
    WithPassword(PathBuf),
    /// There is no door (`--demo-open`).
    Always,
}

/// A website given to a demo (`--demo-site`), as a browser writes the origin
/// of its pages: `https://home-sm.com`. Plain http only on this machine.
fn site(text: &str) -> Result<HeaderValue, String> {
    let origin = || {
        let uri: Uri = text.parse().ok()?;
        let (scheme, host) = (uri.scheme_str()?, uri.host()?);
        let usual = match scheme {
            "https" => 443,
            "http" if ["localhost", "127.0.0.1", "[::1]"].contains(&host) => 80,
            _ => return None,
        };
        let port = uri.port_u16().map_or(String::new(), |p| format!(":{p}"));
        let fit = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-:[]/".contains(&b);
        let same = text == format!("{scheme}://{host}{port}");
        if !same || uri.port_u16() == Some(usual) || !text.bytes().all(fit) {
            return None;
        }
        HeaderValue::from_str(text).ok()
    };
    origin().ok_or_else(|| {
        format!("--demo-site: {text:?} is not the address of a website, as in https://example.com")
    })
}

// --------------------------------------------------------------- tickets

type Key = [u8; 32];
const BODY: usize = 24;
const TAG: usize = 24;
const RANDOM: usize = 15;

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    homesm_base::ids::fill(&mut b)?;
    Ok(b)
}

fn mac(key: &[u8]) -> Result<Hmac<Sha256>, String> {
    Hmac::<Sha256>::new_from_slice(key).map_err(|e| e.to_string())
}

/// A moment and random bytes, signed: a challenge, whose moment is when it
/// was given, with the zero bits it asks for, or a pass, whose moment is when
/// it ends. As text it is 64 characters, one text for one ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Ticket {
    at: i64,
    bits: u8,
    random: [u8; RANDOM],
}

impl Ticket {
    fn challenge(now: i64, bits: u8) -> Result<Ticket, String> {
        Ok(Ticket {
            at: now,
            bits,
            random: random()?,
        })
    }

    fn pass(ends: i64) -> Result<Ticket, String> {
        Ticket::challenge(ends, 0)
    }

    fn body(&self) -> [u8; BODY] {
        let mut b = [0u8; BODY];
        b[..8].copy_from_slice(&self.at.to_be_bytes());
        b[8] = self.bits;
        b[9..].copy_from_slice(&self.random);
        b
    }

    fn text(&self, key: &Key) -> Result<String, String> {
        let body = self.body();
        let tag = mac(key)?.chain_update(body).finalize().into_bytes();
        let mut whole = [0u8; BODY + TAG];
        whole[..BODY].copy_from_slice(&body);
        whole[BODY..].copy_from_slice(&tag[..TAG]);
        Ok(URL_SAFE_NO_PAD.encode(whole))
    }

    /// The ticket a text is, when `key` signed it.
    fn read(text: &str, key: &Key) -> Option<Ticket> {
        let mut whole = [0u8; BODY + TAG];
        if text.len() != 64 || URL_SAFE_NO_PAD.decode_slice(text, &mut whole).ok()? != whole.len() {
            return None;
        }
        let (body, tag) = whole.split_at(BODY);
        mac(key)
            .ok()?
            .chain_update(body)
            .verify_truncated_left(tag)
            .ok()?;
        Some(Ticket {
            at: i64::from_be_bytes(body[..8].try_into().ok()?),
            bits: body[8],
            random: body[9..].try_into().ok()?,
        })
    }
}

/// Whether `numbers` solve a challenge: [`NUMBERS`] of them, each larger
/// than the one before, whose SHA-256 with it starts with `bits` zero bits.
fn solves(challenge: &str, bits: u8, numbers: &[u32]) -> bool {
    let start = Sha256::new_with_prefix(challenge.as_bytes());
    numbers.len() == NUMBERS
        && numbers.windows(2).all(|w| w[0] < w[1])
        && numbers.iter().all(|n| {
            let hash = start.clone().chain_update(format!("{n:08x}")).finalize();
            u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]).leading_zeros() >= u32::from(bits)
        })
}

/// The challenges that were answered, until they are too old to be answered
/// again: at most [`MAX_USED`].
#[derive(Debug, Default)]
struct Used {
    there: BTreeSet<Ticket>,
    /// Challenges up to this moment were let go before their time: none so
    /// old counts any more, so that none counts twice.
    before: i64,
}

impl Used {
    fn let_go(&mut self, now: i64) {
        while self.there.first().is_some_and(|t| now - t.at > CHALLENGE_MS) {
            self.there.pop_first();
        }
    }

    /// Whether this challenge counts now; it does once.
    fn take(&mut self, now: i64, t: Ticket) -> bool {
        self.let_go(now);
        // A clock that was set back does not make one count for longer.
        if (now - t.at).abs() > CHALLENGE_MS || t.at <= self.before || !self.there.insert(t) {
            return false;
        }
        if self.there.len() > MAX_USED
            && let Some(oldest) = self.there.pop_first()
        {
            self.before = oldest.at;
        }
        true
    }

    /// The zero bits a challenge asks for at `now`.
    fn bits(&mut self, now: i64) -> u8 {
        self.let_go(now);
        ZERO_BITS
            + match self.there.len() {
                n if n >= FOUR_TIMES_FROM => 2,
                n if n >= TWICE_FROM => 1,
                _ => 0,
            }
    }
}

/// How many of something are still let through, from one address and, where
/// they have a limit, from all together.
#[derive(Debug)]
pub(super) struct Counted {
    one: Rate,
    all: Option<Budget>,
    each: BTreeMap<u64, Budget>,
}

fn budget((at_once, one_in): Rate) -> Budget {
    Budget::new(1.0 / one_in.as_secs_f64(), at_once)
}

impl Counted {
    pub(super) fn new(one: Rate, all: Option<Rate>) -> Counted {
        Counted {
            one,
            all: all.map(budget),
            each: BTreeMap::new(),
        }
    }

    /// After how many seconds `n` more of `who` are let through; none when
    /// now.
    pub(super) fn wait(&mut self, now: i64, who: u64, n: u32) -> Option<i64> {
        self.wait_own(now, who, n).max(self.wait_all(now, n))
    }

    /// The same by the limit of `who` alone.
    pub(super) fn wait_own(&mut self, now: i64, who: u64, n: u32) -> Option<i64> {
        match self.each.get_mut(&who) {
            Some(b) => b.wait(now, n),
            None => budget(self.one).wait(now, n),
        }
    }

    /// The same by the limit of all together.
    fn wait_all(&mut self, now: i64, n: u32) -> Option<i64> {
        self.all.as_mut().and_then(|b| b.wait(now, n))
    }

    /// Counts `n` of `who`: all that is left where there are fewer.
    pub(super) fn count(&mut self, now: i64, who: u64, n: u32) {
        if self.each.len() >= MAX_APART && !self.each.contains_key(&who) {
            let longest = self
                .each
                .iter()
                .min_by_key(|(_, b)| b.left.map_or(0, |(_, at)| at))
                .map(|(k, _)| *k);
            if let Some(k) = longest {
                self.each.remove(&k);
            }
        }
        let own = self.each.entry(who).or_insert_with(|| budget(self.one));
        for b in std::iter::once(own).chain(&mut self.all) {
            b.wait(now, n);
            b.take(n);
        }
    }

    /// Lets one of `who` through and counts it, or says how long to wait.
    pub(super) fn one_more(&mut self, now: i64, who: u64) -> Result<(), ApiError> {
        if let Some(wait) = self.wait(now, who, 1) {
            return Err(too_many(wait));
        }
        self.count(now, who, 1);
        Ok(())
    }
}

// --------------------------------------------------------------- the page

const HTML: &str = include_str!("door/page.html");
/// The part of the page that asks for the password.
const FORM: &str = include_str!("door/form.html");
/// The part of that one in which a visitor chooses their city. Its name opens
/// a note that says whose list the cities are, as the list's licence asks.
const CITY: &str = include_str!("door/city.html");
const STYLE: &str = include_str!("door/page.css");
const SCRIPT: &str = include_str!("door/page.js");
/// The texts the page's script says; the others stand in the page.
const SAID: [(&str, homesm_words::Key); 10] = [
    ("open", key!("door.open")),
    ("opening", key!("door.opening")),
    ("working", key!("door.working")),
    ("slow", key!("door.slow")),
    ("wrong_password", key!("door.wrong_password")),
    ("too_many_attempts", key!("door.too_many_attempts")),
    ("no_cookie", key!("door.no_cookie")),
    ("no_answer", key!("door.no_answer")),
    ("city_near", key!("door.city_near")),
    ("city_none", key!("door.city_none")),
];

/// HomeSM's languages with their own names, as the page lists them: English,
/// then the others by name.
fn languages() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<_> = LANGUAGES
        .iter()
        .map(|l| (*l, text(l, key!("language.name"))))
        .collect();
    // Čeština stands with C.
    all.sort_by_key(|(l, name)| (*l != "en", name.replace('Č', "C")));
    all
}

/// What a page asks its visitor, and says of the program.
#[derive(Debug, Default)]
struct Asks {
    password: bool,
    /// Which city they are in, beside the password.
    city: bool,
    /// Whether this is the newest version, where that is known.
    newest: Option<newest::Says>,
}

/// The door's page: what a browser may do on it, and where it leads.
#[derive(Debug)]
struct Page {
    policy: HeaderValue,
    /// The website that shows the password.
    site: Option<String>,
}

impl Page {
    fn new(site: Option<String>) -> Result<Page, String> {
        let hash = |s: &str| format!("'sha256-{}'", STANDARD.encode(Sha256::digest(s.as_bytes())));
        // The two blocks of its own by their hashes, a worker made of the
        // script's own text, and requests to the address it came from.
        // child-src: what browsers without worker-src go by.
        let policy = format!(
            "default-src 'none'; script-src {}; style-src {}; img-src data:; connect-src 'self'; \
             worker-src blob:; child-src blob:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
            hash(SCRIPT),
            hash(STYLE)
        );
        Ok(Page {
            policy: HeaderValue::from_str(&policy).map_err(|e| e.to_string())?,
            site,
        })
    }

    /// The page in `lang`, with a door as [`Door::state`] says it.
    fn html(&self, lang: &str, asks: &Asks, mut door: Json) -> String {
        let (password, city) = (asks.password, asks.password && asks.city);
        let lang = homesm_words::shown(lang);
        let kind = if password { "password" } else { "work" };
        let text = |key: homesm_words::Key| text(lang, key);
        door["texts"] = SAID.iter().map(|(k, key)| (*k, text(*key))).collect();
        // Every language of the app, by its own name, the page's chosen.
        let languages: String = languages()
            .into_iter()
            .map(|(l, name)| {
                let chosen = if l == lang { " selected" } else { "" };
                format!("<option lang=\"{l}\"{chosen}>{name}</option>")
            })
            .collect();
        // Within a script nothing may read as the end of it.
        let door = door.to_string().replace('<', "\\u003c");
        // The script writes the day as the page's language does.
        let built = i64::try_from(crate::this_build::get().built).unwrap_or(0);
        let day = format_rfc3339(built.saturating_mul(1000));
        let day = day.split('T').next().unwrap_or_default();
        let version = text(key!("door.version"))
            .replace("{version}", crate::this_build::version())
            .replace("{date}", &format!("<time id=\"built\">{day}</time>"));
        let newest = match &asks.newest {
            Some(newest::Says::Latest) => {
                format!("<span class=\"pill latest\">{}</span>", text(key!("door.latest")))
            }
            Some(newest::Says::Newer(v)) => format!(
                "<span class=\"pill\">{}</span>",
                text(key!("door.newer")).replace("{version}", v)
            ),
            None => String::new(),
        };
        let filled = |key: &str| match key {
            "lang" => lang,
            "robots" => crate::web::ROBOTS_TAG,
            "kind" => kind,
            "style" => STYLE,
            "script" => SCRIPT,
            "door" => &door,
            "languages" => &languages,
            "heading" if password => text(key!("door.heading_password")),
            "heading" => text(key!("door.heading_work")),
            "why" if password => text(key!("door.why_password")),
            "why" => text(key!("door.why_work")),
            "about" if password => text(key!("door.about_password")),
            "about" => text(key!("door.about_work")),
            "title" => text(key!("door.title")),
            "artificial" => text(key!("door.artificial")),
            "language" => text(key!("door.language")),
            "password" => text(key!("door.password")),
            "open" => text(key!("door.open")),
            "again" => text(key!("door.again")),
            "version" => &version,
            "newest" => &newest,
            "city" => text(key!("door.city")),
            "city_follows" => text(key!("door.city_follows")),
            "city_source" => text(key!("door.city_source")),
            "noscript" => text(key!("door.noscript")),
            _ => "",
        };
        // The website's page of the demo, at the step that shows the password.
        let link = self.site.as_ref().filter(|_| password).map(|site| {
            let name = site.split_once("://").map_or(site.as_str(), |(_, n)| n);
            let folder = if lang == "en" {
                String::new()
            } else {
                format!("/{}", lang.to_ascii_lowercase())
            };
            let says = text(key!("door.get_password")).replace("{site}", name);
            format!("<p><a id=\"get\" href=\"{site}{folder}/demo/#open\">{says}</a></p>\n")
        });
        // The form first: its texts are filled with the page's.
        let whole = HTML
            .replacen("{{link}}", &link.unwrap_or_default(), 1)
            .replacen("{{form}}", if password { FORM } else { "" }, 1)
            .replacen("{{place}}", if city { CITY } else { "" }, 1);
        let mut out = String::with_capacity(whole.len() + STYLE.len() + SCRIPT.len() + 4096);
        let mut rest = whole.as_str();
        while let Some((before, (key, after))) = rest
            .split_once("{{")
            .and_then(|(before, r)| Some((before, r.split_once("}}")?)))
        {
            out.push_str(before);
            out.push_str(filled(key));
            rest = after;
        }
        out.push_str(rest);
        out
    }
}

// --------------------------------------------------------------- the door

/// What a browser hands in.
#[derive(Deserialize)]
struct Answer {
    challenge: String,
    numbers: Vec<u32>,
    #[serde(default)]
    password: String,
}

/// The door of a demo that has one.
pub struct Door {
    /// Signs the challenges: another at every start.
    challenges: Key,
    /// Signs the passes.
    passes: Key,
    /// What the passwords come from, in a preview.
    secret: Option<Secret>,
    /// The origins of the demo's websites.
    sites: Vec<HeaderValue>,
    page: Page,
    used: Mutex<Used>,
    wrong: Mutex<Counted>,
    told: Mutex<Counted>,
    /// What says which release is the newest.
    newest: Option<newest::File>,
}

impl std::fmt::Debug for Door {
    /// Nothing of its keys and its password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Door(password: {})", self.secret.is_some())
    }
}

/// What a request without a pass may ask all the same.
#[derive(Debug, PartialEq, Eq)]
enum Named {
    /// `/robots.txt`, and whether the demo lives: the core's own answers.
    Open,
    /// The cities a visitor chooses from on the door's page.
    Cities,
    /// A page a browser opens: the door's.
    Page,
    Closed,
}

/// What a request without a pass asks.
fn named(req: &Request) -> Named {
    let path = req.uri().path();
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return Named::Closed;
    }
    if path == "/robots.txt" || path == "/api/v1/health" {
        return Named::Open;
    }
    if path == cities::PATH {
        return Named::Cities;
    }
    let under = |p: &str| {
        path.strip_prefix(p)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    if ["/api", "/ws", "/mcp"].into_iter().any(under) {
        return Named::Closed;
    }
    let says = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    let page = match says("sec-fetch-mode") {
        Some(mode) => mode == "navigate",
        None => says("accept").is_some_and(|a| a.contains("text/html")),
    };
    if page { Named::Page } else { Named::Closed }
}

/// The door's answer to what it keeps closed.
fn closed() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        CODE,
        "this demo opens to browsers: its page lets one in",
    )
}

fn too_many(wait: i64) -> ApiError {
    let mut e = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_attempts",
        "too many tries; wait and try again",
    );
    e.retry_after_s = Some(wait);
    e
}

impl Door {
    /// The door that opens so, with the websites that may ask for its
    /// password; none for one that is always open.
    pub fn new(opens: &Opens, sites: &[String]) -> Result<Option<Door>, String> {
        let secret = match opens {
            Opens::Always if sites.is_empty() => return Ok(None),
            Opens::Always => return Err("--demo-site: a demo without a door has no password".into()),
            Opens::WithWork => None,
            Opens::WithPassword(file) => Some(Secret::read(file)?),
        };
        if sites.len() > MAX_SITES {
            return Err(format!("--demo-site: at most {MAX_SITES} websites"));
        }
        Ok(Some(Door {
            challenges: random()?,
            passes: match &secret {
                None => random()?,
                Some(s) => s.key_for("homesm demo door, key of the passes")?,
            },
            secret,
            sites: sites.iter().map(|s| site(s)).collect::<Result<_, _>>()?,
            page: Page::new(sites.first().cloned())?,
            used: Mutex::default(),
            wrong: Mutex::new(Counted::new(WRONG_EACH, Some(WRONG_ALL))),
            told: Mutex::new(Counted::new(TOLD_EACH, None)),
            newest: None,
        }))
    }

    /// The door whose page also says whether this is the newest version, by
    /// this file (`--demo-newest`).
    #[must_use]
    pub fn that_knows_the_newest(mut self, file: Option<PathBuf>) -> Door {
        self.newest = file.map(newest::File::at);
        self
    }

    /// Until when a request's pass lets it in, when it has a valid one.
    fn pass(&self, headers: &HeaderMap, now: i64) -> Option<i64> {
        cookies(headers, PASS)
            .filter_map(|text| Ticket::read(text, &self.passes))
            .map(|t| t.at)
            .filter(|ends| (now..=now + self.lasts()).contains(ends))
            .max()
    }

    fn lasts(&self) -> i64 {
        if self.secret.is_some() {
            PASS_WITH_PASSWORD_MS
        } else {
            PASS_MS
        }
    }

    /// The closed door, with a challenge to open it.
    fn state(&self, now: i64) -> Result<Json, String> {
        let bits = lock(&self.used).bits(now);
        Ok(json!({
            "open": false,
            "password": self.secret.is_some(),
            "challenge": Ticket::challenge(now, bits)?.text(&self.challenges)?,
            "zero_bits": bits,
            "numbers": NUMBERS,
            "valid_s": CHALLENGE_MS / 1000,
        }))
    }

    fn page(&self, headers: &HeaderMap, city: bool, now: i64) -> Result<Response, String> {
        let chosen = cookies(headers, LANGUAGE).find_map(homesm_words::known);
        let lang = match chosen {
            Some(l) => l.to_owned(),
            None => crate::api::shown_language(headers).unwrap_or_default(),
        };
        let asks = Asks {
            password: self.secret.is_some(),
            city,
            newest: (self.newest.as_ref()).and_then(|f| f.says(crate::this_build::get(), now)),
        };
        let html = self.page.html(&lang, &asks, self.state(now)?);
        Ok((
            StatusCode::FORBIDDEN,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                ),
                (header::CONTENT_SECURITY_POLICY, self.page.policy.clone()),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
            html,
        )
            .into_response())
    }

    /// The website that asks, when its pages may, and whether this is the
    /// question a browser puts before another site's page may ask.
    fn website(&self, req: &Request, method: &Method) -> (Option<HeaderValue>, bool) {
        let mut origins = req.headers().get_all(header::ORIGIN).iter();
        let site = match (origins.next(), origins.next()) {
            (Some(o), None) => self.sites.iter().find(|s| *s == o),
            _ => None,
        };
        let asks = req.headers().get(header::ACCESS_CONTROL_REQUEST_METHOD);
        let before = *req.method() == Method::OPTIONS
            && asks.is_some_and(|m| m.as_bytes() == method.as_str().as_bytes());
        (site.filter(|_| before || req.method() == method).cloned(), before)
    }

    /// The door's own two addresses, and what their answers say to a browser
    /// that asks from another site's page: only the demo's websites get an
    /// answer they can read, and never one for a visitor's pass, since
    /// nothing allows credentials.
    async fn asked(&self, open: bool, req: Request, now: i64) -> Response {
        let tells = req.uri().path() == PASSWORD_PATH;
        let method = if tells { Method::POST } else { Method::GET };
        let (site, before) = self.website(&req, &method);
        let got = if before && site.is_some() {
            Ok(StatusCode::NO_CONTENT.into_response())
        } else if tells && *req.method() == Method::POST {
            self.tell(site.is_some(), req, now).await
        } else if tells {
            Err(closed())
        } else {
            self.ask(open, req, now).await
        };
        let mut resp = got.unwrap_or_else(IntoResponse::into_response);
        let mut say = |name, value: &'static str| {
            resp.headers_mut().insert(name, HeaderValue::from_static(value));
        };
        say(header::VARY, "Origin");
        if before && site.is_some() {
            say(header::ACCESS_CONTROL_MAX_AGE, "600");
            say(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                if tells { "POST" } else { "GET" },
            );
            if tells {
                say(header::ACCESS_CONTROL_ALLOW_HEADERS, "content-type");
            }
        }
        if let Some(site) = site {
            resp.headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, site);
        }
        resp
    }

    /// The door's own address.
    async fn ask(&self, open: bool, req: Request, now: i64) -> Result<Response, ApiError> {
        if *req.method() == Method::POST {
            return self.enter(req, now).await;
        }
        if !matches!(*req.method(), Method::GET | Method::HEAD) {
            return Err(closed());
        }
        let state = if open {
            json!({ "open": true })
        } else {
            self.state(now).map_err(ApiError::internal)?
        };
        Ok(axum::Json(state).into_response())
    }

    /// This week's password, for the work, to a page of the demo's website.
    async fn tell(&self, of_site: bool, req: Request, now: i64) -> Result<Response, ApiError> {
        if !of_site {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "demo_site",
                "the demo's website asks for its password",
            ));
        }
        let Some(secret) = &self.secret else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "no_password",
                "this demo opens without a password",
            ));
        };
        let (parts, answer) = handed_in(req).await?;
        self.worked(&answer, now)?;
        lock(&self.told).one_more(now, tried::counted_for(&parts))?;
        let (password, until) = secret.password(now).map_err(ApiError::internal)?;
        Ok(axum::Json(json!({ "password": password, "until": format_rfc3339(until) })).into_response())
    }

    /// An answer: the work, then the password; the pass when both are right.
    async fn enter(&self, req: Request, now: i64) -> Result<Response, ApiError> {
        let (parts, answer) = handed_in(req).await?;
        if answer.password.chars().count() > MAX_PASSWORD {
            return Err(ApiError::bad_request("the password is too long"));
        }
        self.worked(&answer, now)?;
        if let Some(secret) = &self.secret {
            let who = tried::counted_for(&parts);
            let mut wrong = lock(&self.wrong);
            // Before the password is looked at only the address's own limit
            // counts: nobody else can keep out who has the right one.
            if let Some(wait) = wrong.wait_own(now, who, 1) {
                return Err(too_many(wait));
            }
            if !secret.takes(&answer.password, now).map_err(ApiError::internal)? {
                let all = wrong.wait_all(now, 1);
                // Counted for the address also when all have too many: past
                // the limit of all it guesses no more than before it.
                wrong.count(now, who, 1);
                if let Some(wait) = all {
                    return Err(too_many(wait));
                }
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "wrong_password",
                    "that is not this week's password",
                ));
            }
        }
        let lasts = self.lasts();
        let pass = Ticket::pass(now + lasts)
            .and_then(|t| t.text(&self.passes))
            .map_err(ApiError::internal)?;
        // A browser keeps a Secure cookie of an https page only. Over plain
        // http, on this machine or at home, the page says so itself.
        let origin = parts.headers.get(header::ORIGIN);
        let secure = if origin.is_some_and(|o| o.as_bytes().starts_with(b"http://")) {
            ""
        } else {
            "; Secure"
        };
        let cookie = format!(
            "{PASS}={pass}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
            lasts / 1000
        );
        Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
    }

    /// Whether the work was done, on a challenge that counts; it does not
    /// again.
    fn worked(&self, a: &Answer, now: i64) -> Result<(), ApiError> {
        let t = Ticket::read(&a.challenge, &self.challenges).ok_or_else(closed)?;
        // Only a solved one is kept as used: made-up answers fill nothing.
        let done = solves(&a.challenge, t.bits, &a.numbers) && lock(&self.used).take(now, t);
        if done { Ok(()) } else { Err(closed()) }
    }
}

/// What a browser hands in, with the rest of its request.
async fn handed_in(req: Request) -> Result<(axum::http::request::Parts, Answer), ApiError> {
    let (parts, body) = req.into_parts();
    // Another site's page cannot send this type without asking first
    // ([`Door::asked`]).
    let json = |t: &HeaderValue| t.as_bytes().starts_with(b"application/json");
    if !parts.headers.get(header::CONTENT_TYPE).is_some_and(json) {
        return Err(ApiError::bad_request("the answer is JSON"));
    }
    let body = to_bytes(body, MAX_BODY)
        .await
        .map_err(|e| ApiError::body(&e, "the answer cannot be read"))?;
    let answer = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("the answer is a challenge and its numbers"))?;
    Ok((parts, answer))
}

/// Around everything a demo answers: who has a pass goes on, and everyone
/// else is answered here.
pub async fn stand(State(core): State<Arc<Core>>, req: Request, next: Next) -> Response {
    let Some((demo, door)) = core.demo.as_ref().and_then(|d| Some((d, d.door.as_ref()?))) else {
        return next.run(req).await;
    };
    // The core's own requests that make the demo's home.
    if req.extensions().get::<TheMaker>().is_some() {
        return next.run(req).await;
    }
    // Who says to be a crawler is given no work either, and nothing for a pass.
    if crate::mcp::oauth::crawler(req.headers()) && !matches!(named(&req), Named::Open) {
        return ApiError::forbidden("search engines and other crawlers are not served").into_response();
    }
    // The machine's clock: a demo's own is in the past while its home is made.
    let now = machine_ms();
    let open = door.pass(req.headers(), now).is_some();
    if [PATH, PASSWORD_PATH].contains(&req.uri().path()) {
        return door.asked(open, req, now).await;
    }
    if open {
        let mut resp = next.run(req).await;
        // What a pass opened is for the browser that has it, not for a cache
        // on the way.
        if let Some(kept) = resp.headers_mut().get_mut(header::CACHE_CONTROL)
            && let Ok(v) = kept.to_str()
            && let Ok(own) = HeaderValue::from_str(&v.replace("public", "private"))
        {
            *kept = own;
        }
        return resp;
    }
    match named(&req) {
        Named::Open => next.run(req).await,
        Named::Cities if demo.has_cities() => next.run(req).await,
        Named::Page => door
            .page(req.headers(), demo.has_cities(), now)
            .unwrap_or_else(|e| ApiError::internal(e).into_response()),
        Named::Cities | Named::Closed => closed().into_response(),
    }
}

/// Comes when the pass of a request with these headers ends; never where
/// there is no door. An event connection ends with it (ws.rs).
pub(crate) async fn pass_ended(core: &Core, headers: &HeaderMap) {
    let now = machine_ms();
    let door = core.demo.as_ref().and_then(|d| d.door.as_ref());
    match door.map(|d| d.pass(headers, now)) {
        Some(ends) => {
            let left = ends.map_or(0, |e| (e - now).max(0)).unsigned_abs();
            tokio::time::sleep(Duration::from_millis(left)).await;
        }
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests;
