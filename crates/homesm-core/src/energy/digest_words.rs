//! The weekly line's and the monthly letter's words (docs/contracts/api.md,
//! "The weekly line and the monthly letter"), in the reader's language as
//! the core's other words are, from the languages' files (`homesm-words`).
//! Money beside the energy (Decision 15), "about usual" within 5 %, the leaf
//! with less (Decision 16). They read only the digest's own facts
//! (`EnergyDigest`), so they say what `GET /energy/digest` gives; a part's
//! name is the caller's. Where a language's verb would take the gender of
//! a part's name, the name stands before a colon.

use serde_json::Value as Json;

use homesm_words::{key, number, sentences};

homesm_words::words! {
    /// The words of one language. `{…}` is filled in here.
    pub(super) struct Words: "digest." {
        /// The line: `{period}`, `{amount}`, `{change}` (with its separator, or
        /// nothing), `{away}` (in brackets, or nothing).
        line,
        /// The button that opens the Energy page on the period.
        show,
        /// The letter's title: `{month}`, `{year}`.
        title,
        /// What the line begins with, by period.
        week,
        month,
        /// Against usual: `{p}`, the change in whole per cent.
        less,
        about,
        more,
        /// More, with no share (the usual was 0).
        more_bare,
        /// Against last year: `{change}`, one of the four after it.
        last_year,
        ly_less,
        ly_about,
        ly_more,
        ly_more_bare,
        /// A reason: `{name}`, `{energy}`, `{money}` (in brackets, or nothing).
        reason_more,
        reason_less,
        /// Always on: `{watts}`, `{year}` (money, or energy without a price).
        always_on,
        /// ... and its largest part: `{name}`, `{watts}`.
        most,
        /// The suggestions: `{name}`, `{watts}`, `{year}`.
        off_power,
        always_part,
        /// The sun's share: `{p}`.
        sun,
    }
}

/// The words of a language; English where it is not known.
pub(super) fn words(lang: &str) -> Words {
    Words::of(lang)
}

/// "3 days away" in a language.
pub(super) fn away(lang: &str, n: u64) -> String {
    homesm_words::counted(lang, key!("digest.away"), n).replace("{count}", &n.to_string())
}

/// Money in a currency, with cents below 100: "EUR 14.20" in English,
/// "14,20 EUR" in the others; "EUR 184" from 100 on.
pub(super) fn money(lang: &str, currency: &str, x: f64) -> String {
    let n = number(lang, x, if x.abs() >= 100.0 { 0 } else { 2 });
    homesm_words::money(lang, currency, &n)
}

/// Energy in kWh, whole from 10 kWh on.
pub(super) fn kwh(lang: &str, wh: f64) -> String {
    let k = wh / 1000.0;
    format!("{} kWh", number(lang, k, if k.abs() >= 10.0 { 0 } else { 1 }))
}

/// Power in watts, whole from 10 W on or when whole.
pub(super) fn watts(lang: &str, w: f64) -> String {
    let digits = if w.abs() >= 10.0 || w.fract() == 0.0 { 0 } else { 1 };
    format!("{} W", number(lang, w, digits))
}

/// A share as whole per cent, without its sign.
fn percent(lang: &str, x: f64) -> String {
    number(lang, (x.abs() * 100.0).round(), 0)
}

/// The share a change's direction was told by: the cost's when it has
/// one, else the energy's.
fn told_by(c: &Json) -> Option<f64> {
    c["cost"].as_f64().or_else(|| c["energy"].as_f64())
}

/// The period's money beside its energy, its energy alone without a price.
fn amount(lang: &str, d: &Json) -> String {
    let energy = kwh(
        lang,
        d["measured_wh"].as_f64().unwrap_or(0.0) + d["estimated_wh"].as_f64().unwrap_or(0.0),
    );
    match (d["cost"].as_f64(), d["currency"].as_str()) {
        (Some(c), Some(cur)) => format!("{} ({energy})", money(lang, cur, c)),
        _ => energy,
    }
}

