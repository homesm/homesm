//! Electricity prices from Energy-Charts (Fraunhofer ISE): the day-ahead
//! market's prices for a bidding zone, `GET /v2/price`, kept by the quarter
//! hour beside each hour's mean, and the parts of a price device (now, the
//! current quarter hour, and the hours ahead) in the currency of the
//! person's bill, with their own surcharge and VAT added: converted from
//! euros at the European Central Bank's rate of the hour's day (rates.rs)
//! or at a rate the person typed.
//!
//! The market publishes tomorrow's prices early in the afternoon, Central
//! European time; once they are in, nothing about them changes. So the
//! module asks at 13:00, then every 15 minutes until 15:00, then hourly,
//! until tomorrow is there, and then not again until the next day at 13:00.

use homesm_base::Data;
use homesm_base::time::{HOUR, MINUTE, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::rates;

/// The largest answer taken (two days of quarter hours are about 14 KiB).
pub const BODY_LIMIT: usize = 64 * 1024;
pub const CAPABILITY: &str = "electricity_price";
/// Hours ahead, each a part.
pub const HOURS: u32 = 36;
/// The market's quarter hour, which `now` follows.
pub const QUARTER: i64 = 15 * MINUTE;
/// Hours kept: from the one before now to the end of tomorrow, and a margin.
pub const MAX_HOURS: usize = 72;
/// The currency of the market's prices.
pub const EURO: &str = "EUR";
/// Where the market's day begins and its prices are published.
const MARKET_ZONE: &str = "Europe/Berlin";
const MARKET_RULE: &str = "CET-1CEST,M3.5.0,M10.5.0/3";
/// From then, tomorrow's prices are looked for every 15 minutes …
const PUBLISHED_FROM: u32 = 13 * 3600;
/// … until then, and hourly after.
const LOOK_OFTEN_UNTIL: u32 = 15 * 3600;
const LOOK_EVERY: i64 = 15 * MINUTE;

/// The bidding zones whose prices Energy-Charts publishes under CC BY 4.0
/// (from the Bundesnetzagentur's SMARD.de); the others are for private use
/// only and are not offered.
pub const ZONES: &[(&str, &str)] = &[
    ("AT", "Austria"),
    ("BE", "Belgium"),
    ("CH", "Switzerland"),
    ("CZ", "Czechia"),
    ("DE-LU", "Germany and Luxembourg"),
    ("DK1", "Denmark, west"),
    ("DK2", "Denmark, east"),
    ("FR", "France"),
    ("HU", "Hungary"),
    ("IT-North", "Italy, north"),
    ("NL", "Netherlands"),
    ("NO2", "Norway, south-west"),
    ("PL", "Poland"),
    ("SE4", "Sweden, south"),
    ("SI", "Slovenia"),
];

/// The zone as the form offers it: `Austria (AT)`.
pub fn zone_choice(code: &str, name: &str) -> String {
    format!("{name} ({code})")
}

/// The zone's code from what the form gave: `Austria (AT)` or `AT`.
pub fn zone_from(input: &str) -> Option<&'static str> {
    let s = input.trim();
    let code = s
        .rsplit_once('(')
        .and_then(|(_, c)| c.strip_suffix(')'))
        .unwrap_or(s)
        .trim();
    ZONES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map(|(c, _)| *c)
}

pub fn zone_name(code: &str) -> &'static str {
    ZONES.iter().find(|(c, _)| *c == code).map_or("", |(_, n)| *n)
}

/// One hour's price on the market.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Hour {
    /// Its start, milliseconds since 1970.
    pub t: i64,
    /// EUR per MWh: the mean of the hour's quarters where the market has them.
    pub eur_mwh: f64,
    /// Its four quarter hours' prices in EUR per MWh, a quarter without one
    /// left out (null). None where the answer gave the hour one value (a
    /// zone that trades hours) and in a cache written before quarters were
    /// kept: each quarter then has the hour's price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarters: Option<[Option<f64>; 4]>,
}

impl Hour {
    /// An hour of one price, as a zone that trades hours gives it.
    pub fn whole(t: i64, eur_mwh: f64) -> Hour {
        Hour {
            t,
            eur_mwh,
            quarters: None,
        }
    }

    /// The price of its quarter `k` (0 to 3): the quarter's own, else the
    /// hour's.
    pub fn quarter(&self, k: usize) -> f64 {
        self.quarters
            .and_then(|q| q.get(k).copied().flatten())
            .unwrap_or(self.eur_mwh)
    }
}

