use super::*;
use homesm_base::time::days_from_civil;

fn d(y: i64, m: u32, dd: u32) -> Date {
    days_from_civil(y, m, dd)
}

#[test]
fn every_built_in_country_reads() {
    for cc in built_in_countries() {
        let doc = Document::parse(&built_in_json(cc).unwrap()).unwrap();
        assert_eq!(doc.country, cc);
        assert!(!doc.days.is_empty(), "{cc}");
    }
    for s in school_summaries() {
        let doc = Document::parse(&built_in_school_json(&s.id).unwrap()).unwrap();
        assert!(
            doc.school && doc.country == s.id && !doc.periods.is_empty(),
            "{}",
            s.id
        );
    }
}

#[test]
fn six_countries_are_left_out() {
    for cc in ["BY", "CU", "IR", "KP", "RU", "SY"] {
        assert!(built_in_json(cc).is_none(), "{cc}");
        assert!(built_in_school_json(cc).is_none(), "{cc}");
    }
}

#[test]
fn easter_both_ways() {
    assert_eq!(easter(2026), d(2026, 4, 5));
    assert_eq!(easter(2027), d(2027, 3, 28));
    assert_eq!(orthodox_easter(2026), d(2026, 4, 12));
    assert_eq!(orthodox_easter(2027), d(2027, 5, 2));
}

#[test]
fn an_area_by_its_code_or_its_alias_and_the_store() {
    let store = Store::new();
    let by = store.days(&Area::new("DE-BY"), 2026);
    assert!(
        by.iter()
            .any(|h| h.date == d(2026, 6, 4) && h.id.as_ref() == "corpus_christi" && h.off)
    );
    assert_eq!(store.area_id("DE", "BY").as_deref(), Some("DE-BY"));
    assert_eq!(store.area_id("DE", "DE-BY").as_deref(), Some("DE-BY"));
    assert_eq!(store.area_id("FR", "57").as_deref(), Some("FR-57"));
    assert_eq!(store.area_id("DE", "XX"), None);
    // Without a state: the national days off only.
    let national = store.days(&Area::new("DE"), 2026);
    assert_eq!(national.iter().filter(|h| h.off).count(), 9);
    // The most significant day of a date.
    let day = store.day(&Area::new("GB-ENG"), d(2027, 12, 27)).unwrap();
    assert_eq!(day.id.as_ref(), "christmas.observed");
    assert_eq!(day.name_in("en", &[]), "Christmas Day (substitute day)");
    assert!(store.day(&Area::new("GB-ENG"), d(2027, 12, 29)).is_none());
    // An unknown area or country has no days.
    assert!(store.days(&Area::new("DE-XX"), 2026).is_empty());
    assert!(store.days(&Area::new("XX"), 2026).is_empty());
    // The kinds of one's own: a day only named counts when the setting names it.
    let sk = Area {
        id: "SK".into(),
        kinds: Some(vec![Kind::Public, Kind::Observance]),
    };
    assert!(store.day(&sk, d(2026, 9, 1)).is_some_and(|h| h.off));
    assert!(store.day(&Area::new("SK"), d(2026, 9, 1)).is_some_and(|h| !h.off));
}

