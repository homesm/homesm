//! The euro's reference rates from the European Central Bank, for
//! electricity prices in another currency than the euro:
//! `GET /stats/eurofxref/eurofxref-daily.xml`, the rates of the newest
//! working day (what 1 EUR is in each currency), published at about 16:00
//! Central European time on each day the ECB works, none at weekends and on
//! its holidays.
//!
//! The module reads them at start and once a day after 16:30 in Frankfurt
//! (again an hour later while the day's rates are missing), and keeps the
//! last days' rates. An hour is converted at the newest rate published on
//! or before its day, so a weekend and a holiday keep the working day's
//! before.

use std::collections::BTreeMap;

use homesm_base::time::{HOUR, civil_from_days};
use serde::{Deserialize, Serialize};

/// The largest answer taken (the daily file is about 1.5 KiB).
pub const BODY_LIMIT: usize = 16 * 1024;
pub const PATH: &str = "/stats/eurofxref/eurofxref-daily.xml";
/// Days of rates kept.
pub const KEEP: usize = 10;
/// When a day's rates are looked for, in Frankfurt: 16:30.
const LOOK_AT: u32 = 16 * 3600 + 30 * 60;

/// The currencies the ECB publishes a reference rate for, and the euro.
pub const CURRENCIES: &[(&str, &str)] = &[
    ("EUR", "Euro"),
    ("AUD", "Australian dollar"),
    ("BRL", "Brazilian real"),
    ("CAD", "Canadian dollar"),
    ("CHF", "Swiss franc"),
    ("CNY", "Chinese yuan renminbi"),
    ("CZK", "Czech koruna"),
    ("DKK", "Danish krone"),
    ("GBP", "Pound sterling"),
    ("HKD", "Hong Kong dollar"),
    ("HUF", "Hungarian forint"),
    ("IDR", "Indonesian rupiah"),
    ("ILS", "Israeli shekel"),
    ("INR", "Indian rupee"),
    ("ISK", "Icelandic krona"),
    ("JPY", "Japanese yen"),
    ("KRW", "South Korean won"),
    ("MXN", "Mexican peso"),
    ("MYR", "Malaysian ringgit"),
    ("NOK", "Norwegian krone"),
    ("NZD", "New Zealand dollar"),
    ("PHP", "Philippine peso"),
    ("PLN", "Polish zloty"),
    ("RON", "Romanian leu"),
    ("SEK", "Swedish krona"),
    ("SGD", "Singapore dollar"),
    ("THB", "Thai baht"),
    ("TRY", "Turkish lira"),
    ("USD", "US dollar"),
    ("ZAR", "South African rand"),
];

/// The currency as the form offers it: `Danish krone (DKK)`.
pub fn choice(code: &str) -> String {
    let name = CURRENCIES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or(code, |(_, n)| *n);
    format!("{name} ({code})")
}

/// The currency's code from what the form gave: `Danish krone (DKK)` or `dkk`.
pub fn from_choice(input: &str) -> Option<&'static str> {
    let s = input.trim();
    let code = s
        .rsplit_once('(')
        .and_then(|(_, c)| c.strip_suffix(')'))
        .unwrap_or(s)
        .trim();
    CURRENCIES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map(|(c, _)| *c)
}

/// The rates of one day: what 1 EUR was in each currency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// The ECB's day of the rates, `YYYY-MM-DD`.
    pub day: String,
    pub rates: BTreeMap<String, f64>,
}

/// The value of an attribute in a tag's text: `time='2026-11-26'`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(i) = rest.find(name) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + name.len()..].trim_start();
        rest = &rest[i + name.len()..];
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let quote = value.chars().next()?;
        if quote != '\'' && quote != '"' {
            return None;
        }
        let value = &value[1..];
        return value.find(quote).map(|end| &value[..end]);
    }
    None
}

fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Reads the daily file: its day and each currency's rate.
pub fn parse(body: &[u8]) -> Result<Day, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the rates are not text".to_owned())?;
    let mut day = None;
    let mut rates = BTreeMap::new();
    for tag in text.split('<').filter(|t| t.starts_with("Cube")) {
        let tag = tag.split('>').next().unwrap_or_default();
        if let Some(t) = attribute(tag, "time") {
            if !is_day(t) {
                return Err(format!("the rates' day {t} cannot be read"));
            }
            day = Some(t.to_owned());
        }
        if let (Some(c), Some(r)) = (attribute(tag, "currency"), attribute(tag, "rate")) {
            let rate = r.trim().parse::<f64>().ok().filter(|r| r.is_finite() && *r > 0.0);
            if c.len() == 3
                && c.bytes().all(|b| b.is_ascii_uppercase())
                && let Some(rate) = rate
            {
                rates.insert(c.to_owned(), rate);
            }
        }
    }
    let day = day.ok_or("the answer has no day of rates")?;
    if rates.is_empty() {
        return Err("the answer has no rates".into());
    }
    Ok(Day { day, rates })
}

