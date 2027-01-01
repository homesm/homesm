//! A demo's story in other languages (docs/contracts/api.md, "A demo told in
//! another language"): one file a language beside the story, `texts/<tag>.json`,
//! by the English texts. The core tells the story in English and only hands
//! the files out; the web UI puts the words in their place (demo/words.ts).
//! They are read at every start, whenever the home was made, and kept
//! compressed. [`super::guard`] answers their address, so that a home that is
//! no demo has none.

use std::collections::BTreeMap;
use std::path::Path;

use axum::extract::Request;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::api::ApiError;

/// The address, before the language's tag.
pub const PATH: &str = "/api/v1/demo/texts/";
/// The files' folder in the story's.
pub const FOLDER: &str = "texts";
/// A file, in bytes.
pub const MAX_FILE: usize = 512 * 1024;
/// Languages a story comes in.
pub const MAX_LANGUAGES: usize = 60;

/// A file as it stands in the folder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: u32,
    texts: BTreeMap<String, String>,
    /// How each person is called by name, for the blank `{called}`.
    #[serde(default, rename = "called")]
    _called: BTreeMap<String, String>,
}

/// The story's texts, by their language's tag, each a gzip file.
#[derive(Default)]
pub struct Texts {
    /// Another whenever one of the files is.
    version: String,
    files: BTreeMap<String, bytes::Bytes>,
}

/// Whether `tag` looks like a language's: letters, then parts of letters and
/// digits (`sr-Latn`). It names a file, so nothing else does.
fn is_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// What a file must be to be handed out.
pub(super) fn check(text: &[u8]) -> Result<(), String> {
    if text.len() > MAX_FILE {
        return Err(format!("more than {} KiB", MAX_FILE / 1024));
    }
    let file: File = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    if file.format != 1 {
        return Err(format!("format {} is not known, only 1", file.format));
    }
    if file.texts.is_empty() {
        return Err("no text in it".into());
    }
    Ok(())
}

impl Texts {
    /// The texts beside the story in `folder`; none where there is no such
    /// folder. A file that is not as it must be is left out, with a line in
    /// the log: the story is then told in English there, as in every
    /// language that has no file.
    pub fn read(folder: &Path) -> Texts {
        let mut found: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(folder.join(FOLDER))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let tag = name.strip_suffix(".json").filter(|t| is_tag(t))?;
                Some((tag.to_owned(), e.path()))
            })
            .collect();
        found.sort();
        if found.len() > MAX_LANGUAGES {
            tracing::warn!(
                "the demo's story comes in more than {MAX_LANGUAGES} languages: the rest is left out"
            );
            found.truncate(MAX_LANGUAGES);
        }
        let mut all = Sha256::new();
        let mut files = BTreeMap::new();
        for (tag, path) in found {
            let read = match std::fs::metadata(&path) {
                Ok(m) if m.len() > MAX_FILE as u64 => Err(format!("more than {} KiB", MAX_FILE / 1024)),
                Ok(_) => std::fs::read(&path).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            match read.and_then(|text| check(&text).map(|()| text)) {
                Ok(text) => {
                    all.update(tag.as_bytes());
                    all.update(Sha256::digest(&text));
                    files.insert(tag, crate::maps::gzip(&text).into());
                }
                Err(e) => tracing::warn!("the demo is not told in {tag}: {}: {e}", path.display()),
            }
        }
        let version = all
            .finalize()
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect();
        Texts { version, files }
    }

    /// `System`'s `demo_texts`; none where there is no other language.
    pub fn named(&self) -> Option<Json> {
        (!self.files.is_empty())
            .then(|| json!({ "version": self.version, "languages": self.files.keys().collect::<Vec<_>>() }))
    }

    /// The answer to a request for the texts in `tag`.
    pub(super) fn answer(&self, tag: &str, req: &Request) -> Response {
        let Some(gz) = self.files.get(tag) else {
            return ApiError::not_found("language of the demo").into_response();
        };
        let asked = req.uri().query().is_some_and(|q| {
            q.split('&')
                .any(|kv| kv.strip_prefix("v=") == Some(&self.version))
        });
        let kept = [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CACHE_CONTROL,
                if asked {
                    "private, max-age=31536000, immutable"
                } else {
                    "no-store"
                },
            ),
            (header::VARY, "Accept-Encoding"),
        ];
        if crate::web::takes_gzip(req.headers()) {
            return (kept, [(header::CONTENT_ENCODING, "gzip")], gz.clone()).into_response();
        }
        // Between the head and the trailer that `gzip` writes.
        let body = gz.get(10..gz.len().saturating_sub(8)).unwrap_or_default();
        match miniz_oxide::inflate::decompress_to_vec_with_limit(body, MAX_FILE) {
            Ok(text) => (kept, text).into_response(),
            Err(e) => ApiError::internal(format!("the demo's texts: {e}")).into_response(),
        }
    }
}

#[cfg(test)]
mod tests;