#[test]
fn a_document_that_breaks_the_contract_is_refused_whole() {
    let built = built_in_json("AT").unwrap();
    let updated = format!(
        "\"updated\":\"{}\"",
        Document::parse(&built).unwrap().updated_text
    );
    for (from, to) in [
        ("\"format\":1", "\"format\":2"),
        ("\"date\":[1,1]", "\"date\":[13,1]"),
        ("\"date\":[1,1]", "\"date\":[2,30]"),
        ("\"kind\":\"holidays\"", "\"kind\":\"recipes\""),
        (updated.as_str(), "\"updated\":\"2026-13-24\""),
        ("\"country\":\"AT\"", "\"country\":\"AT\",\"weekend\":[]"),
        ("\"country\":\"AT\"", "\"country\":\"AT\",\"weekend\":[5,5]"),
        ("\"country\":\"AT\"", "\"country\":\"AT\",\"weekend\":[7]"),
        ("\"country\":\"AT\"", "\"country\":\"at\""),
    ] {
        assert!(built.contains(from), "{from}");
        assert!(Document::parse(&built.replacen(from, to, 1)).is_err(), "{to}");
    }
    assert!(Document::parse("{}").is_err());
    assert!(Document::parse(&" ".repeat(MAX_DOCUMENT_BYTES + 1)).is_err());
    // A rule or a kind of a later format: that day is passed over, the rest holds.
    let later = built.replacen("\"rule\":{\"date\":[1,1]}", "\"rule\":{\"lunar\":[1,1]}", 1);
    let doc = Document::parse(&later).unwrap();
    assert!(
        !days_in(&doc, &Area::new("AT"), 2026)
            .iter()
            .any(|h| h.id.as_ref() == "new_year")
    );
    assert!(
        days_in(&doc, &Area::new("AT"), 2026)
            .iter()
            .any(|h| h.id.as_ref() == "epiphany")
    );
}

#[test]
fn days_between_dates_cross_a_year() {
    let doc = Document::parse(&built_in_json("US").unwrap()).unwrap();
    let area = Area::new("US");
    // 1 January 2022 is a Saturday: the Friday before, in 2021.
    let days = days_between(&doc, &area, d(2021, 12, 30), d(2022, 1, 3));
    assert_eq!(
        days.iter()
            .filter(|h| h.off)
            .map(|h| (iso(h.date), h.id.to_string()))
            .collect::<Vec<_>>(),
        [
            ("2021-12-31".to_owned(), "new_year.observed".to_owned()),
            ("2022-01-01".to_owned(), "new_year".to_owned())
        ]
    );
}

/// A small document of school holidays.
fn school_doc() -> Document {
    Document::parse(
        r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [
    { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } },
    { "id": "DE-MV:bbs", "name": { "de": "Berufliche Schulen" }, "group": true }
  ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } },
    { "from": "2026-10-05", "until": "2026-10-17", "areas": ["DE-MV:bbs"], "kind": "school", "name": { "de": "Herbstferien" }, "estimated": true, "source": 0 }
  ],
  "ahead": "2030-01-06"
}"#,
    )
    .unwrap()
}

#[test]
fn a_school_type_takes_its_cantons_periods_and_its_own() {
    let doc = school_doc();
    let vs = school_between(&doc, "DE-MV:bbs", d(2026, 1, 1), d(2026, 12, 31));
    assert_eq!(vs.len(), 2);
    assert_eq!(
        (vs[0].from, vs[0].until, &*vs[0].area),
        (d(2026, 10, 5), d(2026, 10, 17), "DE-MV:bbs")
    );
    assert!(vs[0].estimated);
    assert_eq!(
        vs[0].source.as_deref(),
        Some("https://www.kmk.org/service/ferien.html")
    );
    assert_eq!(vs[1].name_in("en", &doc.languages), "Weihnachtsferien");
    // The region alone has only its own: the school types' are not its.
    let region = school_between(&doc, "DE-MV", d(2026, 1, 1), d(2026, 12, 31));
    assert_eq!(region.len(), 1);
    assert_eq!(
        school_on(&doc, "DE-MV:bbs", d(2027, 1, 1)).map(|p| p.from),
        Some(d(2026, 12, 21))
    );
    assert_eq!(school_on(&doc, "DE-MV:bbs", d(2026, 11, 1)), None);
    // Through the store and the trait: the built-in ones, or a demo's own.
    let store = Store::new();
    let own = d(2026, 10, 6);
    assert!(store.school_doc("DE").unwrap().area("DE-BY").is_some());
    store.set_school(doc);
    assert!(store.school_doc("DE").unwrap().area("DE-BY").is_none());
    assert_eq!(
        store.school_area_id("DE", "DE-MV:bbs").as_deref(),
        Some("DE-MV:bbs")
    );
    let p = store.school(&Area::new("DE-MV:bbs"), own).unwrap();
    assert_eq!(p.until, d(2026, 10, 17));
    assert!(store.school_doc("GB").is_none());
}