/// The days kept with a new one: a day read again replaces the one kept,
/// oldest first, the last [`KEEP`].
pub fn merge(kept: &[Day], new: Day) -> Vec<Day> {
    let mut out: Vec<Day> = kept.iter().filter(|d| d.day != new.day).cloned().collect();
    out.push(new);
    out.sort_by(|a, b| a.day.cmp(&b.day));
    let extra = out.len().saturating_sub(KEEP);
    out.drain(..extra);
    out
}

/// What 1 EUR is in `currency` for an hour of `day`: the newest rate
/// published on or before it, with its day.
pub fn rate_for<'a>(kept: &'a [Day], currency: &str, day: &str) -> Option<(f64, &'a str)> {
    kept.iter()
        .rev()
        .filter(|d| d.day.as_str() <= day)
        .find_map(|d| d.rates.get(currency).map(|r| (*r, d.day.as_str())))
}

/// The day of the market (in Frankfurt) an instant is in, `YYYY-MM-DD`.
pub fn day_of(t: i64) -> String {
    let (y, m, d) = civil_from_days(crate::prices::market_zone().local_day(t));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whether the ECB publishes rates on a day (days since 1970): Monday to
/// Friday.
fn working(day: i64) -> bool {
    // 1970-01-01 was a Thursday: 0 is Sunday, 6 Saturday.
    !matches!((day + 4).rem_euclid(7), 0 | 6)
}

/// When to read the rates next, after reading `newest` (the day of the
/// newest rates kept): the next working day's 16:30 once today's are there,
/// or on a weekend; else today's 16:30, and after it every hour.
pub fn next_ask(now: i64, newest: Option<&str>) -> i64 {
    let tz = crate::prices::market_zone();
    let today = tz.local_day(now);
    let next_working = |from: i64| {
        let mut d = from;
        while !working(d) {
            d += 1;
        }
        tz.at_day_time(d, LOOK_AT)
    };
    let (y, m, d) = civil_from_days(today);
    let today_text = format!("{y:04}-{m:02}-{d:02}");
    if newest.is_some_and(|n| n >= today_text.as_str()) || !working(today) {
        return next_working(today + 1);
    }
    let at = tz.at_day_time(today, LOOK_AT);
    if now < at { at } else { now + HOUR }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::parse_rfc3339;

    /// The daily file of Thursday 26 November 2026, with the rates the
    /// ECB's page showed for that day, in its shape.
    const THURSDAY: &str = include_str!("../tests/data/ecb-2026-11-26.xml");
    /// The same file for Friday 27 November, with the krone at 7.4741: made
    /// for the test from Thursday's, as the day's rates were not published
    /// when it was written.
    const FRIDAY: &str = include_str!("../tests/data/ecb-2026-11-27.xml");

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    #[test]
    fn the_daily_file_is_read() {
        let d = parse(THURSDAY.as_bytes()).unwrap();
        assert_eq!(d.day, "2026-11-26");
        assert_eq!(d.rates.len(), 29);
        assert_eq!(d.rates["DKK"], 7.4737);
        assert_eq!(d.rates["IDR"], 20187.03);
        assert!(!d.rates.contains_key("BGN"));
        // Quotes of either kind, no rates, no day.
        let d = parse(br#"<Cube><Cube time="2026-11-26"><Cube currency="DKK" rate="7.4"/></Cube></Cube>"#)
            .unwrap();
        assert_eq!(d.rates["DKK"], 7.4);
        assert!(parse(br"<Cube><Cube time='2026-11-26'></Cube></Cube>").is_err());
        assert!(parse(br"<Cube currency='DKK' rate='7.4'/>").is_err());
        assert!(parse(br"<html>Service unavailable</html>").is_err());
        assert!(parse(br"<Cube time='26.11.2026'><Cube currency='DKK' rate='7.4'/></Cube>").is_err());
        // A rate that is not one is left out.
        let d = parse(br"<Cube time='2026-11-26'><Cube currency='DKK' rate='7.4'/><Cube currency='USD' rate='-1'/><Cube currency='usd' rate='1'/></Cube>").unwrap();
        assert_eq!(d.rates.len(), 1);
        for (c, _) in CURRENCIES.iter().skip(1) {
            assert!(parse(THURSDAY.as_bytes()).unwrap().rates.contains_key(*c), "{c}");
        }
    }

    /// Each hour at the newest rate published on or before its day: Friday's
    /// for the weekend and for Monday until Monday's are there; Thursday's
    /// for Friday's hours before Friday's rates came.
    #[test]
    fn a_weekend_keeps_fridays_rate() {
        let thursday = parse(THURSDAY.as_bytes()).unwrap();
        let kept = merge(&[], thursday.clone());
        assert_eq!(rate_for(&kept, "DKK", "2026-11-27"), Some((7.4737, "2026-11-26")));
        let kept = merge(&kept, parse(FRIDAY.as_bytes()).unwrap());
        for day in ["2026-11-27", "2026-11-28", "2026-11-29", "2026-11-30"] {
            assert_eq!(rate_for(&kept, "DKK", day), Some((7.4741, "2026-11-27")), "{day}");
        }
        assert_eq!(rate_for(&kept, "DKK", "2026-11-26"), Some((7.4737, "2026-11-26")));
        assert_eq!(rate_for(&kept, "DKK", "2026-11-25"), None, "no rate of before");
        assert_eq!(rate_for(&kept, "XAU", "2026-11-28"), None);
        // Read again, a day replaces itself; the last ten days are kept.
        assert_eq!(merge(&kept, thursday).len(), 2);
        let mut many = Vec::new();
        for d in 1..=12 {
            many = merge(
                &many,
                Day {
                    day: format!("2026-11-{d:02}"),
                    rates: BTreeMap::from([("DKK".to_owned(), 7.4)]),
                },
            );
        }
        assert_eq!(many.len(), KEEP);
        assert_eq!(many[0].day, "2026-11-03");
        // Days in Frankfurt: 23:30 UTC on Friday is Saturday there.
        assert_eq!(day_of(at("2026-11-27T23:30:00Z")), "2026-11-28");
        assert_eq!(day_of(at("2026-11-27T22:30:00Z")), "2026-11-27");
    }

    #[test]
    fn the_rates_are_read_after_half_past_four() {
        // Thursday 26 November, Frankfurt at UTC+1.
        let next = |now: &str, newest: Option<&str>| format_ms(next_ask(at(now), newest));
        // At 10:00 with Wednesday's: today at 16:30.
        assert_eq!(
            next("2026-11-26T09:00:00Z", Some("2026-11-25")),
            "2026-11-26T15:30:00.000Z"
        );
        // At 16:45 without today's: an hour later.
        assert_eq!(
            next("2026-11-26T15:45:00Z", Some("2026-11-25")),
            "2026-11-26T16:45:00.000Z"
        );
        // With today's: tomorrow at 16:30.
        assert_eq!(
            next("2026-11-26T15:45:00Z", Some("2026-11-26")),
            "2026-11-27T15:30:00.000Z"
        );
        // On Friday with Friday's, and on Saturday with Friday's: Monday.
        assert_eq!(
            next("2026-11-27T16:00:00Z", Some("2026-11-27")),
            "2026-11-30T15:30:00.000Z"
        );
        assert_eq!(
            next("2026-11-28T08:00:00Z", Some("2026-11-27")),
            "2026-11-30T15:30:00.000Z"
        );
        // None yet, on a working morning: today at 16:30.
        assert_eq!(next("2026-11-30T07:00:00Z", None), "2026-11-30T15:30:00.000Z");
    }

    fn format_ms(t: i64) -> String {
        homesm_base::time::format_rfc3339(t)
    }

    #[test]
    fn currencies_in_the_form() {
        assert_eq!(choice("DKK"), "Danish krone (DKK)");
        assert_eq!(from_choice("Danish krone (DKK)"), Some("DKK"));
        assert_eq!(from_choice("dkk"), Some("DKK"));
        assert_eq!(from_choice("Euro (EUR)"), Some("EUR"));
        assert_eq!(from_choice("Bulgarian lev (BGN)"), None);
        assert_eq!(CURRENCIES.len(), 30);
    }
}
