//! Holidays as data (docs/contracts/holidays.md). Each country's holidays are
//! a compiled document, `holidays.schema.json`: its areas, its days with their
//! rules, its moves off a weekend, its transfers and its suspended periods.
//! They are built into the program (`data/`, written by
//! `tools/holidays/compile.mjs` from the files in `holidays/`, and packed by
//! `build.rs`). A country's school holidays are a document of their own
//! (`data/school/`), under ODbL-1.0. The core reads only the home's
//! countries: a document is parsed the first time it is asked for.
//!
//! Days are counted from 1970-01-01, as everywhere in HomeSM; weekdays are 0
//! Sunday to 6 Saturday.

mod doc;
mod engine;
mod packed;
mod school;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

pub use doc::{Document, Problem};
pub use engine::{counts, days_between, days_in, easter, engine_lines, iso, orthodox_easter, parse_date};
pub use packed::{
    Summary, SummaryArea, built_in_countries, built_in_json, built_in_school_json, is_built_in,
    school_summaries, summaries,
};
pub use school::{SchoolPeriod, school_between, school_on};

/// The kinds that count as days off in an area when nobody set them: the
/// nearest area's above it that says, else the country's.
pub fn default_kinds(doc: &Document, area: &str) -> Vec<Kind> {
    match doc.area(area) {
        Some(def) => engine::default_kinds(doc, &engine::chain(doc, &def.id)).to_vec(),
        None => doc.days_off.clone(),
    }
}

/// The longest compiled document that is read: 1 MiB.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
/// The years the engine computes; the API asks within 1990 to 2100.
pub const FIRST_YEAR: i32 = 1900;
pub const LAST_YEAR: i32 = 2199;

/// A day as the core counts it: days since 1970-01-01.
pub type Date = i64;

/// Names per language: `en`, `de`, ...
pub type Names = BTreeMap<String, String>;

/// What kind of day a holiday is (docs/contracts/holidays.md, "Kinds and days off").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Public,
    Bank,
    Government,
    School,
    Optional,
    Observance,
    Local,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Public,
        Kind::Bank,
        Kind::Government,
        Kind::School,
        Kind::Optional,
        Kind::Observance,
        Kind::Local,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Public => "public",
            Kind::Bank => "bank",
            Kind::Government => "government",
            Kind::School => "school",
            Kind::Optional => "optional",
            Kind::Observance => "observance",
            Kind::Local => "local",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// A half day: free from a time of day, or until one, in minutes after midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    From(u32),
    Until(u32),
}

/// Where the holidays are asked for, as a home or a person holds it: an
/// area (`GB-SCT`, an alias such as `BY`, `US-FL:12033`) and the kinds that
/// count as days off there; `None`: the area's defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Area {
    pub id: String,
    pub kinds: Option<Vec<Kind>>,
}

impl Area {
    pub fn new(id: impl Into<String>) -> Area {
        Area {
            id: id.into(),
            kinds: None,
        }
    }

    /// The country of the area: its first two letters.
    pub fn country(&self) -> &str {
        self.id.get(..2).unwrap_or("")
    }
}

/// One holiday of an area on a date.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: Date,
    /// The day's id in its country's file; a day moved off a weekend is
    /// `<id>.observed`, a transfer's day off `transfer_YYYYMMDD`.
    pub id: Arc<str>,
    pub country: Arc<str>,
    /// The area of the file that names it.
    pub area: Arc<str>,
    pub kind: Kind,
    /// For a government day: whose offices close.
    pub who: Option<Arc<str>>,
    pub part: Option<Part>,
    pub names: Arc<Names>,
    pub note: Option<Arc<Names>>,
    pub source: Option<Arc<str>>,
    /// A day off under the area's kinds (its defaults, or the setting).
    pub off: bool,
    /// In a suspended period: named and worked.
    pub suspended: bool,
    /// For a day moved off a weekend, the day it fell on.
    pub observed_from: Option<Date>,
    /// Its date is an estimate, not yet confirmed.
    pub estimated: bool,
}

impl Day {
    /// Its name in a language, else in English, else in the country's languages.
    pub fn name_in(&self, lang: &str, languages: &[String]) -> String {
        name_in(&self.names, lang, languages)
    }
}

/// A name in a language, given by its tag (`de`, `de-AT`, `sr-Latn`), else in
/// English, else in the country's languages, else any. The documents name a
/// language by its first part alone and write Norwegian `no`; their Serbian
/// is in either script, and one asked for in Latin letters is written in them.
pub fn name_in(names: &Names, lang: &str, languages: &[String]) -> String {
    let first = lang.split('-').next().unwrap_or_default();
    let own = names
        .get(lang)
        .or_else(|| names.get(first))
        .or_else(|| match first {
            "nb" | "nn" => names.get("no"),
            _ => None,
        });
    if let Some(own) = own {
        return if lang.starts_with("sr-Latn") {
            latin(own)
        } else {
            own.clone()
        };
    }
    std::iter::once("en")
        .chain(languages.iter().map(String::as_str))
        .find_map(|l| names.get(l))
        .or_else(|| names.values().next())
        .cloned()
        .unwrap_or_default()
}

/// Serbian in Latin letters: each Cyrillic letter has its own.
fn latin(text: &str) -> String {
    const CYRILLIC: &str = "абвгдђежзијклљмнњопрстћуфхцчџш";
    const LATIN: [&str; 30] = [
        "a", "b", "v", "g", "d", "đ", "e", "ž", "z", "i", "j", "k", "l", "lj", "m", "n", "nj", "o", "p", "r",
        "s", "t", "ć", "u", "f", "h", "c", "č", "dž", "š",
    ];
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let small = c.to_lowercase().next().unwrap_or(c);
        let Some((_, l)) = CYRILLIC.chars().zip(LATIN).find(|(x, _)| *x == small) else {
            out.push(c);
            continue;
        };
        let mut letters = l.chars();
        if small != c {
            out.extend(letters.next().into_iter().flat_map(char::to_uppercase));
        }
        out.extend(letters);
    }
    out
}

