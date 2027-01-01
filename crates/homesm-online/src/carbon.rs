//! Electricity Maps: the carbon intensity of the grid's electricity now,
//! for a zone (a country or a part of one), with the person's own API key,
//! and from its power breakdown the shares of that electricity that are
//! fossil-free and renewable.

use homesm_base::time::HOUR;
use serde::{Deserialize, Serialize};

/// The largest answer taken (an intensity is about 300 bytes, a power
/// breakdown about 2 KiB).
pub const BODY_LIMIT: usize = 16 * 1024;
pub const CAPABILITY: &str = "carbon_intensity";
/// The shares' capability, on the same part.
pub const MIX: &str = "grid_mix";
/// What a key that does not include the power breakdown is told.
pub const NOT_IN_KEY: &str = "The key does not include the power breakdown";
/// The header the key travels in.
pub const KEY_HEADER: &str = "auth-token";

/// The latest figure for a zone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Latest {
    pub zone: String,
    /// Grams of CO₂ equivalent per kilowatt-hour.
    pub intensity: f64,
    /// The hour it is for.
    pub at: Option<i64>,
}

#[derive(Deserialize)]
struct Doc {
    zone: Option<String>,
    #[serde(rename = "carbonIntensity")]
    carbon_intensity: Option<f64>,
    datetime: Option<String>,
}

/// A zone as Electricity Maps names it: `BE`, `DE`, `US-CAL-CISO`, `DK-DK1`.
pub fn valid_zone(z: &str) -> bool {
    (1..=40).contains(&z.len())
        && z.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

pub fn path_for_zone(zone: &str) -> String {
    format!("/v3/carbon-intensity/latest?zone={zone}")
}

/// The power breakdown's address, asked with the same key and header.
pub fn breakdown_path(zone: &str) -> String {
    format!("/v3/power-breakdown/latest?zone={zone}")
}

/// The address for finding a place's zone: the location rounded to two
/// decimals (about a kilometre), enough to know the zone.
pub fn path_for_place(latitude: f64, longitude: f64) -> String {
    format!("/v3/carbon-intensity/latest?lat={latitude:.2}&lon={longitude:.2}")
}

pub fn parse(body: &[u8]) -> Result<Latest, String> {
    let d: Doc = serde_json::from_slice(body).map_err(|e| format!("the answer cannot be read: {e}"))?;
    let zone = d
        .zone
        .filter(|z| valid_zone(z))
        .ok_or("the answer names no zone")?;
    let intensity = d
        .carbon_intensity
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or("the answer holds no carbon intensity")?;
    Ok(Latest {
        zone,
        intensity,
        at: d.datetime.as_deref().and_then(homesm_base::time::parse_rfc3339),
    })
}

/// The shares of the grid's electricity, in percent, from the power
/// breakdown: a share the answer does not give is none, never 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mix {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fossil_free: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewable: Option<f64>,
    /// When it was taken, milliseconds since 1970.
    pub taken: i64,
}

#[derive(Deserialize)]
struct Breakdown {
    #[serde(rename = "fossilFreePercentage")]
    fossil_free: Option<serde_json::Value>,
    #[serde(rename = "renewablePercentage")]
    renewable: Option<serde_json::Value>,
}

/// A share as the answer gives it: a number from 0 to 100, to whole
/// percent (the contract's decimals), else none.
fn share(v: Option<serde_json::Value>) -> Option<f64> {
    v?.as_f64()
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        .map(f64::round)
}

/// Reads a power breakdown taken at `taken`.
pub fn parse_breakdown(body: &[u8], taken: i64) -> Result<Mix, String> {
    let b: Breakdown =
        serde_json::from_slice(body).map_err(|e| format!("the power breakdown cannot be read: {e}"))?;
    Ok(Mix {
        fossil_free: share(b.fossil_free),
        renewable: share(b.renewable),
        taken,
    })
}

/// What a power breakdown's answer does to the shares.
#[derive(Debug, Clone, PartialEq)]
pub enum MixOutcome {
    /// The shares, to keep.
    Got(Mix),
    /// No shares (they are not known): asked again after this long, with
    /// what the health says.
    Dropped(String, i64),
    /// The shares as they were, with what the health says: asked again
    /// after this long, or with the next intensity when none.
    Kept(String, Option<i64>),
}

