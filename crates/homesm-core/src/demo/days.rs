//! Which kind of day a day of the demo's home is: a school day, a work day
//! or a free one, by what the home itself knows, its public holidays and its
//! school holidays. A story's moments are left out by it (story.rs, `on`),
//! and its past is written by it (past.rs), so that both tell the same day.

use std::collections::BTreeMap;

use homesm_base::time::{civil_from_days, days_from_civil, days_in_month, weekday};
use homesm_holidays::{Area, Document};
use homesm_rules::DayType;
use serde_json::json;

use super::story::{NoSchool, On};
use super::when::{month_day, within};
use crate::automation::calendar::types_of_holiday;
use crate::core::Core;
use crate::marketplace::package::{hex, sha256};

/// What a day is in a home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    /// Monday to Friday, and no public holiday.
    pub work: bool,
    /// A work day outside the school holidays.
    pub school: bool,
}

/// What the day `day` (days since 1970) is in `home`.
pub fn kind(core: &Core, home: &str, day: i64) -> Kind {
    let zone = core.home_time_zone(home).name.clone();
    let area = core.holidays.area_of(home, None, &zone);
    let is = |find: &dyn Fn(&Area) -> bool| area.as_ref().is_some_and(find);
    let store = &core.holidays.store;
    let free = is(&|a| store.peek(a.country()).is_some_and(|doc| public(&doc, a, day)));
    let off = is(&|a| {
        store
            .school_doc(a.country())
            .is_some_and(|doc| !homesm_holidays::school_between(&doc, &a.id, day, day).is_empty())
    });
    let work = (1..=5).contains(&weekday(day)) && !free;
    Kind {
        work,
        school: work && !off,
    }
}

/// Whether a day is a public holiday, as the home's rules have it.
fn public(doc: &Document, area: &Area, day: i64) -> bool {
    homesm_holidays::days_between(doc, area, day, day)
        .iter()
        .any(|d| types_of_holiday(d) == Some(DayType::PublicHoliday))
}

/// Whether a moment for `on` happens on the day `day` of `home`.
pub(super) fn on(core: &Core, home: &str, on: &On, day: i64) -> bool {
    holds(on, day, || kind(core, home, day))
}

/// The same, of a day whose kind is `kind`.
fn holds(on: &On, day: i64, kind: impl Fn() -> Kind) -> bool {
    match on {
        On::Weekdays(days) => days.contains(&weekday(day)),
        On::Days(from, to) => {
            let (_, m, d) = civil_from_days(day);
            within(from, to, &(m, d))
        }
        On::School => kind().school,
        On::NoSchool => !kind().school,
        On::Work => kind().work,
        On::Free => !kind().work,
    }
}

/// The story's school holidays take the place of those built in for the
/// country the home's holidays are of, for the years around `today`: kept in
/// the data folder, so that a restart finds them (holidays.rs, `new`). The
/// calendar's school layer, the day type `school_holiday` and the rules then
/// say what the story's moments go by, in a home whose setting takes school
/// holidays in.
pub(super) fn install(core: &Core, home: &str, all: &[NoSchool], today: i64) -> Result<(), String> {
    if all.is_empty() {
        return Ok(());
    }
    let zone = core.home_time_zone(home).name.clone();
    let area = core
        .holidays
        .area_of(home, None, &zone)
        .ok_or_else(|| format!("no_school: HomeSM knows no country for the time zone {zone}"))?;
    let text = document(area.country(), all, today)?;
    let doc = Document::parse(&text).map_err(|e| format!("no_school: {}", e.0))?;
    let file = core.cfg.data_dir.join(crate::holidays::DEMO_SCHOOL);
    std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    core.holidays.store.set_school(doc);
    Ok(())
}