/// What the core and the rules ask of holidays.
pub trait Holidays {
    /// The holiday of an area on a date, if it has one: a day off before a
    /// half day before a day only named.
    fn day(&self, area: &Area, date: Date) -> Option<Day>;
    /// The holidays of an area that fall in a year, in date order.
    fn days(&self, area: &Area, year: i32) -> Vec<Day>;
    /// Every holiday of an area on a date.
    fn on(&self, area: &Area, date: Date) -> Vec<Day> {
        let y = homesm_base::time::civil_from_days(date).0;
        self.days(area, i32::try_from(y).unwrap_or(0))
            .into_iter()
            .filter(|d| d.date == date)
            .collect()
    }
    /// Whether a transfer makes a weekend day of the area a workday.
    fn worked(&self, area: &Area, date: Date) -> bool;
    /// The school holidays a date of an area falls in, where its country's
    /// are known: the period of the area or of one above it. Whether it is a
    /// day off is the setting's (`Kind::School` among its kinds).
    fn school(&self, _area: &Area, _date: Date) -> Option<SchoolPeriod> {
        None
    }
}

/// The most significant of a date's holidays: a day off, then a half day off,
/// then one named.
pub fn first_of(days: Vec<Day>) -> Option<Day> {
    days.into_iter().min_by_key(|d| match (d.off, d.part.is_some()) {
        (true, false) => 0,
        (true, true) => 1,
        _ => 2,
    })
}

/// The holidays a home reads: the countries parsed so far. A country is
/// parsed on first use and kept.
#[derive(Default)]
pub struct Store {
    parsed: Mutex<HashMap<String, Arc<Document>>>,
    /// Each country's school holidays.
    school: Mutex<HashMap<String, Arc<Document>>>,
}

/// A country's document of `held`, else the built-in one `read` gives,
/// which is kept in `held` with `keep`.
fn held_or_read(
    held: &Mutex<HashMap<String, Arc<Document>>>,
    country: &str,
    read: fn(&str) -> Option<String>,
    keep: bool,
) -> Option<Arc<Document>> {
    let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(doc) = held.get(country) {
        return Some(doc.clone());
    }
    let doc = Arc::new(Document::parse(&read(country)?).ok()?);
    if keep {
        held.insert(country.to_owned(), doc.clone());
    }
    Some(doc)
}

impl Store {
    pub fn new() -> Store {
        Store::default()
    }

    /// A country's document, kept from then on; `None` for a country HomeSM
    /// has nothing of.
    pub fn country(&self, country: &str) -> Option<Arc<Document>> {
        held_or_read(&self.parsed, country, built_in_json, true)
    }

    /// A country's document, read for a moment: looking at a country leaves
    /// only the home's kept.
    pub fn peek(&self, country: &str) -> Option<Arc<Document>> {
        held_or_read(&self.parsed, country, built_in_json, false)
    }

    /// The area's id in a country by its code or an alias (`BY` in `DE` is
    /// `DE-BY`); `None` when the country has no such area.
    pub fn area_id(&self, country: &str, code: &str) -> Option<String> {
        let doc = self.country(country)?;
        let full = if code.len() <= 3 && !code.contains('-') && code != country {
            format!("{country}-{code}")
        } else {
            code.to_owned()
        };
        doc.area(&full)
            .or_else(|| doc.area(code))
            .map(|a| a.id.to_string())
    }

    /// A country's school holidays, kept from then on; `None` where HomeSM
    /// has none of it.
    pub fn school_doc(&self, country: &str) -> Option<Arc<Document>> {
        held_or_read(&self.school, country, built_in_school_json, true)
    }

    /// A country's school holidays, read for a moment.
    pub fn peek_school(&self, country: &str) -> Option<Arc<Document>> {
        held_or_read(&self.school, country, built_in_school_json, false)
    }

    /// Takes a document in place of its country's school holidays: a demo's
    /// household has its own.
    pub fn set_school(&self, doc: Document) {
        self.school
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(doc.country.clone(), Arc::new(doc));
    }

    /// The area's id in a country's school holidays by its code; `None`
    /// when they have no such area, or HomeSM has none of the country.
    pub fn school_area_id(&self, country: &str, code: &str) -> Option<String> {
        self.school_doc(country)?.area(code).map(|a| a.id.to_string())
    }

    /// Whether a day is one of the area's weekend: the days of the week its
    /// country, or the area itself, says nobody works; Saturday and Sunday
    /// for a country without data.
    pub fn is_weekend(&self, area: &Area, date: Date) -> bool {
        let wd = homesm_base::time::weekday(date);
        self.country(area.country()).map_or(matches!(wd, 0 | 6), |doc| {
            engine::weekend(&doc, &engine::chain(&doc, &area.id)).contains(&wd)
        })
    }
}

impl Holidays for Store {
    fn day(&self, area: &Area, date: Date) -> Option<Day> {
        first_of(self.on(area, date))
    }

    fn days(&self, area: &Area, year: i32) -> Vec<Day> {
        let Some(doc) = self.country(area.country()) else {
            return Vec::new();
        };
        days_in(&doc, area, year)
    }

    fn worked(&self, area: &Area, date: Date) -> bool {
        self.country(area.country())
            .is_some_and(|doc| engine::worked(&doc, area, date))
    }

    fn school(&self, area: &Area, date: Date) -> Option<SchoolPeriod> {
        let doc = self.school_doc(area.country())?;
        school_on(&doc, &area.id, date)
    }
}

#[cfg(test)]
mod tests;
