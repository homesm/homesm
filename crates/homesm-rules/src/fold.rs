//! The one fold of a person's words that a `message` trigger matches with
//! and chat's search shares (docs/contracts/rules.md, "Chat"): lower case,
//! accents taken off, runs of spaces as one. A trigger's `contains` matches
//! where a word of the message begins; `starts_with` and `equals` look at
//! the whole text without the mention of the home.
//!
//! "Accents taken off" is what a decomposition into a letter and its marks
//! takes away: every combining mark, and the marks of the Latin letters that
//! carry them (é, ü, č, ș, also the stroke of đ, ł and ø). Letters of their
//! own stay as they are: ß, æ, œ, and the Cyrillic й, ї and ё, which are
//! letters of the Ukrainian and Russian alphabets, not accented ones; a
//! stress mark written over a Cyrillic vowel is a combining mark and goes.
//! Й, ї and ё typed as a letter and a combining mark (и + U+0306,
//! і + U+0308, е + U+0308) are composed into those letters first, so both
//! ways of writing them fold alike.
//!
//! What it does not cover: it is not a Unicode normalisation. Other letters
//! written with a combining mark lose the mark (ў typed as у + U+0306 folds
//! to у, while the precomposed ў stays ў); accented letters outside its
//! table keep their accents (the Vietnamese letters of U+1EA0–U+1EF9, Greek
//! with tonos, Latin Extended Additional); and compatibility forms (ligatures
//! such as ﬁ, full-width letters) are left as they are.

use crate::doc::Words;

/// The characters of a text that are looked at: a chat message is at most
/// 4,000 characters (docs/contracts/api.md, "Chat kept in HomeSM"), so
/// nothing longer is ever asked; more is not folded, which also bounds what
/// the fold writes.
pub const FOLD_LIMIT: usize = 4000;

/// The text folded: lower case, accents taken off, every run of white space
/// one space, none at the ends. At most [`FOLD_LIMIT`] characters of `text`
/// are read.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(FOLD_LIMIT * 4));
    let mut space = false;
    let mut it = text
        .chars()
        .take(FOLD_LIMIT)
        .flat_map(char::to_lowercase)
        .peekable();
    while let Some(l) = it.next() {
        if l.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        // Й, ї and ё written with a combining mark are those letters.
        let l = match (l, it.peek()) {
            ('и', Some('\u{0306}')) | ('і', Some('\u{0308}')) | ('е', Some('\u{0308}')) => {
                it.next();
                compose(l)
            }
            _ => l,
        };
        if is_mark(l) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(base(l));
    }
    out
}

/// The Cyrillic letter a base letter and its combining mark write: и + ˘
/// is й, і + ¨ is ї, е + ¨ is ё.
fn compose(base: char) -> char {
    match base {
        'и' => 'й',
        'і' => 'ї',
        'е' => 'ё',
        c => c,
    }
}

/// Whether a message's words match a trigger's `words`: any of its texts,
/// after both are folded. `text` is the message's words without the mention
/// of the home. A text that folds to nothing matches nothing.
pub fn words_match(words: &Words, text: &str) -> bool {
    let hay = fold(text);
    words.texts().iter().any(|w| {
        let needle = fold(w);
        !needle.is_empty()
            && match words {
                Words::Contains(_) => contains_at_word(&hay, &needle),
                Words::StartsWith(_) => hay.starts_with(&needle),
                Words::Equals(_) => hay == needle,
            }
    })
}

/// `needle` in `hay` where a word begins: at the start, or after a
/// character that is no letter or digit.
fn contains_at_word(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle)
        .any(|(i, _)| hay[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

/// A combining mark: an accent written as a character of its own.
fn is_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// A lower-case Latin letter without its accent; any other character as it
/// is.
fn base(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ơ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' | 'ư' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_written_with_a_combining_mark_folds_as_the_letter_itself() {
        // й, ї, ё precomposed and decomposed fold alike, in lower and upper case.
        assert_eq!(fold("Чай"), fold("Чаи\u{0306}"));
        assert_eq!(fold("ЧАЙ"), fold("ЧАИ\u{0306}"));
        assert_eq!(fold("чаи\u{0306}"), "чай");
        assert_eq!(fold("Її"), fold("І\u{0308}і\u{0308}"));
        assert_eq!(fold("і\u{0308}жак"), "їжак");
        assert_eq!(fold("ёлка"), fold("е\u{0308}лка"));
        assert_eq!(fold("Ёлка"), fold("Е\u{0308}лка"));
        // Without the mark they stay other letters.
        assert_ne!(fold("чай"), fold("чаи"));
        assert_ne!(fold("їжак"), fold("іжак"));
        // A stress mark over a vowel still goes.
        assert_eq!(fold("молоко\u{0301}"), "молоко");
        // A breve after another letter is dropped as any mark is.
        assert_eq!(fold("у\u{0306}"), "у");
    }

    #[test]
    fn starts_with_is_a_plain_beginning_of_the_text() {
        let w = Words::StartsWith(vec!["buy".into()]);
        assert!(words_match(&w, "buyer"));
        assert!(words_match(&w, "Buy milk"));
        assert!(!words_match(&w, "please buy"));
    }
}
