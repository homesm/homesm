//! The words of the lists' notifications in each person's language: a trip
//! to the shops (`shop`), an item falling due (`todo`) and a reward asked
//! for and answered (`more`); and what a chat is told and a list written
//! out as text says (`out`). The core's other
//! notifications are in English; these go to the household, often to
//! people who never open the settings. The texts are the languages' files'
//! (`homesm-words`). `{…}` is filled in by the caller.

use homesm_words::{Key, key};

use crate::core::{Core, lock};

homesm_words::words! {
    /// The words of one language.
    pub struct Words: "lists." {
        /// Someone went shopping: `{who}`, `{list}`.
        going,
        /// Someone went shopping, to everyone who lives in the home: `{who}`.
        family,
        /// The button that opens the list.
        open,
        /// Added during a trip: `{item}`, `{who}`.
        new,
        /// Who added it, when no one is named.
        someone,
        /// A reminder's title: `{list}`.
        due_title,
        /// After the items a reminder names: how many more, `{count}`.
        due_more,
        // More options: a reward asked for (`{who}`, `{reward}`, `{stars}`),
        // given and not given (`{reward}`, `{stars}`).
        claim,
        approved,
        declined,
        /// Stars given to a person (a power hunt's): `{stars}`.
        given,
    }
}

pub fn words(lang: &str) -> Words {
    Words::of(lang)
}

/// A person's language: their own, else the home's, else English.
pub fn language_of(core: &Core, person: &str) -> String {
    lock(&core.model).language_of(person)
}

/// The language a chat is answered in: its one person's, else the home's.
pub fn language_of_chat(core: &Core, one: Option<&str>) -> String {
    match one {
        Some(id) => language_of(core, id),
        None => lock(&core.model).home_language(),
    }
}

// ------------------------------------------------------------------ chats and files (lists/out.rs)

homesm_words::words! {
    /// What the core says of lists in a chat (`/buy`, `/list`) and writes into a
    /// list written out as text, in one language. `{…}` is filled in by the
    /// caller.
    pub struct OutWords: "lists." {
        /// The items in no section.
        section_other,
        /// Units after a number, as the add field reads them, in lower case.
        units,
        /// `/list`: what is to do, `{list}`, `{count}`.
        to_do,
        /// `/list` of a list with nothing to do: `{list}`.
        nothing,
        /// `/buy`: added, `{list}`, `{items}`.
        added,
        /// `/buy`: brought back, `{list}`, `{items}`.
        back,
        /// `/buy`: on the list already, `{list}`, `{items}`.
        there,
        /// `/buy` with nothing after it.
        buy_what,
        /// `/buy` with no shopping list the chat may change.
        no_shopping,
        /// `/list` naming none of the lists: `{name}`, `{lists}`.
        no_such,
        /// The chat's people may not change the list: `{list}`.
        may_not,
        /// The chat is nobody's channel, so it has no lists.
        nobody,
        /// The list is full: `{list}`.
        full,
    }
}

pub fn out_words(lang: &str) -> OutWords {
    OutWords::of(lang)
}

/// The usual sections' names, in the order of `shop::STANDARD`.
pub const SECTIONS: [Key; 12] = [
    key("lists.section_produce"),
    key("lists.section_bakery"),
    key("lists.section_meat"),
    key("lists.section_dairy"),
    key("lists.section_frozen"),
    key("lists.section_pantry"),
    key("lists.section_sweets"),
    key("lists.section_drinks"),
    key("lists.section_household"),
    key("lists.section_care"),
    key("lists.section_baby"),
    key("lists.section_pets"),
];

/// The items in no section.
pub const SECTION_OTHER: Key = key("lists.section_other");

/// The kinds' names, as the UI calls them, in the order of `Kind::ALL`.
pub const KINDS: [Key; 3] = [
    key("lists.kind_shopping"),
    key("lists.kind_todo"),
    key("lists.kind_chores"),
];

/// Parts of the words a shopping list is named by, in lower case, a space
/// between them.
pub const SHOPPING: Key = key("lists.shopping_words");