/// The document (contracts/schemas/holidays.schema.json) of a story's school
/// holidays, from two years before `today` to the end of the next.
fn document(country: &str, all: &[NoSchool], today: i64) -> Result<String, String> {
    let (year, _, _) = civil_from_days(today);
    let iso = |day: i64| {
        let (y, m, d) = civil_from_days(day);
        format!("{y:04}-{m:02}-{d:02}")
    };
    let mut periods = BTreeMap::new();
    for y in year - 2..=year + 1 {
        for n in all {
            let (Some((fm, fd)), Some((tm, td))) = (month_day(&n.from), month_day(&n.to)) else {
                return Err(format!("no_school: {:?} has no days", n.name));
            };
            let day = |y: i64, m: u32, d: u32| days_from_civil(y, m, d.min(days_in_month(y, m)));
            let from = day(y, fm, fd);
            // Over New Year when it ends before it begins.
            let to = day(if (tm, td) < (fm, fd) { y + 1 } else { y }, tm, td);
            periods.insert(
                (from, to),
                json!({
                    "from": iso(from), "until": iso(to), "areas": [country], "kind": "school",
                    "name": { "en": n.name },
                }),
            );
        }
    }
    let periods: Vec<_> = periods.into_values().collect();
    let written = serde_json::to_string(&periods).map_err(|e| e.to_string())?;
    Ok(json!({
        "format": 1,
        "kind": "school_holidays",
        "country": country,
        "updated": iso(today),
        "source": {
            "path": "demo/story.json",
            "sha256": hex(&sha256(written.as_bytes())),
        },
        "licence": "Apache-2.0",
        "notices": ["Made up for the household of HomeSM's demo: no school's calendar."],
        "languages": ["en"],
        "areas": [{ "id": country }],
        "days": [],
        "periods": periods,
        "ahead": iso(days_from_civil(year + 1, 12, 31)),
    })
    .to_string())
}

#[cfg(test)]
mod events;

#[cfg(test)]
mod tests {
    use super::*;

    /// England's holidays are bank holidays, with substitute days; other
    /// countries' are public ones. Days people only remember are worked.
    #[test]
    fn a_day_is_free_when_the_rules_call_it_a_public_holiday() {
        let store = homesm_holidays::Store::new();
        for (area, y, m, d, is) in [
            ("GB-ENG", 2026, 12, 25, true),
            // Boxing Day is on a Saturday.
            ("GB-ENG", 2026, 12, 28, true),
            ("GB-ENG", 2026, 12, 29, false),
            ("GB-ENG", 2027, 3, 29, true),
            // An observance: Mothering Sunday.
            ("GB-ENG", 2027, 3, 7, false),
            // Scotland's alone.
            ("GB-ENG", 2027, 1, 4, false),
            ("GB-SCT", 2027, 1, 4, true),
            ("NL", 2027, 4, 27, true),
            // An observance and an optional day.
            ("NL", 2027, 3, 26, false),
            ("NL", 2027, 5, 5, false),
        ] {
            let area = Area::new(area);
            let doc = store.country(area.country()).unwrap();
            assert_eq!(
                public(&doc, &area, days_from_civil(y, m, d)),
                is,
                "{} {y}-{m}-{d}",
                area.id
            );
        }
    }

    #[test]
    fn a_storys_school_holidays_are_a_document_of_the_country() {
        let all: Vec<NoSchool> = serde_json::from_value(json!([
            { "name": "Summer holidays", "from": "07-22", "to": "08-31" },
            { "name": "New Year holidays", "from": "12-25", "to": "01-02" },
        ]))
        .unwrap();
        let today = days_from_civil(2026, 12, 30);
        let doc = homesm_holidays::Document::parse(&document("GB", &all, today).unwrap()).unwrap();
        assert!(doc.school);
        let off = |y, m, d| {
            let day = days_from_civil(y, m, d);
            homesm_holidays::school_between(&doc, "GB", day, day)
                .iter()
                .map(|p| p.name_in("en", &[]))
                .collect::<Vec<_>>()
        };
        for (y, m, d, is) in [
            (2026, 7, 21, None),
            (2026, 7, 22, Some("Summer holidays")),
            (2025, 8, 31, Some("Summer holidays")),
            (2027, 9, 1, None),
            (2026, 12, 25, Some("New Year holidays")),
            (2027, 1, 2, Some("New Year holidays")),
            (2027, 1, 3, None),
            (2026, 1, 1, Some("New Year holidays")),
            (2027, 12, 31, Some("New Year holidays")),
        ] {
            assert_eq!(off(y, m, d), is.into_iter().collect::<Vec<_>>(), "{y}-{m}-{d}");
        }
    }
}
