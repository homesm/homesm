#![allow(clippy::unwrap_used)]

use std::sync::OnceLock;

use super::*;

/// The list a demo has, and what it is called in the app's languages.
fn cities() -> &'static Cities {
    static ALL: OnceLock<Cities> = OnceLock::new();
    ALL.get_or_init(|| {
        let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
        let list = std::fs::read_to_string(demo.join(FILE)).unwrap();
        let names = std::fs::read_to_string(demo.join(NAMES)).unwrap();
        Cities::of(list, &names).unwrap()
    })
}

fn found(q: &str, lang: &str) -> Vec<Json> {
    cities().search(q, language(lang))
}

/// The first place found: its name, and its country.
fn first(q: &str, lang: &str) -> (String, String) {
    let all = found(q, lang);
    let one = all.first().unwrap_or_else(|| panic!("{q} in {lang}: nothing"));
    let said = |k: &str| one[k].as_str().unwrap().to_owned();
    (said("name"), said("country"))
}

fn is(q: &str, lang: &str, name: &str, country: &str) {
    assert_eq!(first(q, lang), (name.into(), country.into()), "{q} in {lang}");
}

#[test]
fn a_place_is_found_by_the_name_it_is_typed_for() {
    is("Wien", "en", "Wien", "AT");
    is("Vienna", "de", "Vienna", "AT");
    is("münchen", "de", "München", "DE");
    is("Munich", "de", "Munich", "DE");
    is("munchen", "en", "München", "DE");
    is("London", "de", "London", "GB");
    is("new york", "en", "New York", "US");
    // Before it is written out: the language's own name, then the list's.
    is("Wie", "de", "Wien", "AT");
    is("Var", "pl", "Varanasi", "IN");
    is("Warsz", "pl", "Warszawa", "PL");
    is("Köl", "de", "Köln", "DE");
    // With its country after it, and with blanks and dashes as they come.
    is(" Vienna, Austria", "en", "Vienna", "AT");
    is("stratford-upon-avon", "en", "Stratford-upon-Avon", "GB");
    is("Stratford upon", "en", "Stratford-upon-Avon", "GB");
}

/// Some countries' places are not in the list (tools/demo-cities.mjs).
#[test]
fn a_place_not_listed_is_not_found() {
    for (q, lang, country) in [
        ("Moscow", "en", "RU"),
        ("Москва", "uk", "RU"),
        ("Minsk", "en", "BY"),
        ("Tehran", "en", "IR"),
    ] {
        assert!(found(q, lang).iter().all(|c| c["country"] != country), "{q}");
    }
}

#[test]
fn accents_and_other_scripts_are_searched() {
    is("Łódź", "pl", "Łódź", "PL");
    is("lodz", "en", "Łódź", "PL");
    is("koebenhavn", "da", "Koebenhavn", "DK");
    is("KØBENHAVN", "da", "København", "DK");
    is("Пловдив", "bg", "Пловдив", "BG");
    is("пловд", "bg", "Пловдив", "BG");
    is("Αθήνα", "el", "Αθήνα", "GR");
    is("αθηνα", "el", "Αθήνα", "GR");
    is("กรุงเทพ", "th", "กรุงเทพมหานคร", "TH");
    is("東京", "ja", "東京", "JP");
    is("東京都", "ja", "東京都", "JP");
    is("ウィーン", "ja", "ウィーン", "AT");
    is("서울", "ko", "서울", "KR");
    // While the second syllable is being typed.
    is("서우", "ko", "서울", "KR");
    is("上海", "zh-Hans", "上海", "CN");
}

#[test]
fn a_word_that_is_no_city_finds_nothing() {
    for q in [
        "qqqqq",
        "--",
        "..",
        "''",
        ",Wien",
        "<script>",
        "%%",
        "\u{0301}\u{0301}",
    ] {
        assert_eq!(found(q, "en"), Vec::<Json>::new(), "{q:?}");
    }
}

#[test]
fn six_at_most_and_two_of_one_name_are_told_apart() {
    for q in ["sa", "sp", "San", "Springfield", "ma"] {
        assert_eq!(found(q, "en").len(), ANSWERS, "{q}");
    }
    let all = found("Springfield", "en");
    let mut read = BTreeSet::new();
    for c in all
        .iter()
        .filter(|c| c["name"] == "Springfield" && c["country"] == "US")
    {
        let near = c["near"].as_str().unwrap_or_else(|| panic!("{c}"));
        assert!(near != "Springfield" && read.insert(near.to_owned()), "{c}");
    }
    assert!(read.len() >= 4, "{all:?}");
    // One whose name nobody else in its country has says nothing more.
    let vienna = found("Vienna", "en");
    assert!(
        vienna[0].get("near").is_none() && vienna[0]["country"] == "AT",
        "{vienna:?}"
    );
    assert_eq!(
        (&vienna[0]["latitude"], &vienna[0]["longitude"]),
        (&json!(48.21), &json!(16.37))
    );
}

