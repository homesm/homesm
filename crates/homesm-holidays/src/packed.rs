//! The built-in countries as the build packed them (`build.rs`): deflated in
//! blocks, unpacked when a country is asked for, and never kept here.

use serde::Deserialize;

use crate::Names;

include!(concat!(env!("OUT_DIR"), "/packed.rs"));

fn unpack((size, bytes): (usize, &[u8])) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, size).ok()
}

/// The countries built in, in code order.
pub fn built_in_countries() -> impl Iterator<Item = &'static str> {
    PLACES.iter().map(|(at, ..)| *at).filter(|at| !at.contains('/'))
}

/// Whether a country is built in.
pub fn is_built_in(country: &str) -> bool {
    built_in_countries().any(|cc| cc == country)
}

/// The bytes the built-in data takes in the program.
#[cfg(test)]
pub(crate) fn packed_size() -> usize {
    BLOCKS.iter().map(|(_, b)| b.len()).sum::<usize>() + INDEX.1.len() + SCHOOL_INDEX.1.len()
}

/// A built-in country's compiled document, as JSON.
pub fn built_in_json(country: &str) -> Option<String> {
    let (_, block, at, len) = *PLACES.iter().find(|(p, ..)| *p == country)?;
    let raw = unpack(*BLOCKS.get(block)?)?;
    let own = raw.get(at..at + len)?;
    std::str::from_utf8(own).ok().map(str::to_owned)
}

/// A built-in country's compiled school holidays, as JSON.
pub fn built_in_school_json(country: &str) -> Option<String> {
    built_in_json(&format!("school/{country}"))
}

/// What the list of countries shows of a country, or of its school holidays,
/// without its days.
#[derive(Debug, Clone, Deserialize)]
pub struct Summary {
    /// The country's ISO 3166-1 code.
    pub id: String,
    /// The day its data was last changed, `YYYY-MM-DD`.
    pub updated: String,
    pub languages: Vec<String>,
    /// The country's weekend, days of the week 0 Sunday to 6 Saturday.
    #[serde(default = "crate::doc::usual_weekend")]
    pub weekend: Vec<u32>,
    /// The last day its school holidays are known to, `YYYY-MM-DD`.
    #[serde(default)]
    pub ahead: Option<String>,
    pub areas: Vec<SummaryArea>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SummaryArea {
    pub id: String,
    #[serde(default)]
    pub name: Option<Names>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub group: bool,
    /// Its own weekend, where it is not the country's.
    #[serde(default)]
    pub weekend: Option<Vec<u32>>,
}

/// Every built-in country's summary, in code order.
pub fn summaries() -> Vec<Summary> {
    read(INDEX)
}

/// The summary of each country's built-in school holidays, in code order.
pub fn school_summaries() -> Vec<Summary> {
    read(SCHOOL_INDEX)
}

fn read(index: (usize, &[u8])) -> Vec<Summary> {
    unpack(index)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}
