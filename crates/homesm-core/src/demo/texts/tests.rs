//! The story's other languages: what a file must be, what is left out, how
//! one is handed out, and the files of the demo itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use axum::body::Body;
use axum::http::StatusCode;

use super::*;

fn folder(files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-demo-texts-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(FOLDER).join(name), text).unwrap();
    }
    dir
}

fn read(files: &[(&str, &str)]) -> Texts {
    let dir = folder(files);
    let texts = Texts::read(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    texts
}

const DE: &str = r#"{ "format": 1, "texts": { "Kitchen": "Küche" }, "called": { "Eva": "Eva" } }"#;

#[test]
fn a_story_without_other_languages_names_none() {
    assert!(Texts::read(Path::new("/no/such/folder")).named().is_none());
    assert!(read(&[]).named().is_none());
}

#[test]
fn a_file_that_is_not_as_it_must_be_is_left_out() {
    let long = format!(
        r#"{{ "format": 1, "texts": {{ "a": "{}" }} }}"#,
        "x".repeat(MAX_FILE)
    );
    let texts = read(&[
        ("de.json", DE),
        (
            "sr-Latn.json",
            r#"{ "format": 1, "texts": { "Kitchen": "Cuisine" } }"#,
        ),
        ("fr.json", r#"{ "format": 2, "texts": { "Kitchen": "Cuisine" } }"#),
        ("it.json", r#"{ "format": 1, "texts": {} }"#),
        ("it.json", r#"{ "format": 1, "texts": { "Kitchen": 1 } }"#),
        ("fr.json", "{"),
        ("es.json", &long),
        ("readme.md", "no language"),
        ("..json", DE),
        ("DE.json.bak", DE),
    ]);
    assert_eq!(texts.named().unwrap()["languages"], json!(["de", "sr-Latn"]));
}

#[test]
fn the_version_is_another_when_a_text_is() {
    let of = |files: &[(&str, &str)]| read(files).named().unwrap()["version"].clone();
    let one = of(&[("de.json", DE)]);
    assert_eq!(one, of(&[("de.json", DE)]));
    assert_ne!(one, of(&[("de.json", &DE.replace("Küche", "Kochstube"))]));
    assert_ne!(one, of(&[("fr.json", DE)]));
}

#[tokio::test]
async fn a_language_is_kept_for_good_under_its_version_alone() {
    let texts = read(&[("de.json", DE)]);
    let version = texts.version.clone();
    let ask = async |tag: &str, query: &str, gzip: bool| {
        let mut req = Request::builder().uri(format!("{PATH}{tag}{query}"));
        if gzip {
            req = req.header(header::ACCEPT_ENCODING, "gzip, br");
        }
        let r = texts.answer(tag, &req.body(Body::empty()).unwrap());
        let (head, body) = r.into_parts();
        (head, axum::body::to_bytes(body, 1 << 20).await.unwrap())
    };
    let (head, plain) = ask("de", &format!("?v={version}"), false).await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(plain, DE.as_bytes());
    assert_eq!(head.headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        head.headers[header::CACHE_CONTROL],
        "private, max-age=31536000, immutable"
    );
    let (head, packed) = ask("de", &format!("?v={version}"), true).await;
    assert_eq!(head.headers[header::CONTENT_ENCODING], "gzip");
    assert_eq!(packed, crate::maps::gzip(DE.as_bytes()));
    // An address of another version, or of none, is not kept.
    for query in ["", "?v=", "?v=0123456789ab"] {
        let (head, _) = ask("de", query, false).await;
        assert_eq!(head.headers[header::CACHE_CONTROL], "no-store", "{query}");
    }
    for tag in ["fr", "", "DE", "../de", "de/x"] {
        assert_eq!(ask(tag, "", false).await.0.status, StatusCode::NOT_FOUND, "{tag}");
    }
}

/// The files of the demo itself (`demo/texts`): each has every text the
/// others have, with the blanks of its English, and stays within 60 KiB
/// as it is sent.
#[test]
fn every_language_of_the_demo_is_whole() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../demo")
        .join(FOLDER);
    let blanks = |s: &str| {
        let mut found: Vec<String> = s
            .split('{')
            .skip(1)
            .filter_map(|r| r.split_once('}').map(|(name, _)| name.to_owned()))
            .collect();
        found.sort();
        found
    };
    let mut first: Option<(String, BTreeSet<String>, BTreeSet<String>)> = None;
    let mut wrong = Vec::new();
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let name = entry.file_name().into_string().unwrap();
        let text = std::fs::read(entry.path()).unwrap();
        if !name.strip_suffix(".json").is_some_and(is_tag) {
            wrong.push(format!("{name} names no language"));
            continue;
        }
        if let Err(e) = check(&text) {
            wrong.push(format!("{name}: {e}"));
            continue;
        }
        let sent = crate::maps::gzip(&text).len();
        if sent > 60 * 1024 {
            wrong.push(format!("{name}: {sent} bytes as it is sent"));
        }
        let v: Json = serde_json::from_slice(&text).unwrap();
        let map = |k: &str| -> BTreeMap<String, String> {
            serde_json::from_value(v[k].clone()).unwrap_or_default()
        };
        let (texts, called) = (map("texts"), map("called"));
        for (en, t) in &texts {
            if t.trim() != t || t.is_empty() || blanks(en) != blanks(t) {
                wrong.push(format!("{name}: {en:?} is {t:?}"));
            }
        }
        let (keys, people): (BTreeSet<_>, BTreeSet<_>) =
            (texts.into_keys().collect(), called.into_keys().collect());
        match &first {
            None => first = Some((name, keys, people)),
            Some((other, k, p)) => {
                for en in k
                    .symmetric_difference(&keys)
                    .chain(p.symmetric_difference(&people))
                {
                    wrong.push(format!("{en:?} is in one of {other} and {name} alone"));
                }
            }
        }
    }
    wrong.truncate(40);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
