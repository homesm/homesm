//! Packs the languages' texts (`words/<tag>.json`) for the program: English's
//! keys once, and each language's texts in their order, deflated, in three
//! packs of which a program unpacks only what it says (`src/lib.rs`). A file
//! added to `words/` is a language added.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The packs by their keys' area; every other area is in the first.
const PACKS: [&str; 3] = ["", "mqtt.", "door."];
/// CLDR's plural forms, in the order a text with forms is packed in.
const FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let words = here.join("words");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", words.display());
    if let Err(e) = pack(&words) {
        eprintln!("the core's texts (words/) cannot be built in: {e}");
        std::process::exit(1);
    }
}

fn read(path: &Path) -> Result<Map<String, Value>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn pack_of(key: &str) -> usize {
    (1..PACKS.len()).find(|i| key.starts_with(PACKS[*i])).unwrap_or(0)
}

/// A text as it is packed: itself, or its forms, each after a mark; nothing
/// for a text the language lacks, which is then English.
fn packed(tag: &str, key: &str, text: Option<&Value>, counted: bool) -> Result<String, String> {
    let wrong = |what: &str| Err(format!("{tag}: {key} {what}"));
    match text {
        None => Ok(String::new()),
        Some(Value::String(s)) if !counted => {
            if s.contains(['\0', '\u{1}', '\u{2}']) {
                return wrong("holds a control character");
            }
            // Empty on purpose: Japanese sets nothing between two sentences.
            Ok(if s.is_empty() {
                "\u{2}".to_owned()
            } else {
                s.clone()
            })
        }
        Some(Value::Object(forms)) if counted => {
            if let Some(f) = forms.keys().find(|f| !FORMS.contains(&f.as_str())) {
                return wrong(&format!("has the unknown form {f}"));
            }
            if !forms.contains_key("other") {
                return wrong("lacks the form other");
            }
            Ok(FORMS.iter().fold(String::new(), |mut out, f| {
                out.push('\u{1}');
                out.push_str(forms.get(*f).and_then(Value::as_str).unwrap_or_default());
                out
            }))
        }
        Some(_) if counted => wrong("needs its plural forms"),
        Some(_) => wrong("is one text, without forms"),
    }
}

fn pack(words: &Path) -> Result<(), String> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let mut tags: Vec<String> = std::fs::read_dir(words)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| Some(n.strip_suffix(".json")?.to_owned()))
        .filter(|t| t != "en")
        .collect();
    tags.sort();
    tags.insert(0, "en".to_owned());
    let english = read(&words.join("en.json"))?;
    let mut keys: Vec<(&str, bool)> = english.iter().map(|(k, v)| (k.as_str(), v.is_object())).collect();
    keys.sort_by_key(|(k, _)| (pack_of(k), *k));

    let mut code = format!(
        "/// The languages with texts, by their BCP 47 tags, English first.\npub const LANGUAGES: [&str; {}] = {tags:?};\n",
        tags.len()
    );
    let names: Vec<&str> = keys.iter().map(|(k, _)| *k).collect();
    let starts: Vec<usize> = (0..PACKS.len())
        .map(|p| names.iter().filter(|k| pack_of(k) < p).count())
        .collect();
    let _ = writeln!(
        code,
        "const KEYS: [&str; {}] = {names:?};\nconst STARTS: [usize; {}] = {starts:?};",
        names.len(),
        starts.len()
    );
    let _ = writeln!(
        code,
        "static PACKED: [[(usize, &[u8]); {}]; {}] = [",
        PACKS.len(),
        tags.len()
    );
    for tag in &tags {
        let texts = read(&words.join(format!("{tag}.json")))?;
        if let Some(k) = texts.keys().find(|k| !english.contains_key(*k)) {
            return Err(format!("{tag}: {k} is no text of English"));
        }
        code.push_str("    [");
        for p in 0..PACKS.len() {
            let mut raw = String::new();
            for (key, counted) in keys.iter().filter(|(k, _)| pack_of(k) == p) {
                raw.push_str(&packed(tag, key, texts.get(*key), *counted)?);
                raw.push('\0');
            }
            let name = format!("{tag}-{p}.z");
            let deflated = miniz_oxide::deflate::compress_to_vec(raw.as_bytes(), 9);
            std::fs::write(out.join(&name), deflated).map_err(|e| format!("{name}: {e}"))?;
            let _ = write!(
                code,
                "({}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}\"))), ",
                raw.len()
            );
        }
        code.push_str("],\n");
    }
    code.push_str("];\n");
    std::fs::write(out.join("packed.rs"), code).map_err(|e| e.to_string())
}
