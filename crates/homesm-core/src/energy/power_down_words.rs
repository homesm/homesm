//! The power-down hour's words (docs/contracts/api.md, "The power-down
//! hour"), in the reader's language as the core's other words are
//! (chat/words.rs, digest_words.rs), from the languages' files
//! (`homesm-words`).
//! Money beside the energy, the leaf with a saving, thanks and never blame
//! with a rise. The hour's day and time stand after a colon or in brackets,
//! so no language needs a case for them.

use homesm_base::time::civil_from_days;
use homesm_base::tz::TimeZone;
use homesm_words::number;
use serde_json::Value as Json;

use super::digest_words::money;

homesm_words::words! {
    /// The words of one language. `{…}` is filled in here.
    pub(super) struct Words: "power." {
        /// The notifications' title.
        title,
        /// Set: `{when}`, `{usual}`.
        set,
        /// 10 minutes before: `{span}`, `{usual}`.
        soon,
        /// Called off: `{when}`.
        off,
        /// The result with a saving: `{used}`, `{saved}`, `{share}`.
        less,
        /// ... its share, with the money and without: `{p}`, `{money}`.
        share_money,
        share,
        /// About as much as usual: `{used}`.
        about,
        /// More than usual, never blamed: `{used}`, `{usual}`.
        more,
    }
}

/// The words of a language (`de`, `de-AT`); English where it is not known.
pub(super) fn words(lang: &str) -> Words {
    Words::of(lang)
}

/// Energy as the interface writes it: whole watt-hours below 1,000 Wh, kWh
/// from there with two decimals below 10 kWh and one from 10, a trailing
/// zero dropped: "920 Wh", "1.25 kWh", "1.2 kWh", "12.3 kWh".
pub(super) fn energy(lang: &str, wh: f64) -> String {
    if wh.abs().round() < 1000.0 {
        return format!("{} Wh", number(lang, wh.round(), 0));
    }
    let k = wh / 1000.0;
    let mut digits: usize = if k.abs() >= 10.0 { 1 } else { 2 };
    while digits > 0 {
        let f = 10f64.powi(digits as i32);
        if ((k.abs() * f).round() as i64) % 10 != 0 {
            break;
        }
        digits -= 1;
    }
    format!("{} kWh", number(lang, k, digits))
}

/// A clock time.
fn clock(lang: &str, tz: &TimeZone, t: i64) -> String {
    let c = tz.civil(t);
    homesm_words::clock(lang, c.hour, c.minute)
}

/// The window from `start` to `end` as a span of the clock: "18:00–19:00".
pub(super) fn span(lang: &str, tz: &TimeZone, start: i64, end: i64) -> String {
    format!("{}–{}", clock(lang, tz, start), clock(lang, tz, end))
}

/// The window with its day: "Saturday 5 December, 18:00–19:00".
pub(super) fn when(lang: &str, tz: &TimeZone, start: i64, end: i64) -> String {
    let day = tz.local_day(start);
    let (_, m, d) = civil_from_days(day);
    let date = homesm_words::weekday_date(lang, homesm_base::time::weekday(day), d, m);
    format!("{date}, {}", span(lang, tz, start, end))
}

/// When an hour is set: "Power-down hour: Saturday 5 December,
/// 18:00–19:00. Let's use less than usual together: …".
pub(super) fn set(lang: &str, tz: &TimeZone, (start, end): (i64, i64), usual_wh: f64) -> String {
    words(lang)
        .set
        .replace("{when}", &when(lang, tz, start, end))
        .replace("{usual}", &energy(lang, usual_wh))
}

/// 10 minutes before it starts.
pub(super) fn soon(lang: &str, tz: &TimeZone, (start, end): (i64, i64), usual_wh: f64) -> String {
    words(lang)
        .soon
        .replace("{span}", &span(lang, tz, start, end))
        .replace("{usual}", &energy(lang, usual_wh))
}

/// When it is called off.
pub(super) fn off(lang: &str, tz: &TimeZone, (start, end): (i64, i64)) -> String {
    words(lang).off.replace("{when}", &when(lang, tz, start, end))
}

/// The result, from an hour's `result` (`EnergyPowerDownHour.result`) and
/// its baseline's energy: with `less` the saving with its share, its money
/// with the home's price, and the leaf; with `about` or `more` the figures
/// and thanks.
pub(super) fn result(lang: &str, r: &Json, usual_wh: f64) -> String {
    let w = words(lang);
    let used = r["measured_wh"].as_f64().unwrap_or(0.0) + r["estimated_wh"].as_f64().unwrap_or(0.0);
    let used = energy(lang, used);
    match r["direction"].as_str() {
        Some("less") => {
            let p = number(
                lang,
                (r["share"].as_f64().unwrap_or(0.0).abs() * 100.0).round(),
                0,
            );
            let share = match (r["saved_cost"].as_f64(), r["currency"].as_str()) {
                (Some(c), Some(cur)) => w
                    .share_money
                    .replace("{p}", &p)
                    .replace("{money}", &money(lang, cur, c)),
                _ => w.share.replace("{p}", &p),
            };
            w.less
                .replace("{used}", &used)
                .replace("{saved}", &energy(lang, r["saved_wh"].as_f64().unwrap_or(0.0)))
                .replace("{share}", &share)
        }
        Some("more") => w
            .more
            .replace("{used}", &used)
            .replace("{usual}", &energy(lang, usual_wh)),
        _ => w.about.replace("{used}", &used),
    }
}
