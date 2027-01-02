//! School holidays (docs/contracts/holidays.md, "School holidays"): a
//! country's periods, in a document of their own under ODbL-1.0. An area takes
//! the periods of its own and of the areas above it: a school type (DE-MV:bbs)
//! its region's (DE-MV) and its country's (DE).

use std::sync::Arc;

use crate::engine::chain;
use crate::{Date, Document, Names, name_in};

/// One stretch of school holidays.
#[derive(Debug, Clone, PartialEq)]
pub struct SchoolPeriod {
    /// The first day and the last, both counted.
    pub from: Date,
    pub until: Date,
    /// The area of the data that names it.
    pub area: Arc<str>,
    pub names: Arc<Names>,
    /// An estimate from a calendar of school weeks, until the school
    /// confirms it.
    pub estimated: bool,
    pub source: Option<Arc<str>>,
}

impl SchoolPeriod {
    /// Its name in a language, else in English, else in the country's languages.
    pub fn name_in(&self, lang: &str, languages: &[String]) -> String {
        name_in(&self.names, lang, languages)
    }
}

/// The periods of an area that overlap the days from one to another, both
/// counted, in order of their first day. An area the document does not name
/// takes those of the areas above it (the city of Augsburg, DE-BY:09761,
/// Bavaria's), and an area of another country none.
pub fn school_between(doc: &Document, area: &str, from: Date, to: Date) -> Vec<SchoolPeriod> {
    if !doc.school || area.get(..2) != Some(doc.country.as_str()) {
        return Vec::new();
    }
    let id = doc
        .area(area)
        .map_or_else(|| area.to_owned(), |a| a.id.to_string());
    let chain = chain(doc, &id);
    let mut out: Vec<SchoolPeriod> = doc
        .periods
        .iter()
        .filter(|p| p.until >= from && p.from <= to)
        .filter_map(|p| {
            let named = p.areas.iter().find(|a| chain.contains(a))?;
            Some(SchoolPeriod {
                from: p.from,
                until: p.until,
                area: named.clone(),
                names: p.name.clone(),
                estimated: p.estimated,
                source: doc.source(p.source),
            })
        })
        .collect();
    out.sort_by_key(|p| (p.from, p.until));
    out
}

/// The period of an area a day falls in, if any: the one that began last.
pub fn school_on(doc: &Document, area: &str, date: Date) -> Option<SchoolPeriod> {
    school_between(doc, area, date, date).into_iter().last()
}