/// Rounds EUR per MWh to the market's cent.
fn cents(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The address of the prices from the current hour to two days on, which
/// reaches the end of tomorrow; unix seconds, as Energy-Charts reads them.
pub fn path(zone: &str, now: i64) -> String {
    let from = now.div_euclid(HOUR) * HOUR;
    let to = from + 48 * HOUR;
    format!("/v2/price?bzn={zone}&start={}&end={}", from / 1000, to / 1000)
}

#[derive(Deserialize)]
struct Doc {
    unit: Option<String>,
    #[serde(default)]
    series: Vec<SeriesInfo>,
    data: Vec<Record>,
}
#[derive(Deserialize)]
struct SeriesInfo {
    id: String,
}
#[derive(Deserialize)]
struct Record {
    timestamp: String,
    values: serde_json::Map<String, serde_json::Value>,
}
#[derive(Deserialize)]
struct Problem {
    detail: Option<serde_json::Value>,
}

/// What Energy-Charts says with an error.
pub fn message(body: &[u8]) -> Option<String> {
    let p: Problem = serde_json::from_slice(body).ok()?;
    let text = match p.detail? {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    };
    Some(text.chars().take(200).collect())
}

/// Reads an answer into hours, each with its quarters: an hour is the mean
/// of the values the answer has in it (four quarter hours since day-ahead
/// trades in quarters, one where it trades in hours), and a quarter the
/// mean of those in it (one, from a record at its start).
pub fn parse(body: &[u8]) -> Result<Vec<Hour>, String> {
    let doc: Doc = serde_json::from_slice(body).map_err(|e| format!("the prices cannot be read: {e}"))?;
    if let Some(u) = &doc.unit {
        let u = u.replace(' ', "").to_ascii_uppercase();
        if u != "EUR/MWH" {
            return Err(format!("the prices are in {u}, not EUR/MWh"));
        }
    }
    let series = doc
        .series
        .iter()
        .map(|s| s.id.as_str())
        .find(|id| *id == "day_ahead_price")
        .or_else(|| doc.series.first().map(|s| s.id.as_str()))
        .unwrap_or("day_ahead_price")
        .to_owned();
    // Each hour's sum and count, and each of its quarters'.
    type Sums = (i64, (f64, u32), [(f64, u32); 4]);
    let mut sums: Vec<Sums> = Vec::new();
    for r in doc.data.iter().take(4 * MAX_HOURS * 2) {
        let Some(t) = parse_rfc3339(&r.timestamp) else {
            continue;
        };
        let Some(v) = r.values.get(&series).and_then(serde_json::Value::as_f64) else {
            continue;
        };
        if !v.is_finite() || !(-10_000.0..=100_000.0).contains(&v) {
            continue;
        }
        let hour = t.div_euclid(HOUR) * HOUR;
        let k = ((t - hour) / QUARTER).clamp(0, 3) as usize;
        let i = match sums.iter().position(|(h, _, _)| *h == hour) {
            Some(i) => i,
            None => {
                sums.push((hour, (0.0, 0), [(0.0, 0); 4]));
                sums.len() - 1
            }
        };
        if let Some((_, all, quarters)) = sums.get_mut(i) {
            all.0 += v;
            all.1 += 1;
            if let Some(q) = quarters.get_mut(k) {
                q.0 += v;
                q.1 += 1;
            }
        }
    }
    let mut hours: Vec<Hour> = sums
        .into_iter()
        .map(|(t, (sum, n), quarters)| {
            let q = quarters.map(|(s, n)| (n > 0).then(|| cents(s / f64::from(n))));
            let mean = cents(sum / f64::from(n));
            if q[1..].iter().any(Option::is_some) {
                Hour {
                    t,
                    eur_mwh: mean,
                    quarters: Some(q),
                }
            } else {
                // One value at the hour's start: an hour, as a zone that
                // trades hours gives it.
                Hour::whole(t, mean)
            }
        })
        .collect();
    hours.sort_by_key(|h| h.t);
    hours.truncate(MAX_HOURS);
    Ok(hours)
}

/// The new hours over the old ones: an hour the answer has replaces the
/// one kept; hours that ended before `now` less an hour go.
pub fn merge(old: &[Hour], new: Vec<Hour>, now: i64) -> Vec<Hour> {
    let from = now.div_euclid(HOUR) * HOUR - HOUR;
    let mut out: Vec<Hour> = old
        .iter()
        .filter(|h| h.t >= from && !new.iter().any(|n| n.t == h.t))
        .copied()
        .collect();
    out.extend(new.into_iter().filter(|h| h.t >= from));
    out.sort_by_key(|h| h.t);
    out.truncate(MAX_HOURS);
    out
}

/// What a kilowatt-hour costs the person: the market's price per kWh at
/// `rate` (what 1 EUR is in the bill's currency; 1 for euros) with the
/// surcharge, and VAT on both, to four decimals (a hundredth of a cent).
pub fn for_person(eur_mwh: f64, rate: f64, surcharge: f64, vat: f64) -> f64 {
    let p = (eur_mwh / 1000.0 * rate + surcharge) * (1.0 + vat / 100.0);
    (p * 10_000.0).round() / 10_000.0
}

/// How the market's euros become the bill's currency.
#[derive(Debug, Clone, Copy)]
pub enum Rate<'a> {
    /// The bill is in euros.
    Euro,
    /// At the rate the person typed: what 1 EUR is in the bill's currency.
    Typed(f64),
    /// At the European Central Bank's rate of each hour's day.
    Ecb(&'a [rates::Day]),
}

/// What a person's price is made of.
#[derive(Debug, Clone, Copy)]
pub struct Pricing<'a> {
    /// The bill's currency.
    pub currency: &'a str,
    pub rate: Rate<'a>,
    /// Per kWh, in the bill's currency.
    pub surcharge: f64,
    pub vat: f64,
}