#[test]
fn a_weekend_is_its_countrys_and_a_regions_own() {
    let store = Store::new();
    // 1 to 7 January 2027: Friday to Thursday.
    let weekend = |id: &str| -> Vec<u32> {
        let area = Area::new(id);
        (1..=7)
            .filter(|day| store.is_weekend(&area, d(2027, 1, *day)))
            .collect()
    };
    assert_eq!(weekend("GB"), [2, 3]);
    assert_eq!(weekend("SA"), [1, 2]);
    assert_eq!(weekend("NP"), [2]);
    // Malaysia: Kelantan rests on Friday and Saturday, the rest as most do.
    assert_eq!(weekend("MY"), [2, 3]);
    assert_eq!(weekend("MY-03"), [1, 2]);
    // A country HomeSM has nothing of.
    assert_eq!(weekend("XX"), [2, 3]);
}

#[test]
fn an_area_that_is_excepted_does_not_have_the_day() {
    let doc = Document::parse(
        r#"{"format":1,"kind":"holidays","country":"AT","updated":"2026-01-01","languages":["de"],
            "source":{"path":"AT.toml","sha256":""},"licence":"Apache-2.0","observed":[],"sources":["https://example.org"],
            "areas":[{"id":"AT"},{"id":"AT-1"},{"id":"AT-1:town"},{"id":"AT-2"}],
            "days":[{"id":"feast","rule":{"date":[5,4]},"kind":"public","areas":["AT","AT-1:town"],
                     "except":["AT-1"],"name":{"de":"Fest","en":"Feast"},"source":0}]}"#,
    )
    .unwrap();
    let has = |id: &str| !days_in(&doc, &Area::new(id), 2026).is_empty();
    assert!(has("AT") && has("AT-2"));
    // The nearest area that says something of the day decides.
    assert!(!has("AT-1"));
    assert!(has("AT-1:town"));
}

#[test]
fn the_built_in_data_stays_within_its_limit() {
    // docs/contracts/holidays.md, "Limits": 1 MiB packed.
    assert!(crate::packed::packed_size() < 1024 * 1024);
}

#[test]
fn the_list_of_countries_says_what_their_documents_say() {
    let same = |s: &Summary, doc: &Document| {
        assert_eq!(s.updated, doc.updated_text, "{}", s.id);
        assert_eq!(s.weekend, doc.weekend, "{}", s.id);
        assert_eq!(s.ahead, doc.ahead.map(iso), "{}", s.id);
        assert_eq!(s.areas.len(), doc.areas.len(), "{}", s.id);
        assert!(
            s.areas.iter().zip(&doc.areas).all(|(a, b)| a.id == *b.id),
            "{}",
            s.id
        );
    };
    let store = Store::new();
    let all = summaries();
    assert!(all.iter().map(|s| s.id.as_str()).eq(built_in_countries()));
    assert!(all.is_sorted_by(|a, b| a.id < b.id));
    for s in &all {
        same(s, &store.peek(&s.id).unwrap());
    }
    let school = school_summaries();
    assert!(school.len() >= 20 && school.iter().all(|s| is_built_in(&s.id)));
    for s in &school {
        same(s, &store.peek_school(&s.id).unwrap());
    }
}

#[test]
fn a_name_is_found_by_the_tag_of_its_language() {
    let names: Names = [
        ("en", "New Year"),
        ("no", "Nyttårsdag"),
        ("sr", "Нова година, Љубав Његош"),
        ("zh", "元旦"),
    ]
    .into_iter()
    .map(|(l, n)| (l.to_owned(), n.to_owned()))
    .collect();
    for (tag, name) in [
        ("nb", "Nyttårsdag"),
        ("nn-NO", "Nyttårsdag"),
        ("zh-Hans", "元旦"),
        ("sr", "Нова година, Љубав Његош"),
        ("sr-Latn", "Nova godina, Ljubav Njegoš"),
        ("en-GB", "New Year"),
        ("fr", "New Year"),
        ("", "New Year"),
    ] {
        assert_eq!(name_in(&names, tag, &[]), name, "{tag}");
    }
}
