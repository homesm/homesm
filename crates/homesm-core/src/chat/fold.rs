//! The fold of words (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Search"): what a search and a rule's `message` trigger compare
//! after, so that "Cafe" finds "café" and "MILK" finds "milk". There is one
//! fold, the rules crate's ([`homesm_rules::fold`]): lower case, accents
//! taken off, runs of spaces as one; й, ї and ё written as a letter with a
//! combining mark are those letters.
//!
//! A word, or the start of one, is found where the folded text has the
//! folded words at the start of a word ([`finds`]), as a trigger's
//! `contains` finds it.

pub use homesm_rules::fold;

/// Whether a folded text has the folded words `q` at the start of one of
/// its words: "buy" finds "buyer" and "to buy", not "rebuy". An empty `q`
/// finds nothing.
pub fn finds(text: &str, q: &str) -> bool {
    if q.is_empty() {
        return false;
    }
    text.match_indices(q)
        .any(|(i, _)| text[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_case_accents_off_and_one_space() {
        assert_eq!(fold("  Café  au\tLAIT\n\n"), "cafe au lait");
        assert_eq!(fold("Mléko, ČEŠNJE in Žganci"), "mleko, cesnje in zganci");
        assert_eq!(fold("Łódź"), "lodz");
        // A letter with a combining accent loses the accent too.
        assert_eq!(fold("Cafe\u{0301}"), "cafe");
        assert_eq!(fold(""), "");
        assert_eq!(fold(" \n "), "");
    }

    #[test]
    fn y_short_yi_and_yo_are_letters_of_their_own_written_either_way() {
        assert_eq!(fold("Йогурт"), "йогурт");
        assert_eq!(fold("И\u{0306}огурт"), "йогурт");
        assert_eq!(fold("Їжак і\u{0308}жак"), "їжак їжак");
        assert_eq!(fold("Ёлка е\u{0308}лка"), "ёлка ёлка");
        // Other Cyrillic letters are lower-cased and kept.
        assert_eq!(fold("МОЛОКО"), "молоко");
    }

    #[test]
    fn a_word_or_the_start_of_one() {
        let t = fold("Who buys the MILK? The buyer, at the café-bar");
        assert!(finds(&t, &fold("milk")));
        assert!(finds(&t, &fold("buy")), "the start of a word");
        assert!(finds(&t, &fold("buyer")));
        assert!(!finds(&t, &fold("uyer")), "not inside a word");
        assert!(finds(&t, &fold("Cafe")));
        assert!(finds(&t, &fold("bar")), "after a dash a word starts");
        assert!(finds(&t, &fold("the   buyer")), "words in a row");
        assert!(!finds(&t, &fold("milk the")));
        assert!(!finds(&t, ""));
        assert!(finds(&fold("йогурт"), &fold("Й")));
    }

    #[test]
    fn search_and_a_message_trigger_fold_alike() {
        // One fold: what search finds, a trigger's `contains` matches.
        let words = homesm_rules::doc::Words::Contains(vec!["good night".into()]);
        for said in ["Good  NIGHT, all", "gôod night"] {
            assert!(finds(&fold(said), &fold("good night")), "{said}");
            assert!(homesm_rules::words_match(&words, said), "{said}");
        }
    }
}