impl Pricing<'_> {
    /// The rate an hour starting at `t` is converted at, with the ECB's
    /// day of it; none while the ECB's has not been read.
    pub fn rate_at(&self, t: i64) -> Option<(f64, Option<String>)> {
        match self.rate {
            Rate::Euro => Some((1.0, None)),
            Rate::Typed(r) => Some((r, None)),
            Rate::Ecb(kept) => rates::rate_for(kept, self.currency, &rates::day_of(t))
                .map(|(r, day)| (r, Some(day.to_owned()))),
        }
    }

    /// What a kilowatt-hour of the market's hour costs the person.
    pub fn price(&self, h: &Hour) -> Option<f64> {
        self.price_in(h, h.eur_mwh)
    }

    /// What a kilowatt-hour at `eur_mwh` in the hour `h` (one of its
    /// quarters) costs the person, at the rate of the hour's day.
    pub fn price_in(&self, h: &Hour, eur_mwh: f64) -> Option<f64> {
        self.rate_at(h.t)
            .map(|(r, _)| for_person(eur_mwh, r, self.surcharge, self.vat))
    }

    /// The optional values every part has: when its hour starts and the
    /// currency; the rate for a currency other than the euro, and the ECB's
    /// day of it.
    pub fn part_values(&self) -> &'static [&'static str] {
        match self.rate {
            Rate::Euro => &["starts", "currency"],
            Rate::Typed(_) => &["starts", "currency", "exchange_rate"],
            Rate::Ecb(_) => &["starts", "currency", "exchange_rate", "exchange_rate_day"],
        }
    }
}

/// The parts, in order, with their labels.
pub fn parts() -> Vec<(String, String)> {
    let mut out = vec![("now".to_owned(), "Now".to_owned())];
    for k in 1..=HOURS {
        let label = if k == 1 {
            "In 1 hour".to_owned()
        } else {
            format!("In {k} hours")
        };
        out.push((format!("hour_{k}"), label));
    }
    out
}

pub type Value = (String, &'static str, Option<Data>);

/// Which parts' values are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    /// Every part's.
    All,
    /// `now`'s alone: a quarter hour began within the hour, so the hours
    /// ahead are as they were.
    Now,
}