/// The power breakdown's answer, beside an intensity that worked: a key
/// that is refused for it (401, 403) or a zone it has no breakdown for
/// (400, 404) drops the shares for six hours (`refused`); 429 waits as
/// asked; anything else keeps the shares and asks with the next intensity.
/// `retry_after` is the wait a 429 asked for.
pub fn mix_outcome(
    status: Result<(u16, &[u8]), String>,
    taken: i64,
    refused: i64,
    retry_after: Option<i64>,
) -> MixOutcome {
    let (status, body) = match status {
        Ok(r) => r,
        Err(e) => {
            return MixOutcome::Kept(
                format!("Electricity Maps cannot be reached for the power breakdown: {e}"),
                None,
            );
        }
    };
    match status {
        200 => match parse_breakdown(body, taken) {
            Ok(m) => MixOutcome::Got(m),
            Err(e) => MixOutcome::Kept(format!("Electricity Maps: {e}"), None),
        },
        401 | 403 => MixOutcome::Dropped(format!("{NOT_IN_KEY} (HTTP {status})"), refused),
        400 | 404 => MixOutcome::Dropped(
            "Electricity Maps has no power breakdown for this zone".into(),
            refused,
        ),
        429 => MixOutcome::Kept(
            "Electricity Maps asks for fewer requests (429)".into(),
            Some(retry_after.unwrap_or(HOUR)),
        ),
        s => MixOutcome::Kept(
            format!("Electricity Maps answered HTTP {s} for the power breakdown"),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A power breakdown in the shape Electricity Maps documents for
    /// `/v3/power-breakdown/latest` (its figures made up).
    const BREAKDOWN: &[u8] = br#"{"zone":"DE","datetime":"2026-11-28T12:00:00.000Z","updatedAt":"2026-11-28T12:41:07.001Z","createdAt":"2026-11-25T12:45:31.000Z",
        "powerConsumptionBreakdown":{"nuclear":0,"geothermal":2,"biomass":4102,"coal":9210,"wind":21045,"solar":3001,"hydro":1210,"gas":7115,"oil":301,"unknown":402,"hydro discharge":398,"battery discharge":12},
        "powerProductionBreakdown":{"nuclear":null,"geothermal":2,"biomass":4120,"coal":9411,"wind":22003,"solar":3010,"hydro":1003,"gas":7004,"oil":310,"unknown":410,"hydro discharge":220,"battery discharge":null},
        "powerImportBreakdown":{"FR":2400},"powerExportBreakdown":{"PL":1300},
        "fossilFreePercentage":63,"renewablePercentage":51,"powerConsumptionTotal":46798,"powerProductionTotal":47503,"powerImportTotal":2400,"powerExportTotal":3105,
        "isEstimated":false,"estimationMethod":null}"#;

    #[test]
    fn the_power_breakdown_gives_the_shares() {
        let m = parse_breakdown(BREAKDOWN, 5).unwrap();
        assert_eq!(
            m,
            Mix {
                fossil_free: Some(63.0),
                renewable: Some(51.0),
                taken: 5
            }
        );
        // A share missing, null or not a share gives none, never 0.
        let text = String::from_utf8_lossy(BREAKDOWN);
        for (missing, other) in [
            (text.replace("\"fossilFreePercentage\":63,", ""), Some(51.0)),
            (
                text.replace("\"fossilFreePercentage\":63", "\"fossilFreePercentage\":null"),
                Some(51.0),
            ),
            (
                text.replace("\"fossilFreePercentage\":63", "\"fossilFreePercentage\":\"63\""),
                Some(51.0),
            ),
            (
                text.replace("\"fossilFreePercentage\":63", "\"fossilFreePercentage\":140"),
                Some(51.0),
            ),
        ] {
            let m = parse_breakdown(missing.as_bytes(), 0).unwrap();
            assert_eq!((m.fossil_free, m.renewable), (None, other), "{missing}");
        }
        // To whole percent, as the contract's decimals say.
        let m = parse_breakdown(br#"{"fossilFreePercentage":63.4,"renewablePercentage":50.6}"#, 0).unwrap();
        assert_eq!((m.fossil_free, m.renewable), (Some(63.0), Some(51.0)));
        let m = parse_breakdown(br#"{"zone":"DE"}"#, 0).unwrap();
        assert_eq!((m.fossil_free, m.renewable), (None, None));
        assert!(parse_breakdown(b"<html>", 0).is_err());
        assert_eq!(breakdown_path("DE"), "/v3/power-breakdown/latest?zone=DE");
    }

    /// The key refused for the breakdown alone: no shares, six hours, the
    /// health line; other failures keep the shares.
    #[test]
    fn a_key_without_the_breakdown_drops_the_shares_for_six_hours() {
        let six = 6 * HOUR;
        for status in [401, 403] {
            match mix_outcome(Ok((status, b"{}")), 0, six, None) {
                MixOutcome::Dropped(why, wait) => {
                    assert!(why.starts_with(NOT_IN_KEY), "{why}");
                    assert_eq!(wait, six);
                }
                other => panic!("{status}: {other:?}"),
            }
        }
        assert!(matches!(mix_outcome(Ok((404, b"")), 0, six, None), MixOutcome::Dropped(_, w) if w == six));
        assert!(matches!(
            mix_outcome(Ok((200, BREAKDOWN)), 0, six, None),
            MixOutcome::Got(_)
        ));
        assert_eq!(
            mix_outcome(Ok((429, b"")), 0, six, Some(120_000)),
            MixOutcome::Kept(
                "Electricity Maps asks for fewer requests (429)".into(),
                Some(120_000)
            )
        );
        assert!(matches!(
            mix_outcome(Ok((500, b"")), 0, six, None),
            MixOutcome::Kept(_, None)
        ));
        assert!(matches!(
            mix_outcome(Ok((200, b"<html>")), 0, six, None),
            MixOutcome::Kept(_, None)
        ));
        assert!(matches!(
            mix_outcome(Err("timed out".into()), 0, six, None),
            MixOutcome::Kept(_, None)
        ));
    }

    #[test]
    fn answers() {
        let body = br#"{"zone":"BE","carbonIntensity":254,"datetime":"2026-11-07T20:00:00.000Z","updatedAt":"2026-11-07T20:43:12.311Z","createdAt":"2026-11-04T20:46:01.000Z","emissionFactorType":"lifecycle","isEstimated":true,"estimationMethod":"TIME_SLICER_AVERAGE"}"#;
        let l = parse(body).unwrap();
        assert_eq!((l.zone.as_str(), l.intensity), ("BE", 254.0));
        assert_eq!(l.at, homesm_base::time::parse_rfc3339("2026-11-07T20:00:00Z"));
        assert!(parse(br#"{"error":"Invalid authentication"}"#).is_err());
        assert!(parse(br#"{"zone":"si; drop","carbonIntensity":1}"#).is_err());
        assert!(valid_zone("US-CAL-CISO") && !valid_zone("") && !valid_zone("a/b"));
        assert_eq!(
            path_for_place(51.5169, -0.1342),
            "/v3/carbon-intensity/latest?lat=51.52&lon=-0.13"
        );
    }
}
