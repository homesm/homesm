//! What the core and its modules say themselves, in the reader's language:
//! notifications, a chat's answers, files written out, the demo's entry page.
//! The texts of a language are one file, `words/<tag>.json`: flat keys by the
//! place they are said in (`alert.water`), `{blanks}` the caller fills, and
//! a text that counts as an object of CLDR's plural forms. English's file has
//! every key; what another lacks is English. The build packs the files into
//! the program (`build.rs`), and a language is unpacked when it is first said.
//!
//! A language is named by its BCP 47 tag, and [`known`] is the one place that
//! finds the language a tag means. A tag may say more of its reader: the
//! country whose way of writing numbers and dates they read, their clock and
//! their unit of temperatures ([`locale`]).

use std::sync::OnceLock;

mod forms;
mod regions;
mod tags;

pub use forms::{clock, clock_text, date, date_month, days, money, month, number, weekday, weekday_date};
pub use regions::{fahrenheit, is_country, locale};
pub use tags::{asked, known, known_in, plural, shown};

include!(concat!(env!("OUT_DIR"), "/packed.rs"));

/// CLDR's plural forms, in the order a text with forms is packed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

/// A text's place, from its name; [`key!`] finds it while compiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key(usize);

const fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The key of a name. In [`key!`], a name no language file has does not
/// compile.
pub const fn key(name: &str) -> Key {
    let mut i = 0;
    while i < KEYS.len() && !same(KEYS[i].as_bytes(), name.as_bytes()) {
        i += 1;
    }
    assert!(i < KEYS.len(), "no such text in words/en.json");
    Key(i)
}

/// The [`Key`] of a text's name, found while compiling: `key!("alert.water")`.
#[macro_export]
macro_rules! key {
    ($name:expr) => {
        const { $crate::key($name) }
    };
}

/// A struct with one text of an area in each field, and `of`, which reads
/// them in a language: `words! { pub struct Words: "alarm." { message, stop } }`.
#[macro_export]
macro_rules! words {
    ($(#[$meta:meta])* $vis:vis struct $name:ident: $area:literal { $($(#[$fm:meta])* $field:ident),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        $vis struct $name { $($(#[$fm])* pub $field: &'static str),* }
        impl $name {
            /// The words of a language (`de`, `de-AT`); English where it is not known.
            $vis fn of(lang: &str) -> Self {
                let lang = $crate::shown(lang);
                Self { $($field: $crate::text(lang, $crate::key!(concat!($area, stringify!($field))))),* }
            }
        }
    };
}

/// One pack of a language: its texts one after the other, and where each ends.
struct Table {
    texts: String,
    ends: Vec<u32>,
}

impl Table {
    fn unpack(lang: usize, pack: usize) -> Table {
        let texts = PACKED
            .get(lang)
            .and_then(|l| l.get(pack))
            .and_then(|(size, bytes)| miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, *size).ok())
            .and_then(|raw| String::from_utf8(raw).ok())
            .unwrap_or_default();
        let ends = texts.match_indices('\0').map(|(i, _)| i as u32).collect();
        Table { texts, ends }
    }

    fn get(&self, i: usize) -> &str {
        let start = match i.checked_sub(1) {
            Some(before) => self.ends.get(before).map(|e| *e as usize + 1),
            None => Some(0),
        };
        start
            .zip(self.ends.get(i))
            .and_then(|(s, e)| self.texts.get(s..*e as usize))
            .unwrap_or_default()
    }
}

const PACKS: usize = STARTS.len();

/// The languages that were said, unpacked and kept.
static TABLES: [[OnceLock<Table>; PACKS]; LANGUAGES.len()] =
    [const { [const { OnceLock::new() }; PACKS] }; LANGUAGES.len()];

/// The pack of a key, and the key's place in it.
fn place(key: Key) -> (usize, usize) {
    let pack = STARTS.iter().rposition(|s| *s <= key.0).unwrap_or(0);
    (pack, key.0 - STARTS.get(pack).copied().unwrap_or(0))
}

fn index(lang: &str) -> usize {
    LANGUAGES.iter().position(|l| *l == shown(lang)).unwrap_or(0)
}

fn raw(lang: usize, key: Key) -> &'static str {
    let (pack, at) = place(key);
    let of = |lang: usize| {
        TABLES
            .get(lang)
            .and_then(|t| t.get(pack))
            .map(|t| t.get_or_init(|| Table::unpack(lang, pack)).get(at))
            .unwrap_or_default()
    };
    match of(lang) {
        "" if lang != 0 => of(0),
        // Empty on purpose, as the build marks it.
        "\u{2}" => "",
        text => text,
    }
}

/// A text in a language (`de`, `de-AT`); English where the language is not
/// known or lacks the text.
pub fn text(lang: &str, key: Key) -> &'static str {
    raw(index(lang), key)
}

/// A text that counts, in the form its language has for `n`; `{count}` in it
/// is the caller's.
pub fn counted(lang: &str, key: Key, n: u64) -> &'static str {
    let mut i = index(lang);
    // A text the language lacks is English's, in English's form.
    let (pack, at) = place(key);
    if i != 0
        && TABLES
            .get(i)
            .and_then(|t| t.get(pack))
            .is_none_or(|t| t.get_or_init(|| Table::unpack(i, pack)).get(at).is_empty())
    {
        i = 0;
    }
    let forms = raw(i, key);
    let form = |f: Form| forms.split('\u{1}').nth(f as usize + 1).unwrap_or_default();
    match form(plural(LANGUAGES[i], n)) {
        "" => form(Form::Other),
        text => text,
    }
}

/// Reads texts of every language, one language after the other, until `f`
/// answers true; whether it did. A language nobody reads here is unpacked for
/// the call alone. `f` is given what reads a text of the language in hand.
pub fn in_any(mut f: impl FnMut(&dyn Fn(Key) -> String) -> bool) -> bool {
    (0..LANGUAGES.len()).any(|lang| {
        let held: [OnceLock<Table>; PACKS] = [const { OnceLock::new() }; PACKS];
        let read = |key: Key| {
            let (pack, at) = place(key);
            let kept = TABLES.get(lang).and_then(|t| t.get(pack)).and_then(OnceLock::get);
            match kept {
                Some(t) => t.get(at).to_owned(),
                None => held
                    .get(pack)
                    .map(|h| h.get_or_init(|| Table::unpack(lang, pack)).get(at).to_owned())
                    .unwrap_or_default(),
            }
        };
        f(&read)
    })
}

/// Fills `{name}` in a text with its value. A value is never looked into, so
/// one that holds braces stays as it is; a blank with no value stays too.
pub fn fill(text: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let value = from
            .find('}')
            .and_then(|end| Some((end, pairs.iter().find(|(k, _)| Some(*k) == from.get(1..end))?.1)));
        match value {
            Some((end, v)) => {
                out.push_str(v);
                rest = from.get(end + 1..).unwrap_or_default();
            }
            None => {
                out.push('{');
                rest = from.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// Two sentences, one after the other, as the language sets them: with a
/// space, or with none in Chinese and Japanese.
pub fn sentences(lang: &str, first: &str, second: &str) -> String {
    format!("{first}{}{second}", text(lang, key!("format.sentences")))
}

#[cfg(test)]
mod tests;