/// The values of the parts at `now`: `now` the current quarter hour's (its
/// price that quarter's, `starts` the quarter's start), each hour ahead its
/// hour's mean. A part beyond the prices known has none, and so has its
/// price while its hour cannot be converted.
pub fn values(hours: &[Hour], now: i64, p: &Pricing, which: Parts) -> Vec<Value> {
    let t0 = now.div_euclid(HOUR) * HOUR;
    let quarter = now.div_euclid(QUARTER) * QUARTER;
    let k_now = ((quarter - t0) / QUARTER) as usize;
    let mut out = Vec::new();
    for (k, (part, _)) in parts().into_iter().enumerate() {
        if which == Parts::Now && k > 0 {
            break;
        }
        let t = t0 + k as i64 * HOUR;
        let h = hours.iter().find(|h| h.t == t);
        let rate = h.and_then(|h| p.rate_at(h.t));
        let (price, starts) = match h {
            Some(h) if k == 0 => (p.price_in(h, h.quarter(k_now)), Some(quarter)),
            Some(h) => (p.price(h), Some(h.t)),
            None => (None, None),
        };
        out.push((part.clone(), "price", price.map(Data::Number)));
        out.push((
            part.clone(),
            "starts",
            starts.map(|t| Data::Text(format_rfc3339(t))),
        ));
        out.push((part.clone(), "currency", Some(Data::Text(p.currency.to_owned()))));
        match p.rate {
            Rate::Euro => {}
            Rate::Typed(_) => out.push((part.clone(), "exchange_rate", rate.map(|r| Data::Number(r.0)))),
            Rate::Ecb(_) => {
                out.push((
                    part.clone(),
                    "exchange_rate",
                    rate.as_ref().map(|r| Data::Number(r.0)),
                ));
                out.push((part, "exchange_rate_day", rate.and_then(|r| r.1).map(Data::Text)));
            }
        }
    }
    out
}

/// Whether the current hour has a price.
pub fn covers(hours: &[Hour], now: i64) -> bool {
    let t0 = now.div_euclid(HOUR) * HOUR;
    hours.iter().any(|h| h.t == t0)
}

/// `now` moves on at every quarter hour, the hours ahead at every full
/// hour, which is a quarter hour too.
pub fn next_change(now: i64) -> i64 {
    (now.div_euclid(QUARTER) + 1) * QUARTER
}

/// Which parts a sending at `now` needs, `change` being the next move the
/// last values were sent for ([`next_change`] of their time): `now`'s
/// alone while that move has not come (the last values were of this
/// quarter hour) or is a quarter hour within the hour `now` is in; every
/// part at a full hour, when the module woke in a later hour, or when no
/// values were sent yet.
pub fn moving(change: Option<i64>, now: i64) -> Parts {
    match change {
        Some(due) if due > now => Parts::Now,
        Some(due) if due.rem_euclid(HOUR) != 0 && now.div_euclid(HOUR) == due.div_euclid(HOUR) => Parts::Now,
        _ => Parts::All,
    }
}

pub(crate) fn market_zone() -> TimeZone {
    TimeZone::named(MARKET_ZONE)
        .or_else(|| TimeZone::from_posix(MARKET_RULE))
        .unwrap_or_else(TimeZone::utc)
}

