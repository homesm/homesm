//! The workday helper (docs/contracts/api.md, "Workdays and holidays"):
//! whether today and tomorrow are workdays at the home, by its working days
//! of the week, the holidays of its area (its own country and region, else
//! the home's holiday area, holidays.rs), and days of its own taken off
//! (`days_off`, the household's own days) or worked (`days_on`). Its values
//! change at the home's midnight, on an exact timer.

use homesm_base::Data;
use homesm_base::time::{format_rfc3339, weekday};
use homesm_base::tz::TimeZone;
use homesm_holidays::{Area, Holidays as _};

use super::Settings;
use crate::api::ApiError;
use crate::core::Core;
use crate::hours::{day_index, day_of};

/// Days of the home's own, of each kind.
pub const MAX_OWN_DAYS: usize = 100;
/// How far ahead the next holiday is looked for, in days.
const AHEAD: i64 = 400;

fn invalid(field: impl Into<String>, msg: impl Into<String>) -> ApiError {
    ApiError::invalid(field, msg)
}

/// Checks a workday helper's settings.
pub fn check(core: &Core, s: &Settings) -> Result<(), ApiError> {
    if let Some(c) = s.country.as_deref() {
        if !homesm_holidays::is_built_in(c) {
            let known: Vec<&str> = homesm_holidays::built_in_countries().collect();
            return Err(invalid("/country", format!("one of {}", known.join(", "))));
        }
        if let Some(r) = s.region.as_deref()
            && crate::holidays::resolve(core, c, r).is_none()
        {
            return Err(invalid(
                "/region",
                "not an area of this country: GET /holidays lists them",
            ));
        }
    } else if s.region.is_some() {
        return Err(invalid("/region", "a region needs its country"));
    }
    if let Some(w) = &s.workdays
        && (w.len() > 7 || !w.iter().all(|d| day_index(d).is_some()))
    {
        return Err(invalid("/workdays", "days as mon, tue, wed, thu, fri, sat, sun"));
    }
    let mut seen = std::collections::HashSet::new();
    for (field, list) in [("days_off", &s.days_off), ("days_on", &s.days_on)] {
        let list = list.as_deref().unwrap_or(&[]);
        if list.len() > MAX_OWN_DAYS {
            return Err(invalid(format!("/{field}"), "at most 100 days"));
        }
        for (i, d) in list.iter().enumerate() {
            if day_of(d).is_none() {
                return Err(invalid(format!("/{field}/{i}"), "a date such as 2026-12-24"));
            }
            if !seen.insert(d.clone()) {
                return Err(invalid(
                    format!("/{field}/{i}"),
                    "a day taken off or worked, not both",
                ));
            }
        }
    }
    Ok(())
}

/// The area whose holidays count for the helper: its own country and
/// region with the home's kinds, else the home's holiday area.
pub fn area(core: &Core, home: &str, s: &Settings, zone: &str) -> Option<Area> {
    let home_area = core.holidays.area_of(home, None, zone);
    match s.country.as_deref() {
        Some(c) => {
            let id = match s.region.as_deref() {
                Some(r) => crate::holidays::resolve(core, c, r)?,
                None => c.to_owned(),
            };
            Some(Area {
                id,
                kinds: home_area.and_then(|a| a.kinds),
            })
        }
        None => home_area,
    }
}

/// Whether a day (days since 1970) is a workday: a half day is one.
pub fn is_workday(core: &Core, area: Option<&Area>, s: &Settings, day: i64) -> bool {
    let has = |list: &Option<Vec<String>>| {
        list.as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|d| day_of(d) == Some(day))
    };
    if has(&s.days_on) {
        return true;
    }
    if has(&s.days_off) {
        return false;
    }
    let store = &core.holidays.store;
    // A weekend day a decree makes a workday.
    if area.is_some_and(|a| store.worked(a, day)) {
        return true;
    }
    let wd = weekday(day);
    let working = match (&s.workdays, area) {
        (Some(w), _) => w.iter().any(|d| day_index(d) == Some(wd)),
        // Every day but the area's weekend.
        (None, Some(a)) => !store.is_weekend(a, day),
        (None, None) => (1..=5).contains(&wd),
    };
    working && !area.is_some_and(|a| store.on(a, day).iter().any(|h| h.off && h.part.is_none()))
}

