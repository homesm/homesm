//! The built-in holidays against official feeds, for the scheduled job of
//! HomeSM's own repository (.github/workflows/holiday-feeds.yml;
//! docs/contracts/holidays.md, "Checks"). It reads the feeds the job fetched
//! into the folder `HOLIDAY_FEEDS` and fails on every day the two disagree
//! on: GOV.UK's `bank-holidays.json` for the four nations of the United
//! Kingdom, OPM's federal holidays page for the United States, and the
//! German states' school holidays as the KMK publishes them (`kmk/*.ics`)
//! against the built-in school holidays of Germany. It posts nothing
//! anywhere: the job's failure tells the maintainers.
//!
//! Without `HOLIDAY_FEEDS` it is passed over (`#[ignore]`): the project's own
//! check runs with no network.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use homesm_base::time::days_from_civil;
use homesm_holidays::{
    Area, Document, built_in_json, built_in_school_json, days_between, iso, parse_date, school_between,
};

/// The days off of an area in a year, a day moved off a weekend on the day it moved to.
fn days_off(doc: &Document, area: &str, year: i64) -> BTreeSet<String> {
    let area = Area::new(area);
    let around = days_between(
        doc,
        &area,
        days_from_civil(year - 1, 12, 1),
        days_from_civil(year + 1, 1, 31),
    );
    let moved: BTreeSet<(String, i64)> = around
        .iter()
        .filter_map(|d| Some((d.id.strip_suffix(".observed")?.to_owned(), d.observed_from?)))
        .collect();
    around
        .iter()
        .filter(|d| d.off && d.part.is_none() && !moved.contains(&(d.id.to_string(), d.date)))
        .map(|d| iso(d.date))
        .filter(|d| d.starts_with(&format!("{year:04}-")))
        .collect()
}

/// Differences that are known, each with its reason: (feed, date).
const KNOWN: &[(&str, &str, &str)] = &[
    (
        "OPM",
        "2021-01-20",
        "Inauguration Day, a holiday for federal employees in and around Washington only (5 U.S.C. 6103(c)): HomeSM has it in US-DC",
    ),
    (
        "OPM",
        "2011-12-26",
        "OPM's table of 2011 prints \"Tuesday, December 26\"; 26 December 2011 was a Monday, and the page's footnote says it",
    ),
];

fn report(differences: &mut Vec<String>, what: &str, ours: &BTreeSet<String>, theirs: &BTreeSet<String>) {
    let known = |d: &str| {
        KNOWN
            .iter()
            .any(|(feed, date, _)| what.starts_with(feed) && *date == d)
    };
    for d in theirs.difference(ours).filter(|d| !known(d)) {
        differences.push(format!("{what}: the feed has {d}, HomeSM has not"));
    }
    for d in ours.difference(theirs).filter(|d| !known(d)) {
        differences.push(format!("{what}: HomeSM has {d}, the feed has not"));
    }
}

/// GOV.UK's bank holidays, by nation.
fn gov_uk(dir: &std::path::Path, differences: &mut Vec<String>) -> usize {
    let feed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("bank-holidays.json")).unwrap()).unwrap();
    let doc = Document::parse(&built_in_json("GB").unwrap()).unwrap();
    let mut years = 0;
    for (division, areas) in [
        ("england-and-wales", &["GB-ENG", "GB-WLS"][..]),
        ("scotland", &["GB-SCT"][..]),
        ("northern-ireland", &["GB-NIR"][..]),
    ] {
        let dates: BTreeSet<String> = feed[division]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["date"].as_str().map(str::to_owned))
            .collect();
        let span: BTreeSet<i64> = dates.iter().filter_map(|d| d[..4].parse().ok()).collect();
        for y in span {
            let theirs: BTreeSet<String> = dates
                .iter()
                .filter(|d| d.starts_with(&format!("{y:04}-")))
                .cloned()
                .collect();
            for area in areas {
                report(
                    differences,
                    &format!("GOV.UK {division} {y} ({area})"),
                    &days_off(&doc, area, y),
                    &theirs,
                );
                years += 1;
            }
        }
    }
    years
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// A cell of OPM's table of a year, "Friday, July 03": the date in that
/// year, or in the year before when its weekday says so (a New Year's Day
/// observed on 31 December is listed under the year it belongs to).
fn opm_date(cell: &str, year: i64) -> Option<String> {
    let (wd, rest) = cell.split_once(", ")?;
    let wd = WEEKDAYS.iter().position(|w| *w == wd.trim())?;
    let mut words = rest.split([' ', ',']).filter(|w| !w.is_empty());
    let name = words.next()?;
    let month = MONTHS.iter().position(|m| *m == name)? + 1;
    let day: u32 = words.next()?.trim_end_matches('*').parse().ok()?;
    let month = u32::try_from(month).ok()?;
    let y = [year, year - 1, year + 1]
        .into_iter()
        .find(|y| homesm_base::time::weekday(days_from_civil(*y, month, day)) as usize == wd)?;
    Some(format!("{y:04}-{month:02}-{day:02}"))
}

