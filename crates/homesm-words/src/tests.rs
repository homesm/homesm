#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::*;

fn file(tag: &str) -> Map<String, Value> {
    let path = format!("{}/words/{tag}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn blanks(text: &str) -> BTreeSet<String> {
    text.split('{')
        .skip(1)
        .filter_map(|p| Some(p.split_once('}')?.0.to_owned()))
        .collect()
}

#[test]
fn every_language_says_every_text_with_its_blanks_and_forms() {
    let english = file("en");
    for l in LANGUAGES {
        let own = file(l);
        for (k, en) in &english {
            let Some(text) = own.get(k) else {
                continue;
            };
            let en = blanks(&en.to_string());
            match text.as_object() {
                Some(forms) => {
                    for n in 0..=200u64 {
                        let form = format!("{:?}", plural(l, n)).to_lowercase();
                        assert!(forms.contains_key(&form), "{l}: {k} has no form for {n}");
                    }
                    for (f, t) in forms {
                        let mut have = blanks(t.as_str().unwrap());
                        // "one day" may stand without its number.
                        have.insert("count".into());
                        assert_eq!(have, en, "{l}: {k} {f}");
                    }
                }
                // A language writes its hours with a nought before them or without, in twelves or in 24.
                None if k == "format.time_24" || k == "format.time_12" => {
                    let own = blanks(text.as_str().unwrap());
                    let hours = if k == "format.time_24" {
                        ["h", "hh"]
                    } else {
                        ["h12", "hh12"]
                    };
                    assert_eq!(hours.iter().filter(|x| own.contains(**x)).count(), 1, "{l}: {k}");
                    assert_eq!(own.contains("half"), k == "format.time_12", "{l}: {k}");
                    assert!(own.contains("mm"), "{l}: {k}");
                }
                None => assert_eq!(blanks(text.as_str().unwrap()), en, "{l}: {k}"),
            }
        }
    }
}

#[test]
fn the_files_are_read_as_they_are_written() {
    let english = file("en");
    for l in LANGUAGES {
        let own = file(l);
        for (i, name) in KEYS.iter().enumerate() {
            let said = own.get(*name).or(english.get(*name)).cloned().unwrap();
            match said {
                Value::String(s) => assert_eq!(text(l, Key(i)), s, "{l}: {name}"),
                forms => assert_eq!(
                    counted(l, Key(i), 7),
                    forms[format!("{:?}", plural(l, 7)).to_lowercase()]
                        .as_str()
                        .unwrap(),
                    "{l}: {name}"
                ),
            }
        }
    }
    assert_eq!(text("de-AT", key!("chat.home")), text("de", key!("chat.home")));
    assert_eq!(text("xx", key!("chat.home")), "Home");
    assert_eq!(text("", key!("chat.home")), "Home");
}

#[test]
fn a_tag_finds_its_language() {
    let tags: Value = serde_json::from_str(include_str!("../tests/tags.json")).unwrap();
    let all: Vec<&'static str> = tags["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| &*l.as_str().unwrap().to_owned().leak())
        .collect();
    for (tag, language) in tags["tags"].as_object().unwrap() {
        assert_eq!(known_in(&all, tag), language.as_str(), "{tag}");
    }
    // Every language with a file is one of those the rules are written for.
    for l in LANGUAGES {
        assert!(all.contains(&l), "{l}: add it to tests/tags.json");
    }
    assert_eq!(asked("xx, de-AT;q=0.9, sl"), Some("de"));
    assert_eq!(asked("*"), None);
    assert_eq!(shown("xx"), "en");
}

#[test]
fn numbers_have_the_forms_a_browser_gives_them() {
    let known: Value = serde_json::from_str(include_str!("../tests/plural.json")).unwrap();
    let numbers = (0..=200).chain(
        known["numbers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap()),
    );
    let forms: BTreeMap<String, String> = serde_json::from_value(known["forms"].clone()).unwrap();
    for (n, i) in numbers.zip(0..) {
        for (l, f) in &forms {
            let form = match plural(l, n) {
                Form::Zero => 'z',
                Form::One => '1',
                Form::Two => '2',
                Form::Few => 'f',
                Form::Many => 'm',
                Form::Other => 'o',
            };
            assert_eq!(f.chars().nth(i), Some(form), "{l}: {n}");
        }
    }
}

#[test]
fn numbers_times_and_dates_are_written_as_the_language_has_them() {
    assert_eq!(number("en", 1_234_567.891, 2), "1,234,567.89");
    assert_eq!(number("de", 1_234_567.891, 2), "1.234.567,89");
    assert_eq!(number("fr", 1_234.0, 0), "1\u{202f}234");
    assert_eq!(number("en", -0.004, 2), "0.00");
    assert_eq!(number("de", -12.5, 1), "-12,5");
    assert_eq!(money("en", "EUR", "14.20"), "EUR 14.20");
    assert_eq!(money("pl", "EUR", "14,20"), "14,20 EUR");
    assert_eq!(clock("en", 6, 5), "06:05");
    assert_eq!(clock_text("de", "18:05"), "18:05");
    assert_eq!(clock_text("de", "at noon"), "at noon");
    assert_eq!(month("pl", 12), "grudzień");
    assert_eq!(date("pl", 5, 12, None), "5 grudnia");
    assert_eq!(date("cs", 5, 12, Some(2026)), "5. prosince 2026");
    assert_eq!(days("de", 3, 10, 8, None), "3.–10. August");
    assert_eq!(weekday_date("en", 6, 5, 12), "Saturday 5 December");
}

#[test]
fn a_reader_reads_numbers_the_clock_and_dates_as_their_country_and_clock_have_them() {
    let at = |lang: &str, country: &str| locale(lang, Some(country), None, false);
    assert_eq!(at("de", "AT"), "de-u-rg-atzzzz");
    // The words stay the language's.
    assert_eq!(number(&at("en", "DE"), 1_234.5, 1), "1.234,5");
    assert_eq!(number(&at("de", "GB"), 1_234.5, 1), "1,234.5");
    assert_eq!(number(&at("ja", "AT"), 1_234.5, 1), "1\u{a0}234,5");
    assert_eq!(number(&at("de", "ES"), 1_234.5, 1), "1234,5");
    // In Switzerland each language in its own way.
    assert_eq!(number(&at("de", "CH"), 1_234.5, 1), "1'234.5");
    assert_eq!(number(&at("fr", "CH"), 1_234.5, 1), "1'234,5");
    assert_eq!(number(&at("sr-Latn", "XK"), 1_234.5, 1), "1.234,5");
    assert_eq!(money(&at("de", "GB"), "EUR", "14.20"), "14.20 EUR");
    // The month before its day is English's, where English is so written.
    assert_eq!(date(&at("en", "US"), 3, 8, None), "August 3");
    assert_eq!(date(&at("en", "US"), 3, 8, Some(2026)), "August 3, 2026");
    assert_eq!(days(&at("en", "US"), 3, 10, 8, None), "August 3–10");
    assert_eq!(weekday_date(&at("en", "US"), 6, 5, 12), "Saturday, December 5");
    assert_eq!(date(&at("de", "US"), 3, 8, None), "3. August");
    assert_eq!(date(&at("en", "AT"), 3, 8, None), "3 August");
    // The clock: the reader's, else their country's, else their language's.
    assert_eq!(clock(&at("en", "US"), 15, 5), "3:05 pm");
    assert_eq!(clock(&at("el", "DE"), 15, 5), "15:05");
    assert_eq!(clock("el", 0, 5), "12:05 π.μ.");
    let own = |lang: &str, twelve: bool| locale(lang, Some("US"), Some(twelve), false);
    assert_eq!(own("en", false), "en-u-hc-h23-rg-uszzzz");
    assert_eq!(clock(&own("en", false), 15, 5), "15:05");
    assert_eq!(clock(&own("ja", true), 0, 5), "午前12:05");
    assert_eq!(
        clock_text(&locale("en", None, Some(true), false), "15:05"),
        "3:05 pm"
    );
    // Without a word of the unit, it is °C.
    assert!(fahrenheit(&locale("en", None, Some(true), true)));
    assert!(!fahrenheit(&locale("en", Some("US"), None, false)));
    // It is still a tag of its language, and of its language alone when nothing was chosen.
    assert_eq!(shown(&at("sr-Latn", "RS")), "sr-Latn");
    assert_eq!(shown(&at("zh-Hans", "CN")), "zh-Hans");
    assert_eq!(locale("de", None, None, false), "de");
}

#[test]
fn every_country_is_there_once() {
    let mut seen = BTreeSet::new();
    let of = super::regions::countries();
    for c in &of {
        assert!(seen.insert(*c), "{c} twice");
    }
    assert_eq!(of.iter().filter(|c| c.len() == 2).count(), 250);
    assert!(is_country("GB") && is_country("XK"));
    for no in ["", "gb", "GBR", "XX", "EU", "UN", "ZZ", "fr-CH"] {
        assert!(!is_country(no), "{no}");
    }
}

#[test]
fn blanks_are_filled_once() {
    assert_eq!(fill("{a} and {b}", &[("a", "{b}"), ("b", "2")]), "{b} and 2");
    assert_eq!(fill("{x} {a", &[("a", "1")]), "{x} {a");
    assert_eq!(fill("“{a}”", &[("a", "é")]), "“é”");
    assert_eq!(sentences("en", "One.", "Two."), "One. Two.");
    assert_eq!(sentences("ja", "一。", "二。"), "一。二。");
}

#[test]
fn one_language_after_the_other_is_read() {
    let mut names = Vec::new();
    assert!(!in_any(|text| {
        names.push(text(key!("language.name")));
        false
    }));
    assert_eq!(names.len(), LANGUAGES.len());
    assert!(in_any(|text| text(key!("lists.kind_shopping")) == "Einkauf"));
}

/// What the languages take in the program, and at most: the brief of every
/// language together is 400 KB.
#[test]
fn the_languages_stay_small() {
    let size: usize = PACKED.iter().flatten().map(|(_, b)| b.len()).sum();
    println!("{} languages, {size} bytes", LANGUAGES.len());
    assert!(size < LANGUAGES.len() * 13_000, "{size}");
}
