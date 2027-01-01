//! Every country's test vectors, written from official sources and checked
//! by the engine of `tools/holidays`, hold for this engine too; and both
//! engines give every area the same days from 1990 to 2100, and the same
//! school periods (the SHA-256 of each area's lines, which
//! `tools/holidays/compile.mjs` writes beside the vectors).

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use homesm_base::time::days_from_civil;
use homesm_holidays::{
    Area, Date, Document, built_in_json, built_in_school_json, days_between, days_in, engine_lines, iso,
    school_between,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Vectors {
    country: String,
    tests: Vec<Vector>,
    digest_years: (i64, i64),
    digests: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct SchoolVectors {
    country: String,
    digests: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Vector {
    area: String,
    year: i32,
    day: Option<String>,
    off: Option<Vec<String>>,
    half: Option<Vec<String>>,
    named: Option<Vec<String>>,
}

/// The vectors of a folder below `tests`, one file for each country.
fn all<T: DeserializeOwned>(folder: &str) -> Vec<T> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(folder);
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.to_string_lossy().ends_with(".tests.json") {
            out.push(serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap());
        }
    }
    out
}

fn sha256(lines: &[String]) -> String {
    let mut hash = Sha256::new();
    for line in lines {
        hash.update(line.as_bytes());
        hash.update(b"\n");
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn every_vector_holds() {
    let mut count = 0;
    for v in all::<Vectors>("vectors") {
        let doc = Document::parse(&built_in_json(&v.country).unwrap()).unwrap();
        for t in &v.tests {
            let area = Area::new(&t.area);
            // A vector of one day compares that day alone.
            let one = |d: &homesm_holidays::Day| {
                t.day
                    .as_ref()
                    .is_none_or(|id| *d.id == **id || d.id.strip_suffix(".observed") == Some(id.as_str()))
            };
            let days: Vec<_> = days_in(&doc, &area, t.year).into_iter().filter(one).collect();
            // A day off that moved off a weekend counts on the day it moved to.
            let y = i64::from(t.year);
            let around = days_between(
                &doc,
                &area,
                days_from_civil(y - 1, 1, 1),
                days_from_civil(y + 1, 12, 31),
            );
            let moved: BTreeSet<(String, i64)> = around
                .iter()
                .filter_map(|d| Some((d.id.strip_suffix(".observed")?.to_owned(), d.observed_from?)))
                .collect();
            let off = |d: &homesm_holidays::Day| d.off && !moved.contains(&(d.id.to_string(), d.date));
            let set = |f: &dyn Fn(&homesm_holidays::Day) -> bool| {
                days.iter()
                    .filter(|d| f(d))
                    .map(|d| iso(d.date))
                    .collect::<BTreeSet<_>>()
            };
            for (want, got) in [
                (&t.off, set(&|d| off(d) && d.part.is_none())),
                (&t.half, set(&|d| off(d) && d.part.is_some())),
                (&t.named, set(&|_| true)),
            ] {
                if let Some(want) = want {
                    let want: BTreeSet<String> = want.iter().cloned().collect();
                    assert_eq!(got, want, "{} {} {}", v.country, t.area, t.year);
                }
            }
            count += 1;
        }
    }
    println!("{count} vectors");
}

#[test]
fn both_engines_give_the_same_days() {
    let mut areas = 0;
    let all = all::<Vectors>("vectors");
    assert!(all.len() >= 240, "{} countries' vectors", all.len());
    for v in all {
        let doc = Document::parse(&built_in_json(&v.country).unwrap()).unwrap();
        for (area, want) in &v.digests {
            let lines: Vec<String> = (v.digest_years.0..=v.digest_years.1)
                .flat_map(|y| engine_lines(&doc, area, y))
                .collect();
            assert_eq!(
                &sha256(&lines),
                want,
                "{} {area}: the two engines differ",
                v.country
            );
            areas += 1;
        }
    }
    println!("{areas} areas the same in both engines");
}

#[test]
fn both_give_the_same_school_periods() {
    let mut areas = 0;
    let all = all::<SchoolVectors>("vectors/school");
    assert!(all.len() >= 25, "{} countries' school holidays", all.len());
    for v in all {
        let doc = Document::parse(&built_in_school_json(&v.country).unwrap()).unwrap();
        for (area, want) in &v.digests {
            let mut lines: Vec<String> = school_between(&doc, area, Date::MIN, Date::MAX)
                .iter()
                .map(|p| {
                    let name = p.name_in("en", &[]);
                    format!(
                        "{} {} {} {name}",
                        iso(p.from),
                        iso(p.until),
                        u8::from(p.estimated)
                    )
                })
                .collect();
            lines.sort();
            assert_eq!(&sha256(&lines), want, "{} {area}: other periods", v.country);
            areas += 1;
        }
    }
    println!("{areas} areas with the same school periods");
}