#[test]
fn nothing_typed_is_the_homes_own_city() {
    for (lang, name) in [
        ("en", "London"),
        ("fr", "Londres"),
        ("bg", "Лондон"),
        ("xx", "London"),
    ] {
        let asked = Asked {
            q: None,
            lang: lang.into(),
        };
        let said = cities().found(&asked).unwrap();
        assert_eq!(said.len(), 1, "{lang}");
        assert_eq!(
            (&said[0]["name"], &said[0]["country"]),
            (&json!(name), &json!("GB")),
            "{lang}"
        );
    }
}

#[test]
fn every_language_calls_the_places_by_name() {
    let c = cities();
    for (l, tag) in LANGUAGES.iter().enumerate() {
        let of = u8::try_from(l).unwrap();
        for ((nr, _), at) in c.called.iter().filter(|((_, l), _)| *l == of) {
            let name = c.written(*at);
            let all = found(name, tag);
            assert_eq!(all[0]["name"], *name, "{tag}");
            let place = c.place(*nr).unwrap();
            assert_eq!(
                all[0]["latitude"],
                f64::from(place.latitude) / 100.0,
                "{tag}: {name}"
            );
        }
    }
    assert!(c.called.len() > 1000);
}

/// Every letter with a mark that the list has is searched without it.
#[test]
fn no_accent_is_left_in_what_is_searched() {
    let left: BTreeSet<char> = cities()
        .searched
        .chars()
        .filter(|c| {
            let n = u32::from(*c);
            // Latin, Greek and Cyrillic that are not ASCII.
            (0xc0..0x530).contains(&n) || (0x1e00..0x2000).contains(&n)
        })
        .filter(|c| !c.is_alphabetic() || c.to_lowercase().next() != Some(*c) || LETTERS.contains(*c))
        .collect();
    let bases: BTreeSet<char> = LETTERS
        .split_whitespace()
        .filter_map(|l| l.chars().next())
        .collect();
    assert_eq!(left.difference(&bases).collect::<String>(), "");
}

#[test]
fn the_list_is_small_in_memory() {
    let bytes = cities().bytes();
    assert!(bytes < 12 * 1024 * 1024, "{bytes}");
}

#[test]
fn a_list_that_is_none_is_left_out() {
    let good = "London\tGB\t51.51\t-0.13\tEurope/London\t\n";
    assert!(Cities::of(good.into(), "").is_ok());
    assert!(
        Cities::of(
            good.trim_end_matches('\n').into(),
            "name\tcountry\tde\nLondon\tGB\tLondon"
        )
        .is_ok()
    );
    for list in [
        "\n",
        "London\n",
        "London\tgb\t51.51\t-0.13\tEurope/London\t\n",
        "London\tGBR\t51.51\t-0.13\tEurope/London\t\n",
        "London\tGB\t151.51\t-0.13\tEurope/London\t\n",
        "London\tGB\t51.51\teast\tEurope/London\t\n",
        "London\tGB\t51.51\t-0.13\tEurope/London\t\tmore\n",
        "\tGB\t51.51\t-0.13\tEurope/London\t\n",
    ] {
        assert!(Cities::of(list.into(), "").is_err(), "{list:?}");
    }
    assert!(Cities::of(good.into(), "name\tcountry\tde\nParis\tFR\tParis\n").is_err());
    let folder = std::env::temp_dir().join(format!("homesm-cities-{}", homesm_base::ids::random(8)));
    assert!(Cities::beside(&folder).is_none());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(FILE), "no list\n").unwrap();
    assert!(Cities::beside(&folder).is_none());
    std::fs::write(folder.join(FILE), good).unwrap();
    assert!(Cities::beside(&folder).is_some());
    std::fs::remove_dir_all(&folder).unwrap();
}

fn ask(c: &Cities, uri: &str) -> axum::http::StatusCode {
    let req = Request::builder()
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    c.answer(req).status()
}

#[test]
fn what_is_asked_is_bounded() {
    let c = Cities::of("London\tGB\t51.51\t-0.13\tEurope/London\t\n".into(), "").unwrap();
    let long = "a".repeat(61);
    for (query, status) in [
        ("?q=lo", 200),
        ("?q=lo&lang=xx", 200),
        ("?q=%E6%9D%B1%E4%BA%AC&lang=ja", 200),
        ("?q=l", 400),
        ("?q=%20l%20", 400),
        ("", 200),
        ("?lang=en", 200),
        ("?q=%ff%ff", 200),
        (&format!("?q={long}"), 400),
    ] {
        assert_eq!(ask(&c, &format!("{PATH}{query}")).as_u16(), status, "{query}");
    }
    // A person who types, not a program that reads the list.
    let let_in = (0..100)
        .filter(|_| ask(&c, &format!("{PATH}?q=lo")).as_u16() == 200)
        .count();
    assert!((40..70).contains(&let_in), "{let_in}");
}