/// OPM's federal holidays, year by year as its page lists them.
fn opm(dir: &std::path::Path, differences: &mut Vec<String>) -> usize {
    let page = std::fs::read_to_string(dir.join("opm.html")).unwrap();
    let doc = Document::parse(&built_in_json("US").unwrap()).unwrap();
    let mut theirs: BTreeSet<String> = BTreeSet::new();
    let mut years: BTreeSet<i64> = BTreeSet::new();
    for part in page.split(" Holiday Schedule").collect::<Vec<_>>().windows(2) {
        let Some(year) = part[0]
            .get(part[0].len().saturating_sub(4)..)
            .and_then(|y| y.parse::<i64>().ok())
        else {
            continue;
        };
        // The section runs to the next table's end.
        let body = part[1].split("</table>").next().unwrap_or("");
        for cell in body.split("<td").skip(1) {
            let text = cell
                .split_once('>')
                .map_or("", |x| x.1)
                .split("</td>")
                .next()
                .unwrap_or("");
            let plain: String = text
                .split('<')
                .map(|s| s.split_once('>').map_or(s, |x| x.1))
                .collect::<String>()
                .replace("&nbsp;", " ");
            if let Some(d) = opm_date(plain.trim(), year) {
                theirs.insert(d);
                years.insert(year);
            }
        }
    }
    // Each year that has a table of its own, against the federal days.
    for &y in &years {
        let t: BTreeSet<String> = theirs
            .iter()
            .filter(|d| d.starts_with(&format!("{y:04}-")))
            .cloned()
            .collect();
        report(differences, &format!("OPM {y}"), &days_off(&doc, "US", y), &t);
    }
    years.len()
}

/// The German states as the KMK's calendars name them, each with the area
/// of the school holidays the KMK's dates are: the state's, or where there
/// are school types below it, the general schools' (Mecklenburg-
/// Vorpommern's allgemeinbildende Schulen, DE-MV:abs).
const STATES: [(&str, &str); 16] = [
    ("Baden-Württemberg", "DE-BW"),
    ("Bayern", "DE-BY"),
    ("Berlin", "DE-BE"),
    ("Brandenburg", "DE-BB"),
    ("Bremen", "DE-HB"),
    ("Hamburg", "DE-HH"),
    ("Hessen", "DE-HE"),
    ("Mecklenburg-Vorpommern", "DE-MV:abs"),
    ("Niedersachsen", "DE-NI"),
    ("Nordrhein-Westfalen", "DE-NW"),
    ("Rheinland-Pfalz", "DE-RP"),
    ("Saarland", "DE-SL"),
    ("Sachsen", "DE-SN"),
    ("Sachsen-Anhalt", "DE-ST"),
    ("Schleswig-Holstein", "DE-SH"),
    ("Thüringen", "DE-TH"),
];

/// A KMK calendar's periods: (state, first day, last day), from its
/// events' `DTSTART` and `DTEND` (the day after the last) and the state its
/// `SUMMARY` names ("Herbst - Bayern - Ferien im Schuljahr 2026/2027").
fn kmk_periods(ics: &str) -> Vec<(&'static str, String, String)> {
    let mut out = Vec::new();
    for event in ics.split("BEGIN:VEVENT").skip(1) {
        let field = |name: &str| {
            event.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                (k.split(';').next() == Some(name)).then(|| v.trim().to_owned())
            })
        };
        let day = |v: String| -> Option<i64> {
            parse_date(&format!("{}-{}-{}", v.get(..4)?, v.get(4..6)?, v.get(6..8)?))
        };
        let (Some(start), Some(end), Some(summary)) = (
            field("DTSTART").and_then(day),
            field("DTEND").and_then(day),
            field("SUMMARY"),
        ) else {
            continue;
        };
        let state = summary.split(" - ").nth(1).map(str::trim);
        if let Some((_, area)) = STATES.iter().find(|(name, _)| Some(*name) == state) {
            out.push((*area, iso(start), iso(end - 1)));
        }
    }
    out
}

