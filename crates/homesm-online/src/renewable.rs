//! Energy-Charts' renewable share of a country's load (`GET /v2/signal`):
//! for a price device, the share of the electricity used in its zone's
//! country that came from renewables, by quarter hour or by hour, from the
//! day's start to the end of Energy-Charts' forecast. It is used only while
//! the answer says it is licensed CC BY 4.0, as the prices are, and never
//! where Energy-Charts says it is its best guess from historic data
//! (`substitute`).

use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use serde::{Deserialize, Serialize};

/// The share's capability, on the price device's `now`.
pub const CAPABILITY: &str = "grid_mix";
/// The largest answer taken (two days of quarter hours are about 16 KiB).
pub const BODY_LIMIT: usize = 64 * 1024;
/// Records read from an answer: two days of quarter hours are 192.
pub const MAX_RECORDS: usize = 400;
/// An earlier record stands for now while it began at most this long ago
/// (a country whose figures come after the hour).
pub const NEWEST_WITHIN: i64 = 3 * HOUR;
/// The licence the share is used under.
const LICENCE: &str = "CC BY 4.0";

/// The country of a bidding zone, as Energy-Charts names it.
pub fn country(zone: &str) -> String {
    match zone {
        "DE-LU" => "de".into(),
        "DK1" | "DK2" => "dk".into(),
        "IT-North" => "it".into(),
        "NO2" => "no".into(),
        "SE4" => "se".into(),
        z => z.to_ascii_lowercase(),
    }
}

/// The country's name in the device's description.
pub fn country_name(country: &str) -> &'static str {
    match country {
        "at" => "Austria",
        "be" => "Belgium",
        "ch" => "Switzerland",
        "cz" => "Czechia",
        "de" => "Germany",
        "dk" => "Denmark",
        "fr" => "France",
        "hu" => "Hungary",
        "it" => "Italy",
        "nl" => "the Netherlands",
        "no" => "Norway",
        "pl" => "Poland",
        "se" => "Sweden",
        "si" => "Slovenia",
        _ => "the zone's country",
    }
}

pub fn path(country: &str) -> String {
    format!("/v2/signal?country={country}")
}

/// The shares read, by the start of their quarter hour or hour.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Series {
    /// When the answer was taken, milliseconds since 1970.
    pub taken: i64,
    /// How long each record lasts, in milliseconds (15 or 60 minutes).
    pub step: i64,
    /// Each record's start and its share in whole percent, oldest first;
    /// none Energy-Charts marked as a best guess.
    pub shares: Vec<(i64, f64)>,
    /// The last answer was Energy-Charts' best guess (`substitute`): its
    /// records are not kept, the shares are those of the answer before, and
    /// none of them stands for now as its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guess: bool,
}

/// Why an answer is not used.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// It cannot be read.
    Unreadable(String),
    /// Its data is not licensed CC BY 4.0: it is not used at all.
    NotLicensed(String),
}

#[derive(Deserialize)]
struct Doc {
    unit: Option<String>,
    interval_minutes: Option<i64>,
    #[serde(default)]
    series: Vec<SeriesInfo>,
    data: Vec<Record>,
    license: Option<String>,
    /// `substitute`: "true" when the whole answer is a best guess.
    #[serde(default)]
    attributes: serde_json::Map<String, serde_json::Value>,
}