/// The helper's values on the home's day `today`, the holidays' names in
/// `lang` (the home's language).
pub fn values(
    core: &Core,
    home: &str,
    s: &Settings,
    tz: &TimeZone,
    today: i64,
    lang: &str,
) -> Vec<(&'static str, Data)> {
    let area = area(core, home, s, &tz.name);
    let doc = area
        .as_ref()
        .and_then(|a| core.holidays.store.country(a.country()));
    let days = match (&area, &doc) {
        (Some(a), Some(doc)) => homesm_holidays::days_between(doc, a, today, today + AHEAD),
        _ => Vec::new(),
    };
    let languages = doc.as_ref().map(|d| d.languages.clone()).unwrap_or_default();
    let names = |day: i64| {
        days.iter()
            .filter(|h| h.date == day)
            .map(|h| h.name_in(lang, &languages))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut next = (Data::Text(String::new()), Data::Null);
    if let Some(h) = days.iter().find(|h| h.date > today) {
        next = (
            Data::Text(names(h.date)),
            Data::Text(format_rfc3339(tz.at_day_time(h.date, 0))),
        );
    }
    vec![
        ("today", Data::Bool(is_workday(core, area.as_ref(), s, today))),
        (
            "tomorrow",
            Data::Bool(is_workday(core, area.as_ref(), s, today + 1)),
        ),
        ("holiday", Data::Text(names(today))),
        ("next_holiday", next.0),
        ("next_holiday_on", next.1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::days_from_civil;

    fn settings(country: &str, region: Option<&str>) -> Settings {
        Settings {
            kind: "workday".into(),
            country: Some(country.into()),
            region: region.map(str::to_owned),
            ..Settings::default()
        }
    }

    #[tokio::test]
    async fn a_week_with_a_holiday_and_days_of_ones_own() {
        let home = crate::api::tests::home().await;
        let core = &home.core;
        let tz = TimeZone::named("Europe/London").unwrap();
        let mut s = settings("DE", Some("BY"));
        let a = |s: &Settings| area(core, "home", s, &tz.name);
        // Corpus Christi 2026 is a Thursday, a holiday in Bavaria.
        let thu = days_from_civil(2026, 6, 4);
        assert!(!is_workday(core, a(&s).as_ref(), &s, thu));
        assert!(is_workday(core, a(&s).as_ref(), &s, thu + 1));
        assert!(!is_workday(core, a(&s).as_ref(), &s, thu + 2));
        // The older region code and the ISO one alike.
        s.region = Some("DE-BE".into());
        assert!(is_workday(core, a(&s).as_ref(), &s, thu));
        // The Friday after taken off, and a Saturday worked.
        s.days_off = Some(vec!["2026-06-05".into()]);
        s.days_on = Some(vec!["2026-06-06".into()]);
        assert!(!is_workday(core, a(&s).as_ref(), &s, thu + 1));
        assert!(is_workday(core, a(&s).as_ref(), &s, thu + 2));
        // A week of six working days.
        s.days_on = None;
        s.workdays = Some(
            ["mon", "tue", "wed", "thu", "fri", "sat"]
                .map(String::from)
                .to_vec(),
        );
        assert!(is_workday(core, a(&s).as_ref(), &s, thu + 2));
        assert!(!is_workday(core, a(&s).as_ref(), &s, thu + 3));
        // A Saturday a decree made a workday, and the Friday off for it (Hungary, January 2026).
        let hu = settings("HU", None);
        assert!(is_workday(
            core,
            a(&hu).as_ref(),
            &hu,
            days_from_civil(2026, 1, 10)
        ));
        assert!(!is_workday(
            core,
            a(&hu).as_ref(),
            &hu,
            days_from_civil(2026, 1, 2)
        ));
    }

    #[tokio::test]
    async fn the_working_days_are_those_beside_the_areas_weekend() {
        let home = crate::api::tests::home().await;
        let core = &home.core;
        // 5 to 11 February 2027: Friday to Thursday, no holiday in either.
        let days = |s: &Settings| -> Vec<i64> {
            let area = area(core, "home", s, "Asia/Riyadh");
            let first = days_from_civil(2027, 2, 5);
            (0..7)
                .filter(|i| !is_workday(core, area.as_ref(), s, first + i))
                .collect()
        };
        assert_eq!(days(&settings("SA", None)), [0, 1]);
        assert_eq!(days(&settings("DE", None)), [1, 2]);
        // The home's own area, by its time zone, and working days of one's own.
        let mut s = Settings {
            kind: "workday".into(),
            ..Settings::default()
        };
        assert_eq!(days(&s), [0, 1]);
        s.workdays = Some(["mon", "tue", "wed", "thu", "fri"].map(String::from).to_vec());
        assert_eq!(days(&s), [1, 2]);
    }

    #[tokio::test]
    async fn its_values_and_its_checks() {
        let home = crate::api::tests::home().await;
        let core = &home.core;
        let s = settings("DE", None);
        let tz = TimeZone::named("Europe/London").unwrap();
        let day = days_from_civil(2026, 12, 24);
        let v = values(core, "home", &s, &tz, day, "de");
        assert_eq!(v[0], ("today", Data::Bool(true)));
        assert_eq!(v[1], ("tomorrow", Data::Bool(false)));
        assert_eq!(v[2], ("holiday", Data::Text(String::new())));
        assert_eq!(v[3], ("next_holiday", Data::Text("1. Weihnachtstag".into())));
        assert_eq!(
            v[4],
            ("next_holiday_on", Data::Text("2026-12-25T00:00:00.000Z".into()))
        );
        let v = values(core, "home", &s, &tz, day + 1, "en");
        assert_eq!(v[2], ("holiday", Data::Text("Christmas Day".into())));
        // A country whose holidays are suspended for now: named, worked.
        let worked = settings("UA", None);
        let v = values(core, "home", &worked, &tz, days_from_civil(2026, 8, 24), "en");
        assert_eq!(v[0], ("today", Data::Bool(true)));
        assert_eq!(v[2], ("holiday", Data::Text("Independence Day".into())));
        assert!(check(core, &settings("XX", None)).is_err());
        assert!(check(core, &settings("DE", Some("XX"))).is_err());
        assert!(check(core, &settings("AT", Some("BY"))).is_err());
        assert!(check(core, &settings("DE", Some("BY"))).is_ok());
        assert!(check(core, &settings("DE", Some("DE-BY:09761"))).is_ok());
        let mut both = settings("DE", None);
        both.days_off = Some(vec!["2026-01-02".into()]);
        both.days_on = Some(vec!["2026-01-02".into()]);
        assert!(check(core, &both).is_err());
        both.days_on = Some(vec!["2026-13-02".into()]);
        assert!(check(core, &both).is_err());
        assert!(
            check(
                core,
                &Settings {
                    kind: "workday".into(),
                    ..Settings::default()
                }
            )
            .is_ok()
        );
    }
}