/// Differences between the KMK's periods and the built-in ones that are
/// known, each with its reason: (area, first day, last day).
const KNOWN_KMK: &[(&str, &str, &str, &str)] = &[
    (
        "DE-BY",
        "2026-11-18",
        "2026-11-18",
        "Buß- und Bettag, a day without lessons in Bavaria that the KMK's calendar of holidays does not list",
    ),
    (
        "DE-BB",
        "2027-05-07",
        "2027-05-07",
        "Brandenburg's variable day off after Ascension, which each school sets and the KMK does not list",
    ),
    (
        "DE-MV:abs",
        "2026-11-26",
        "2026-11-26",
        "one of Mecklenburg-Vorpommern's additional days off (Zusätzlicher Ferientag), which the KMK does not list",
    ),
    (
        "DE-MV:abs",
        "2026-11-27",
        "2026-11-27",
        "one of Mecklenburg-Vorpommern's additional days off (Zusätzlicher Ferientag), which the KMK does not list",
    ),
    (
        "DE-SH",
        "2027-07-03",
        "2027-08-07",
        "a second summer of Schleswig-Holstein in OpenHolidays, a week shorter than the state's (to 14 August, as the KMK has it)",
    ),
];

/// The KMK's school holidays against the built-in ones: every period the KMK
/// lists must be one of ours for its state, from the same first to the same
/// last day, and every period of ours that lies within the stretch the KMK
/// lists must be one of the KMK's.
fn kmk(dir: &std::path::Path, differences: &mut Vec<String>) -> usize {
    let doc = Document::parse(&built_in_school_json("DE").unwrap()).unwrap();
    let mut theirs: Vec<(&'static str, String, String)> = Vec::new();
    for entry in std::fs::read_dir(dir.join("kmk")).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "ics") {
            theirs.extend(kmk_periods(&std::fs::read_to_string(entry.path()).unwrap()));
        }
    }
    let mut states = BTreeSet::new();
    for (_, area) in STATES {
        let listed: BTreeSet<(String, String)> = theirs
            .iter()
            .filter(|(a, _, _)| *a == area)
            .map(|(_, f, u)| (f.clone(), u.clone()))
            .collect();
        let (Some(first), Some(last)) = (
            listed.iter().map(|(f, _)| f).min(),
            listed.iter().map(|(_, u)| u).max(),
        ) else {
            continue;
        };
        states.insert(area);
        let (from, to) = (parse_date(first).unwrap(), parse_date(last).unwrap());
        let ours: BTreeSet<(String, String)> = school_between(&doc, area, from, to)
            .iter()
            .filter(|p| p.from >= from && p.until <= to)
            .map(|p| (iso(p.from), iso(p.until)))
            .collect();
        let known = |f: &str, u: &str| {
            KNOWN_KMK
                .iter()
                .any(|(a, kf, ku, _)| *a == area && *kf == f && *ku == u)
        };
        for (f, u) in listed.difference(&ours).filter(|(f, u)| !known(f, u)) {
            differences.push(format!("KMK {area}: the feed has {f} to {u}, HomeSM has not"));
        }
        for (f, u) in ours.difference(&listed).filter(|(f, u)| !known(f, u)) {
            differences.push(format!("KMK {area}: HomeSM has {f} to {u}, the feed has not"));
        }
    }
    states.len()
}

#[test]
#[ignore = "the scheduled job runs it with the feeds it fetched (HOLIDAY_FEEDS)"]
fn the_official_feeds_agree() {
    let dir = std::path::PathBuf::from(
        std::env::var("HOLIDAY_FEEDS")
            .expect("HOLIDAY_FEEDS names the folder the job fetched the feeds into"),
    );
    let mut differences = Vec::new();
    let uk = gov_uk(&dir, &mut differences);
    let us = opm(&dir, &mut differences);
    let de = kmk(&dir, &mut differences);
    println!(
        "GOV.UK: {uk} nation-years; OPM: {us} years; KMK: {de} states; {} difference(s)",
        differences.len()
    );
    for d in &differences {
        println!("  {d}");
    }
    assert!(
        differences.is_empty(),
        "the built-in holidays and the official feeds disagree"
    );
}

#[test]
fn kmk_events_read() {
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a@www.kmk.org\r\nDTSTART;VALUE=DATE:20261102\r\nDTEND;VALUE=DATE:20261107\r\n\
               SUMMARY: Herbst - Bayern - Ferien im Schuljahr 2026/2027\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270208\r\n\
               DTEND;VALUE=DATE:20270213\r\nSUMMARY: Winter - Sachsen-Anhalt - Ferien im Schuljahr 2026/2027\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(
        kmk_periods(ics),
        vec![
            ("DE-BY", "2026-11-02".to_owned(), "2026-11-06".to_owned()),
            ("DE-ST", "2027-02-08".to_owned(), "2027-02-12".to_owned())
        ]
    );
}

#[test]
fn opm_cells_read() {
    assert_eq!(opm_date("Friday, July 03", 2026).as_deref(), Some("2026-07-03"));
    assert_eq!(
        opm_date("Friday, December 31", 2022).as_deref(),
        Some("2021-12-31")
    );
    assert_eq!(
        opm_date("Monday, February 16 *", 2026).as_deref(),
        Some("2026-02-16")
    );
    assert_eq!(opm_date("Christmas Day", 2026), None);
}