/// The line: "Last week EUR 14.20 (52 kWh), 8 % less than usual (3 days
/// away). 🌿", the period's figures alone while its usual is not known, and
/// the sun's share after it when the digest has one.
pub(super) fn line(lang: &str, d: &Json) -> String {
    let w = words(lang);
    let lead = if d["period"] == "month" { w.month } else { w.week };
    let mut leaf = false;
    let change = d.get("change").filter(|c| c.is_object()).map(|c| {
        let p = told_by(c).map(|x| percent(lang, x));
        match (c["direction"].as_str(), p) {
            (Some("less"), Some(p)) => {
                leaf = true;
                w.less.replace("{p}", &p)
            }
            (Some("more"), Some(p)) => w.more.replace("{p}", &p),
            (Some("more"), None) => w.more_bare.to_owned(),
            _ => w.about.to_owned(),
        }
    });
    let n = d["away_days"].as_u64().unwrap_or(0);
    let gone = if n > 0 {
        format!(" ({})", away(lang, n))
    } else {
        String::new()
    };
    let mut s = homesm_words::fill(
        w.line,
        &[
            ("period", lead),
            ("amount", &amount(lang, d)),
            ("change", &change.unwrap_or_default()),
            ("away", &gone),
        ],
    );
    if leaf {
        s.push_str(" 🌿");
    }
    if let Some(x) = d["sun_share"].as_f64() {
        let sun = w.sun.replace("{p}", &percent(lang, x));
        s = if leaf {
            format!("{s} {sun}")
        } else {
            sentences(lang, &s, &sun)
        };
    }
    s
}

/// What a year of always on costs, its energy without a price.
fn year(lang: &str, currency: Option<&str>, cost: Option<f64>, wh: f64) -> String {
    match (cost, currency) {
        (Some(c), Some(cur)) => money(lang, cur, c),
        _ => kwh(lang, wh),
    }
}

/// The letter: its title ("Energy · November 2026") and its lines, the
/// month against usual, against the same month last year, each reason in
/// words, always on with its largest part, and the suggestion. `name`
/// gives a part's name as the reader knows it.
pub(super) fn letter(
    lang: &str,
    d: &Json,
    (y, month): (i64, u32),
    name: &dyn Fn(&str, &str) -> String,
) -> (String, String) {
    let w = words(lang);
    let title = w
        .title
        .replace("{month}", homesm_words::month(lang, month))
        .replace("{year}", &y.to_string());
    let currency = d["currency"].as_str();
    let named = |x: &Json| {
        name(
            x["device"].as_str().unwrap_or_default(),
            x["part"].as_str().unwrap_or_default(),
        )
    };
    let mut lines = vec![line(lang, d)];
    if let Some(c) = d["last_year"].get("change") {
        let p = told_by(c).map(|x| percent(lang, x));
        let change = match (c["direction"].as_str(), p) {
            (Some("less"), Some(p)) => w.ly_less.replace("{p}", &p),
            (Some("more"), Some(p)) => w.ly_more.replace("{p}", &p),
            (Some("more"), None) => w.ly_more_bare.to_owned(),
            _ => w.ly_about.to_owned(),
        };
        lines.push(w.last_year.replace("{change}", &change));
    }
    for r in d["reasons"].as_array().into_iter().flatten() {
        let change = r["wh"].as_f64().unwrap_or(0.0) - r["usual_wh"].as_f64().unwrap_or(0.0);
        let t = if change < 0.0 {
            w.reason_less
        } else {
            w.reason_more
        };
        let money = match (r["cost_change"].as_f64(), currency) {
            (Some(c), Some(cur)) => format!(" ({})", money(lang, cur, c.abs())),
            _ => String::new(),
        };
        let s = homesm_words::fill(
            t,
            &[
                ("name", &named(r)),
                ("energy", &kwh(lang, change.abs())),
                ("money", &money),
            ],
        );
        lines.push(s);
    }
    let a = &d["always_on"];
    if let Some(x) = a["watts"].as_f64() {
        let mut s = w.always_on.replace("{watts}", &watts(lang, x)).replace(
            "{year}",
            &year(lang, currency, a["year_cost"].as_f64(), x * 8_760.0),
        );
        if let Some(part) = a.get("part").filter(|p| p.is_object()) {
            let most = w
                .most
                .replace("{name}", &named(part))
                .replace("{watts}", &watts(lang, part["watts"].as_f64().unwrap_or(0.0)));
            s = sentences(lang, &s, &most);
        }
        lines.push(s);
    }
    let s = &d["suggestion"];
    if let Some(key) = s["key"].as_str() {
        let t = match key {
            "off_power" => Some(w.off_power),
            "always_on" => Some(w.always_part),
            _ => None,
        };
        if let Some(t) = t {
            lines.push(
                t.replace("{name}", &named(s))
                    .replace("{watts}", &watts(lang, s["watts"].as_f64().unwrap_or(0.0)))
                    .replace(
                        "{year}",
                        &year(
                            lang,
                            currency,
                            s["year_cost"].as_f64(),
                            s["year_wh"].as_f64().unwrap_or(0.0),
                        ),
                    ),
            );
        }
    }
    (title, lines.join("\n"))
}
