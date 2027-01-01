//! Packs the countries' compiled holidays (`data/<CC>.json`, and the school
//! holidays in `data/school/<CC>.json`, both written by
//! tools/holidays/compile.mjs) for the program: deflated in blocks of several
//! countries, since what they share (notices, field names) then counts once,
//! and for each of the two an index of what the list of countries shows, so
//! that the list reads no country. `src/packed.rs` reads them back.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// A packed block's file and its size before it was deflated.
type Packed = (String, usize);

/// The size a block may reach before it is deflated. A country is unpacked
/// with its whole block, so a block is small enough for a small hub.
const BLOCK: usize = 128 * 1024;

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let data = here.join("data");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", data.display());
    if let Err(e) = pack(&data) {
        eprintln!("the countries' holidays (data/) cannot be built in: {e}");
        std::process::exit(1);
    }
}

fn pack(data: &Path) -> Result<(), String> {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let mut blocks: Vec<Vec<u8>> = vec![Vec::new()];
    let mut places = String::new();
    let public = add(data, "", &mut blocks, &mut places)?;
    let school = add(&data.join("school"), "school/", &mut blocks, &mut places)?;
    let write = |name: &str, raw: &[u8]| -> Result<Packed, String> {
        let packed = miniz_oxide::deflate::compress_to_vec(raw, 9);
        std::fs::write(out.join(name), packed).map_err(|e| format!("{name}: {e}"))?;
        Ok((name.to_owned(), raw.len()))
    };
    let code =
        |(name, size): Packed| format!("({size}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}\")))");
    let mut text = format!(
        "/// Each document's place: its block, where it begins in it, and its length.\n\
         static PLACES: &[(&str, usize, usize, usize)] = &[\n{places}];\n\
         static BLOCKS: &[(usize, &[u8])] = &[\n"
    );
    for (i, raw) in blocks.iter().enumerate() {
        let _ = writeln!(text, "    {},", code(write(&format!("holidays-{i}.z"), raw)?));
    }
    let _ = writeln!(
        text,
        "];\nstatic INDEX: (usize, &[u8]) = {};\nstatic SCHOOL_INDEX: (usize, &[u8]) = {};",
        code(write("holidays-index.z", &public)?),
        code(write("holidays-school-index.z", &school)?)
    );
    std::fs::write(out.join("packed.rs"), text).map_err(|e| e.to_string())
}

/// Adds a folder's documents to the blocks, each placed by its country after
/// `lead`, and gives their index.
fn add(folder: &Path, lead: &str, blocks: &mut Vec<Vec<u8>>, places: &mut String) -> Result<Vec<u8>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut index = Vec::with_capacity(files.len());
    for path in &files {
        let cc = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        let bytes = std::fs::read(path).map_err(|e| format!("{lead}{cc}: {e}"))?;
        let doc: Value = serde_json::from_slice(&bytes).map_err(|e| format!("{lead}{cc}: {e}"))?;
        index.push(summary(&cc, &doc));
        if blocks
            .last()
            .is_some_and(|b| !b.is_empty() && b.len() + bytes.len() > BLOCK)
        {
            blocks.push(Vec::new());
        }
        let at = blocks.len() - 1;
        if let Some(block) = blocks.last_mut() {
            let _ = writeln!(
                places,
                "    (\"{lead}{cc}\", {at}, {}, {}),",
                block.len(),
                bytes.len()
            );
            block.extend_from_slice(&bytes);
        }
    }
    serde_json::to_vec(&index).map_err(|e| e.to_string())
}

/// What the list of countries shows of one.
fn summary(cc: &str, doc: &Value) -> Value {
    let areas: Vec<Value> = doc["areas"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let mut o = json!({ "id": a["id"] });
            for key in ["name", "aliases", "group", "weekend"] {
                if let Some(v) = a.get(key) {
                    o[key] = v.clone();
                }
            }
            o
        })
        .collect();
    let mut o = json!({ "id": cc, "updated": doc["updated"], "languages": doc["languages"], "areas": areas });
    for key in ["weekend", "ahead"] {
        if let Some(v) = doc.get(key) {
            o[key] = v.clone();
        }
    }
    o
}
