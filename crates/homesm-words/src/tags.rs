//! Which language a tag means, and each language's plural forms.

use crate::{Form, LANGUAGES};

/// The language of `languages` a tag means, in any case and with `_` for `-`:
/// the one it names in whole, else the one of its first part, so `de-AT` is
/// `de`. Norwegian is `nb`, whichever of its tags asks; Serbian is `sr-Latn`
/// and Chinese `zh-Hans`, whatever region or script. None for any other.
/// `ui/src/text/t.ts` (`knownLanguage`) finds the same in the browser, and
/// `tests/tags.json` holds the two to it.
pub fn known_in(languages: &[&'static str], tag: &str) -> Option<&'static str> {
    let tag = tag.trim();
    let find = |t: &str| languages.iter().find(|l| l.eq_ignore_ascii_case(t)).copied();
    if let Some(l) = find(tag) {
        return Some(l);
    }
    let first = tag
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    find(match first.as_str() {
        "no" | "nn" => "nb",
        "sr" => "sr-Latn",
        "zh" => "zh-Hans",
        f => f,
    })
}

/// The language HomeSM has for a tag.
pub fn known(tag: &str) -> Option<&'static str> {
    known_in(&LANGUAGES, tag)
}

/// The language HomeSM says something in to a reader of a tag: English where
/// it has none for it.
pub fn shown(tag: &str) -> &'static str {
    known(tag).unwrap_or("en")
}

/// The first language of an `Accept-Language` that HomeSM has, in the order
/// it is written and with its q-values not read.
pub fn asked(accept_language: &str) -> Option<&'static str> {
    accept_language
        .split(',')
        .find_map(|t| known(t.split(';').next().unwrap_or_default()))
}

/// The form a language has for a whole number (CLDR's cardinal rules).
pub fn plural(lang: &str, n: u64) -> Form {
    let (d, h) = (n % 10, n % 100);
    // The Romance languages count whole millions apart: "1 000 000 de jours".
    let millions = n != 0 && n.is_multiple_of(1_000_000);
    match lang {
        "ja" | "ko" | "th" | "zh-Hans" => Form::Other,
        "fr" | "pt" if n < 2 => Form::One,
        "es" | "fr" | "it" | "pt" if millions => Form::Many,
        "cs" | "sk" => match n {
            1 => Form::One,
            2..=4 => Form::Few,
            _ => Form::Other,
        },
        "pl" => match (n, d, h) {
            (1, ..) => Form::One,
            (_, 2..=4, h) if !(12..=14).contains(&h) => Form::Few,
            _ => Form::Many,
        },
        "uk" => match (d, h) {
            (1, h) if h != 11 => Form::One,
            (2..=4, h) if !(12..=14).contains(&h) => Form::Few,
            _ => Form::Many,
        },
        "hr" | "sr-Latn" => match (d, h) {
            (1, h) if h != 11 => Form::One,
            (2..=4, h) if !(12..=14).contains(&h) => Form::Few,
            _ => Form::Other,
        },
        "sl" => match h {
            1 => Form::One,
            2 => Form::Two,
            3 | 4 => Form::Few,
            _ => Form::Other,
        },
        "lt" => match (d, h) {
            (_, 11..=19) | (0, _) => Form::Other,
            (1, _) => Form::One,
            _ => Form::Few,
        },
        "lv" => match (d, h) {
            (_, 11..=19) | (0, _) => Form::Zero,
            (1, _) => Form::One,
            _ => Form::Other,
        },
        "ro" => match (n, h) {
            (1, _) => Form::One,
            (0, _) | (_, 1..=19) => Form::Few,
            _ => Form::Other,
        },
        _ if n == 1 => Form::One,
        _ => Form::Other,
    }
}