/// Whether a `substitute` says true (`"true"` in v2's attributes, `true`
/// as a value).
fn substituted(v: Option<&serde_json::Value>) -> bool {
    match v {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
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

/// Reads an answer taken at `taken`, its shares to whole percent (the
/// contract's decimals). A share above 100 % (a country that makes more
/// from renewables than it uses) counts as 100 %; a record without one, or
/// marked `substitute`, is left out, and so is every record of an answer
/// marked so (`guess`).
pub fn parse(body: &[u8], taken: i64) -> Result<Series, Refused> {
    let doc: Doc = serde_json::from_slice(body)
        .map_err(|e| Refused::Unreadable(format!("the share cannot be read: {e}")))?;
    let licence = doc.license.unwrap_or_default();
    if !licence.trim_start().starts_with(LICENCE) {
        return Err(Refused::NotLicensed(if licence.is_empty() {
            "the answer names no licence".into()
        } else {
            format!(
                "the answer's licence is {}",
                licence.chars().take(100).collect::<String>()
            )
        }));
    }
    if doc.unit.as_deref().is_some_and(|u| u.trim() != "%") {
        return Err(Refused::Unreadable("the share is not in percent".into()));
    }
    if !doc.series.iter().any(|s| s.id == "share") {
        return Err(Refused::Unreadable("the answer holds no share".into()));
    }
    let guess = substituted(doc.attributes.get("substitute"));
    let mut shares: Vec<(i64, f64)> = doc
        .data
        .iter()
        .take(MAX_RECORDS)
        .filter(|_| !guess)
        .filter(|r| !substituted(r.values.get("substitute")))
        .filter_map(|r| {
            let t = parse_rfc3339(&r.timestamp)?;
            let v = r
                .values
                .get("share")?
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)?;
            Some((t, v.min(100.0).round()))
        })
        .collect();
    shares.sort_by_key(|(t, _)| *t);
    shares.dedup_by_key(|(t, _)| *t);
    let step = match doc.interval_minutes {
        Some(m @ 1..=60) => m * MINUTE,
        _ => shares
            .windows(2)
            .map(|w| w[1].0 - w[0].0)
            .filter(|d| (MINUTE..=HOUR).contains(d))
            .min()
            .unwrap_or(HOUR),
    };
    Ok(Series {
        taken,
        step,
        shares,
        guess,
    })
}

/// A new answer over the shares kept: it replaces them, but for a best
/// guess, which keeps the shares before (none if there were none) and says
/// it is a guess.
pub fn merge(old: Option<Series>, new: Series) -> Series {
    match old {
        Some(o) if new.guess && new.shares.is_empty() => Series {
            taken: new.taken,
            step: o.step,
            shares: o.shares,
            guess: true,
        },
        _ => new,
    }
}

/// The share for `now`: the record that holds it, else the newest that
/// began at most three hours before (`false`: not now's own, nor is any
/// after a best guess). None when neither is there.
pub fn at(series: &Series, now: i64) -> Option<(f64, bool)> {
    let (t, v) = series.shares.iter().rev().find(|(t, _)| *t <= now)?;
    if now < t + series.step {
        Some((*v, !series.guess))
    } else if now - t <= NEWEST_WITHIN {
        Some((*v, false))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const DE: &[u8] = include_bytes!("../tests/data/energy-charts-signal-de-2026-11-28.json");
    const HOURLY: &[u8] = include_bytes!("../tests/data/energy-charts-signal-hourly-2026-11-28.json");

    fn ms(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    /// Recorded answers of 28 November 2026: Germany's by the quarter hour
    /// for the whole day, another country's by the hour up to 11:00
    /// (published after the hour), both CC BY 4.0.
    #[test]
    fn recorded_answers_are_read() {
        let de = parse(DE, 7).unwrap();
        assert_eq!((de.taken, de.step, de.shares.len()), (7, 15 * MINUTE, 96));
        assert_eq!(de.shares[0], (ms("2026-11-28T00:00:00+01:00"), 42.0));
        // To whole percent: 43.1 and 81.7 as the answer gives them.
        assert_eq!(at(&de, ms("2026-11-28T00:20:00+01:00")), Some((43.0, true)));
        assert_eq!(at(&de, ms("2026-11-28T23:59:59+01:00")), Some((82.0, true)));
        assert!(!de.guess);
        let hourly = parse(HOURLY, 7).unwrap();
        assert_eq!((hourly.step, hourly.shares.len()), (HOUR, 12));
        assert_eq!(at(&hourly, ms("2026-11-28T11:30:00+01:00")), Some((27.0, true)));
        // At 12:57 the newest is 11:00's, not now's own; after 14:00 none.
        assert_eq!(at(&hourly, ms("2026-11-28T12:57:00+01:00")), Some((27.0, false)));
        assert_eq!(at(&hourly, ms("2026-11-28T14:00:01+01:00")), None);
        // Before the first record: none.
        assert_eq!(at(&hourly, ms("2026-11-27T23:59:00+01:00")), None);
    }

    #[test]
    fn a_share_not_given_is_none_and_above_all_is_all() {
        let body = br#"{"unit":"%","interval_minutes":60,"license":"CC BY 4.0 (creativecommons.org/licenses/by/4.0), attribution: energy-charts.info",
            "series":[{"id":"share","name":"Renewable share of load"},{"id":"signal","name":"Traffic signal"}],
            "data":[{"timestamp":"2026-11-28T10:00:00+01:00","values":{"share":124.2,"signal":2}},
                    {"timestamp":"2026-11-28T11:00:00+01:00","values":{"share":null,"signal":null}}]}"#;
        let s = parse(body, 0).unwrap();
        assert_eq!(s.shares, vec![(ms("2026-11-28T10:00:00+01:00"), 100.0)]);
        // 11:00 has none: 10:00's stands for it, not as now's own.
        assert_eq!(at(&s, ms("2026-11-28T11:10:00+01:00")), Some((100.0, false)));
        // Not licensed CC BY 4.0, or no licence: not used.
        let other = String::from_utf8_lossy(body).replace("CC BY 4.0 (", "private and internal use only (");
        assert!(matches!(parse(other.as_bytes(), 0), Err(Refused::NotLicensed(_))));
        let none = String::from_utf8_lossy(body).replace("\"license\"", "\"licence_x\"");
        assert!(matches!(parse(none.as_bytes(), 0), Err(Refused::NotLicensed(_))));
        assert!(matches!(parse(b"<html>", 0), Err(Refused::Unreadable(_))));
    }

    /// Energy-Charts' best guess from historic data (`substitute`) is not
    /// used: the answer's as a whole keeps the shares before, none of them
    /// now's own; a record marked so is left out as if it were missing.
    #[test]
    fn a_best_guess_is_not_used() {
        let guess = String::from_utf8_lossy(DE).replace(r#""substitute":"false""#, r#""substitute":"true""#);
        assert_ne!(guess.as_bytes(), DE, "the recorded answer says substitute false");
        let g = parse(guess.as_bytes(), 9).unwrap();
        assert!(g.guess && g.shares.is_empty());
        let at_noon = ms("2026-11-28T12:05:00+01:00");
        // Without shares before: none.
        assert_eq!(at(&merge(None, g.clone()), at_noon), None);
        // With the answer before: its shares, not as now's own.
        let before = parse(DE, 1).unwrap();
        let own = at(&before, at_noon).unwrap();
        assert!(own.1);
        let kept = merge(Some(before), g);
        assert_eq!((kept.taken, kept.guess), (9, true));
        assert_eq!(at(&kept, at_noon), Some((own.0, false)));
        // A measured answer after it replaces the guess.
        assert!(!merge(Some(kept), parse(DE, 10).unwrap()).guess);
        // A record marked as a guess is left out: the one before stands for
        // it, not as now's own.
        let body =
            br#"{"unit":"%","interval_minutes":60,"license":"CC BY 4.0, attribution: energy-charts.info",
            "series":[{"id":"share","name":"Renewable share of load"}],"attributes":{"substitute":"false"},
            "data":[{"timestamp":"2026-11-28T10:00:00+01:00","values":{"share":30.4}},
                    {"timestamp":"2026-11-28T11:00:00+01:00","values":{"share":55.0,"substitute":true}}]}"#;
        let s = parse(body, 0).unwrap();
        assert_eq!(s.shares, vec![(ms("2026-11-28T10:00:00+01:00"), 30.0)]);
        assert_eq!(at(&s, ms("2026-11-28T11:10:00+01:00")), Some((30.0, false)));
    }

    #[test]
    fn countries_of_the_zones() {
        for (zone, c) in [
            ("DE-LU", "de"),
            ("DK1", "dk"),
            ("DK2", "dk"),
            ("IT-North", "it"),
            ("NO2", "no"),
            ("SE4", "se"),
            ("SI", "si"),
            ("CH", "ch"),
        ] {
            assert_eq!(country(zone), c, "{zone}");
        }
        for (zone, _) in crate::prices::ZONES {
            assert_ne!(country_name(&country(zone)), "the zone's country", "{zone}");
        }
        assert_eq!(path("de"), "/v2/signal?country=de");
    }
}