/// When to ask next after an answer that left these hours: tomorrow's
/// 13:00 once tomorrow's prices are all there; otherwise today's 13:00,
/// every 15 minutes until 15:00, then hourly. Without a price for now,
/// in an hour.
pub fn next_ask(hours: &[Hour], now: i64) -> i64 {
    let tz = market_zone();
    let today = tz.local_day(now);
    if !covers(hours, now) {
        return now + HOUR;
    }
    let end_of_tomorrow = tz.at_day_time(today + 2, 0);
    let last_end = hours.last().map_or(i64::MIN, |h| h.t + HOUR);
    if last_end >= end_of_tomorrow {
        return tz.at_day_time(today + 1, PUBLISHED_FROM);
    }
    let from = tz.at_day_time(today, PUBLISHED_FROM);
    let often_until = tz.at_day_time(today, LOOK_OFTEN_UNTIL);
    if now < from {
        from
    } else if now < often_until {
        (now + LOOK_EVERY).min(often_until)
    } else {
        now + HOUR
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 2026-11-10T00:00:00Z, 01:00 in Berlin.
    const T0: i64 = 1_794_268_800_000;

    /// An answer in the shape Energy-Charts gave on 2026-11-10
    /// (`/v2/price?bzn=BE&start=…&end=…`): quarter hours, today only.
    fn sample(hours: i64) -> Vec<u8> {
        let tz = TimeZone::named("Europe/Berlin").unwrap();
        let mut data = Vec::new();
        for q in 0..hours * 4 {
            let t = T0 + q * 15 * MINUTE;
            let off = tz.offset_at(t);
            let c = homesm_base::time::Civil::from_ms(t, off);
            let ts = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:00+{:02}:00",
                c.year,
                c.month,
                c.day,
                c.hour,
                c.minute,
                off / 3600
            );
            // Quarters 300, 298, 292, 296: an hour of 296.5.
            let v = [300.0, 298.0, 292.0, 296.0][(q % 4) as usize] + (q / 4) as f64;
            data.push(serde_json::json!({"timestamp": ts, "values": {"day_ahead_price": v}}));
        }
        serde_json::to_vec(&serde_json::json!({
            "schema_version": "2.0", "endpoint": "price", "country": "be", "bidding_zone": "BE",
            "timezone": "Europe/Berlin", "resolution": "PT15M", "interval_minutes": 15, "unit": "EUR / MWh",
            "generated_at": "2026-11-10T01:03:23+01:00", "available_from": "2026-11-10T01:00:00+01:00",
            "available_until": "2026-11-10T23:45:00+01:00",
            "series": [{"id": "day_ahead_price", "name": "Day-ahead spot market price"}],
            "data": data, "attributes": {},
            "license": "CC BY 4.0 (creativecommons.org/licenses/by/4.0) from Bundesnetzagentur | SMARD.de",
            "deprecated": false
        }))
        .unwrap()
    }

    fn get<'a>(v: &'a [Value], part: &str, value: &str) -> Option<&'a Data> {
        v.iter()
            .find(|(p, x, _)| p == part && *x == value)
            .and_then(|(_, _, d)| d.as_ref())
    }

    #[test]
    fn quarter_hours_are_kept_beside_the_hours() {
        let h = parse(&sample(23)).unwrap();
        assert_eq!(h.len(), 23);
        assert_eq!(
            h[0],
            Hour {
                t: T0,
                eur_mwh: 296.5,
                quarters: Some([Some(300.0), Some(298.0), Some(292.0), Some(296.0)]),
            }
        );
        assert_eq!(
            h[1],
            Hour {
                t: T0 + HOUR,
                eur_mwh: 297.5,
                quarters: Some([Some(301.0), Some(299.0), Some(293.0), Some(297.0)]),
            }
        );
        // An hour with only some of its quarters is the mean of those; the
        // quarter without a price is left out.
        let body = br#"{"unit":"EUR / MWh","series":[{"id":"day_ahead_price","name":"x"}],"data":[
            {"timestamp":"2026-11-10T01:00:00+01:00","values":{"day_ahead_price":100}},
            {"timestamp":"2026-11-10T01:15:00+01:00","values":{"day_ahead_price":null}},
            {"timestamp":"2026-11-10T01:30:00+01:00","values":{"day_ahead_price":50}},
            {"timestamp":"2026-11-10T02:00:00+01:00","values":{"day_ahead_price":-12.5}}]}"#;
        let h = parse(body).unwrap();
        assert_eq!(
            h,
            vec![
                Hour {
                    t: T0,
                    eur_mwh: 75.0,
                    quarters: Some([Some(100.0), None, Some(50.0), None]),
                },
                Hour::whole(T0 + HOUR, -12.5),
            ]
        );
        // Hourly trading: one value an hour, and no quarters.
        let body = br#"{"unit":"EUR / MWh","series":[],"data":[{"timestamp":"2026-11-10T00:00:00Z","values":{"day_ahead_price":88.1}}]}"#;
        assert_eq!(parse(body).unwrap(), vec![Hour::whole(T0, 88.1)]);
        assert!(parse(br#"{"unit":"MW","series":[],"data":[]}"#).is_err());
        assert!(parse(b"<html>").is_err());
        assert_eq!(
            message(br#"{"detail":"No data available"}"#).as_deref(),
            Some("No data available")
        );
    }

    #[test]
    fn a_person_pays_the_surcharge_and_vat() {
        // 296.5 EUR/MWh is 0.2965 EUR/kWh; with 0.12 surcharge and 22 % VAT.
        assert_eq!(for_person(296.5, 1.0, 0.12, 22.0), 0.5081);
        assert_eq!(for_person(296.5, 1.0, 0.0, 0.0), 0.2965);
        assert_eq!(for_person(-50.0, 1.0, 0.0, 20.0), -0.06);
        let h = parse(&sample(23)).unwrap();
        let euro = Pricing {
            currency: EURO,
            rate: Rate::Euro,
            surcharge: 0.12,
            vat: 22.0,
        };
        let v = values(&h, T0 + 20 * MINUTE, &euro, Parts::All);
        assert_eq!(v.len(), 3 * (HOURS as usize + 1));
        assert_eq!(get(&v, "now", "currency"), Some(&Data::Text("EUR".into())));
        assert!(get(&v, "now", "exchange_rate").is_none());
        // At 00:20 the 00:15 quarter's 298 EUR/MWh.
        assert_eq!(
            get(&v, "now", "price"),
            Some(&Data::Number(for_person(298.0, 1.0, 0.12, 22.0)))
        );
        assert_eq!(
            get(&v, "now", "starts"),
            Some(&Data::Text("2026-11-10T00:15:00.000Z".into()))
        );
        assert_eq!(
            get(&v, "hour_22", "starts"),
            Some(&Data::Text("2026-11-10T22:00:00.000Z".into()))
        );
        // Tomorrow is missing: the hours beyond today have no price.
        assert_eq!(get(&v, "hour_23", "price"), None);
        assert_eq!(get(&v, "hour_36", "starts"), None);
        assert!(covers(&h, T0 + 20 * MINUTE));
        assert!(!covers(&h, T0 + 30 * HOUR));
    }

    /// `now` follows the quarter hours: at 10:15 the 10:15 quarter's price,
    /// at 10:59 the 10:45 quarter's, and it moves at 10:15, not before;
    /// the hours ahead stay the means of their quarters, and move at the
    /// full hour only.
    #[test]
    fn now_follows_the_quarter_hours() {
        let h = parse(&sample(23)).unwrap();
        let euro = Pricing {
            currency: EURO,
            rate: Rate::Euro,
            surcharge: 0.0,
            vat: 0.0,
        };
        let ten = T0 + 10 * HOUR;
        let at = |now: i64| values(&h, now, &euro, Parts::All);
        let price = |v: &[Value], part: &str| match get(v, part, "price") {
            Some(Data::Number(n)) => *n,
            other => panic!("{part}: {other:?}"),
        };
        let starts = |v: &[Value], part: &str| match get(v, part, "starts") {
            Some(Data::Text(t)) => parse_rfc3339(t).unwrap(),
            other => panic!("{part}: {other:?}"),
        };
        // 10:00's quarters are 310, 308, 302 and 306 EUR/MWh.
        let v = at(ten + 15 * MINUTE);
        assert_eq!(price(&v, "now"), 0.308);
        assert_eq!(starts(&v, "now"), ten + 15 * MINUTE);
        let v = at(ten + 59 * MINUTE + 59_999);
        assert_eq!(price(&v, "now"), 0.306);
        assert_eq!(starts(&v, "now"), ten + 45 * MINUTE);
        // Not before 10:15.
        let v = at(ten + 15 * MINUTE - 1);
        assert_eq!(price(&v, "now"), 0.31);
        assert_eq!(starts(&v, "now"), ten);
        assert_eq!(next_change(ten), ten + 15 * MINUTE);
        assert_eq!(next_change(ten + 15 * MINUTE - 1), ten + 15 * MINUTE);
        assert_eq!(next_change(ten + 15 * MINUTE), ten + 30 * MINUTE);
        assert_eq!(next_change(ten + 50 * MINUTE), ten + HOUR);
        // hour_1 is 11:00, the mean of 311, 309, 303 and 307, all hour long.
        for minute in [0, 15, 59] {
            let v = at(ten + minute * MINUTE);
            assert_eq!(price(&v, "hour_1"), 0.3075, "{minute}");
            assert_eq!(starts(&v, "hour_1"), ten + HOUR, "{minute}");
        }
        // At a quarter within the hour only now is sent again; at the full
        // hour, or waking in a later hour, every part. Sent between moves
        // (the renewable share came), now alone while its quarter lasts,
        // every part once a full hour has come.
        let q = |m: i64| Some(ten + m * MINUTE);
        assert_eq!(moving(q(15), ten + 15 * MINUTE), Parts::Now);
        assert_eq!(moving(q(45), ten + 50 * MINUTE), Parts::Now);
        assert_eq!(moving(q(60), ten + HOUR), Parts::All);
        assert_eq!(moving(q(45), ten + HOUR + 5 * MINUTE), Parts::All);
        assert_eq!(moving(q(30), ten + 20 * MINUTE), Parts::Now);
        assert_eq!(moving(q(60), ten + HOUR + 1), Parts::All);
        assert_eq!(moving(None, ten), Parts::All);
        let v = values(&h, ten + 15 * MINUTE, &euro, Parts::Now);
        assert!(v.iter().all(|(p, _, _)| p == "now"), "{v:?}");
        assert_eq!(v.len(), 3);
        // A quarter without a price gives the hour's mean of the others.
        let gap = vec![Hour {
            t: ten,
            eur_mwh: 75.0,
            quarters: Some([Some(100.0), None, Some(50.0), None]),
        }];
        let v = values(&gap, ten + 20 * MINUTE, &euro, Parts::All);
        assert_eq!(price(&v, "now"), 0.075);
        assert_eq!(starts(&v, "now"), ten + 15 * MINUTE);
    }

    /// A zone that trades hours gives the hour's price for each of its
    /// quarters, each quarter with its own start.
    #[test]
    fn a_zone_trading_hours_gives_the_hour_for_every_quarter() {
        let ten = T0 + 10 * HOUR;
        let hours = vec![Hour::whole(ten, 88.1), Hour::whole(ten + HOUR, 90.0)];
        let euro = Pricing {
            currency: EURO,
            rate: Rate::Euro,
            surcharge: 0.0,
            vat: 0.0,
        };
        for k in 0..4 {
            let v = values(&hours, ten + k * 15 * MINUTE + MINUTE, &euro, Parts::All);
            assert_eq!(get(&v, "now", "price"), Some(&Data::Number(0.0881)), "{k}");
            assert_eq!(
                get(&v, "now", "starts"),
                Some(&Data::Text(format_rfc3339(ten + k * 15 * MINUTE))),
                "{k}"
            );
            assert_eq!(get(&v, "hour_1", "price"), Some(&Data::Number(0.09)), "{k}");
        }
        assert_eq!(hours[0].quarter(3), 88.1);
    }

    /// A cache written before quarters were kept reads as hours: each
    /// quarter has the hour's price.
    #[test]
    fn hours_kept_before_quarters_are_read() {
        let old = format!(
            r#"[{{"t":{T0},"eur_mwh":296.5}},{{"t":{},"eur_mwh":297.5}}]"#,
            T0 + HOUR
        );
        let hours: Vec<Hour> = serde_json::from_str(&old).unwrap();
        assert_eq!(hours, vec![Hour::whole(T0, 296.5), Hour::whole(T0 + HOUR, 297.5)]);
        let euro = Pricing {
            currency: EURO,
            rate: Rate::Euro,
            surcharge: 0.0,
            vat: 0.0,
        };
        let v = values(&hours, T0 + 50 * MINUTE, &euro, Parts::All);
        assert_eq!(get(&v, "now", "price"), Some(&Data::Number(0.2965)));
        // Kept again with their quarters, and read back the same.
        let new = parse(&sample(2)).unwrap();
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains(r#""quarters":[300.0,298.0,292.0,296.0]"#), "{text}");
        assert_eq!(serde_json::from_str::<Vec<Hour>>(&text).unwrap(), new);
        // An hour of one value is kept as before.
        let whole = serde_json::to_string(&Hour::whole(T0, 1.0)).unwrap();
        assert!(!whole.contains("quarters"), "{whole}");
    }

    /// A bill in kroner: each hour at the ECB's rate of its day, or of the
    /// newest day before when its own is not out; at a typed rate; and
    /// without a rate yet, no price, the currency still said.
    #[test]
    fn a_price_in_another_currency_is_converted() {
        let h = parse(&sample(23)).unwrap();
        let now = T0 + 20 * MINUTE;
        let day = |d: &str, dkk: f64| rates::Day {
            day: d.into(),
            rates: [("DKK".to_owned(), dkk)].into(),
        };
        let kept = vec![day("2026-11-09", 7.46), day("2026-11-10", 7.4737)];
        let dkk = |rate| Pricing {
            currency: "DKK",
            rate,
            surcharge: 0.15,
            vat: 25.0,
        };
        // 296.5 EUR/MWh: (0.2965 × 7.4737 + 0.15) × 1.25; now, at 00:20,
        // is the 00:15 quarter's 298.
        let v = values(&h, now, &dkk(Rate::Ecb(&kept)), Parts::All);
        assert_eq!(for_person(296.5, 7.4737, 0.15, 25.0), 2.9574);
        assert_eq!(
            get(&v, "now", "price"),
            Some(&Data::Number(for_person(298.0, 7.4737, 0.15, 25.0)))
        );
        assert_eq!(get(&v, "now", "currency"), Some(&Data::Text("DKK".into())));
        assert_eq!(get(&v, "now", "exchange_rate"), Some(&Data::Number(7.4737)));
        assert_eq!(
            get(&v, "now", "exchange_rate_day"),
            Some(&Data::Text("2026-11-10".into()))
        );
        assert_eq!(v.len(), 5 * (HOURS as usize + 1));
        // The day's own rate not out yet: the day before's.
        let v = values(&h, now, &dkk(Rate::Ecb(&kept[..1])), Parts::All);
        assert_eq!(
            get(&v, "now", "price"),
            Some(&Data::Number(for_person(298.0, 7.46, 0.15, 25.0)))
        );
        assert_eq!(
            get(&v, "now", "exchange_rate_day"),
            Some(&Data::Text("2026-11-09".into()))
        );
        // A typed rate, with no day.
        let typed = dkk(Rate::Typed(7.45));
        let v = values(&h, now, &typed, Parts::All);
        assert_eq!(
            get(&v, "hour_2", "price"),
            Some(&Data::Number(for_person(298.5, 7.45, 0.15, 25.0)))
        );
        assert_eq!(get(&v, "now", "exchange_rate"), Some(&Data::Number(7.45)));
        assert!(!v.iter().any(|(_, x, _)| *x == "exchange_rate_day"));
        assert_eq!(typed.part_values(), ["starts", "currency", "exchange_rate"]);
        // No rate read yet: no price, the currency still said.
        let v = values(&h, now, &dkk(Rate::Ecb(&[])), Parts::All);
        assert_eq!(get(&v, "now", "price"), None);
        assert_eq!(get(&v, "now", "exchange_rate"), None);
        assert_eq!(get(&v, "now", "currency"), Some(&Data::Text("DKK".into())));
    }

    #[test]
    fn tomorrow_is_looked_for_after_one() {
        let berlin = market_zone();
        let today = berlin.local_day(T0);
        let at = |day: i64, h: u32, m: u32| berlin.at_day_time(day, h * 3600 + m * 60);
        let only_today = parse(&sample(23)).unwrap();
        // At 01:20 the next look is at 13:00 …
        assert_eq!(next_ask(&only_today, T0 + 20 * MINUTE), at(today, 13, 0));
        // … then every 15 minutes to 15:00, then hourly.
        let hours: Vec<Hour> = (0..23).map(|k| Hour::whole(T0 + k * HOUR, 1.0)).collect();
        assert_eq!(next_ask(&hours, at(today, 13, 5)), at(today, 13, 20));
        assert_eq!(next_ask(&hours, at(today, 14, 50)), at(today, 15, 0));
        assert_eq!(next_ask(&hours, at(today, 16, 0)), at(today, 17, 0));
        // With tomorrow's last hour there, not before tomorrow's 13:00.
        let full: Vec<Hour> = (0..47).map(|k| Hour::whole(T0 + k * HOUR, 1.0)).collect();
        assert_eq!(next_ask(&full, at(today, 14, 0)), at(today + 1, 13, 0));
        // Nothing for now: in an hour.
        assert_eq!(next_ask(&[], T0), T0 + HOUR);
        // Merging keeps the hour before now and replaces what is new.
        let merged = merge(&full, vec![Hour::whole(T0 + 2 * HOUR, 9.0)], T0 + 3 * HOUR);
        assert_eq!(merged[0].t, T0 + 2 * HOUR);
        assert_eq!(merged[0].eur_mwh, 9.0);
        assert_eq!(merged.len(), 45);
    }

    #[test]
    fn zones_and_the_address() {
        assert_eq!(zone_from("Austria (AT)"), Some("AT"));
        assert_eq!(zone_from("de-lu"), Some("DE-LU"));
        assert_eq!(zone_from("Italy, north (IT-North)"), Some("IT-North"));
        assert_eq!(zone_from("ES"), None, "not under CC BY 4.0");
        assert_eq!(
            path("BE", T0 + 20 * MINUTE),
            "/v2/price?bzn=BE&start=1794268800&end=1794441600"
        );
        assert_eq!(parts().len(), 37);
        assert_eq!(parts()[36].0, "hour_36");
    }
}
