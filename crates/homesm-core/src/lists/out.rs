//! A list and the outside (architecture.md A55; docs/contracts/api.md,
//! "Lists kept in HomeSM", "Assistants, chats and files"): the list an
//! assistant or a chat means, read for an AI assistant (the MCP tool
//! `read_list`) and for a chat (`/list`), added to from a chat (`/buy milk 2
//! l`), and a list written out to a file and brought in from one: plain
//! text, one item per line, for shopping; iCalendar's to-dos (`VTODO`, in
//! `homesm_ical::todo`) for to-do lists and chores.
//!
//! When no list is named, the home's main list of the kind is meant (when
//! the one asking may see it; else the first of the kind they may), and
//! every answer names the list. A chat reads what is typed after `/buy` as
//! the add field does: a number with a unit first or last is the quantity.
//! A file brought in is read whole and its items added as one change: one
//! write to disk, one message to screens, no `item_added` for each, and
//! nothing twice (a text the list has stays as it is, one ticked off or
//! remembered comes back).

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use homesm_base::time::now_ms;
use homesm_base::{Cause, CauseBy};
use homesm_ical::kept::When;
use homesm_ical::todo as vtodo;
use homesm_words::Key;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::shop::{self, Given, STANDARD, Section};
use super::todo::{self, Repeat, Share};
use super::words::{KINDS, OutWords, SECTION_OTHER, SECTIONS, language_of, language_of_chat, out_words};
use super::{Act, Added, Due, Item, Kind, MODULE, More, R, Remembered};
use crate::api::{ApiError, Auth, Body, Principal};
use crate::core::{Core, lock};
use crate::model::{Model, Right, Rights};

/// The largest file brought in.
pub const MAX_FILE: usize = 512 * 1024;
/// Items read from one file: a list's worth; more are left out.
pub const MAX_BRING: usize = super::MAX_ITEMS;
/// Items one `/buy` adds, one a line.
pub const MAX_BUY: usize = 20;
/// Items one `/list` names; more are counted.
const CHAT_ITEMS: usize = 30;
/// Characters of one answer in a chat, within a message's 4,000.
const CHAT_CHARS: usize = 3_500;
/// The words a chat's commands take for lists.
pub const CHAT_WORDS: [&str; 2] = ["buy", "list"];

// ------------------------------------------------------------------ the list meant

/// A home's lists of a kind, the first added first.
fn of_kind(core: &Core, home: &str, kind: Option<Kind>) -> Vec<String> {
    let mut lists: Vec<(i64, String)> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE && d.home == home)
        .map(|d| (d.added, d.id.clone()))
        .collect();
    lists.sort();
    let l = lock(&core.lists);
    lists
        .into_iter()
        .filter(|(_, id)| kind.is_none_or(|k| l.settings.get(id).is_some_and(|s| s.kind == k)))
        .map(|(_, id)| id)
        .collect()
}

/// The list meant by a kind: the home's main list of it when `ok` holds for
/// it, else the first of the kind for which it does.
fn meant(core: &Core, home: &str, kind: Kind, ok: impl Fn(&str) -> bool) -> Option<String> {
    if let Some(main) = super::default_list(core, home, kind).filter(|m| ok(m)) {
        return Some(main);
    }
    of_kind(core, home, Some(kind)).into_iter().find(|id| ok(id))
}

fn kind_of(core: &Core, list: &str) -> Kind {
    let l = lock(&core.lists);
    l.settings.get(list).map_or(Kind::Todo, |s| s.kind)
}

fn name_of(core: &Core, list: &str) -> String {
    lock(&core.model)
        .devices
        .get(list)
        .map(|d| d.name.clone())
        .unwrap_or_default()
}

/// A list a person names in words: its name (in any case), the beginning of
/// its name, or its kind in any of the languages.
fn named(core: &Core, home: &str, words: &str, ok: impl Fn(&str) -> bool) -> Option<String> {
    let want = words.trim().to_lowercase();
    let seen: Vec<(String, String)> = of_kind(core, home, None)
        .into_iter()
        .filter(|id| ok(id))
        .map(|id| {
            let n = name_of(core, &id).to_lowercase();
            (id, n)
        })
        .collect();
    if let Some((id, _)) = seen.iter().find(|(_, n)| *n == want) {
        return Some(id.clone());
    }
    let starts: Vec<&String> = seen
        .iter()
        .filter(|(_, n)| n.starts_with(&want))
        .map(|(id, _)| id)
        .collect();
    if starts.len() == 1 {
        return starts.first().map(|s| (*s).clone());
    }
    let kind = Kind::ALL
        .into_iter()
        .find(|k| k.as_str() == want || (*k == Kind::Todo && want == "to-do"))
        .or_else(|| {
            let mut found = None;
            homesm_words::in_any(|text| {
                found = Kind::ALL
                    .into_iter()
                    .zip(KINDS)
                    .find(|(_, name)| text(*name).to_lowercase() == want)
                    .map(|(k, _)| k);
                found.is_some()
            });
            found
        })?;
    meant(core, home, kind, ok)
}

// ------------------------------------------------------------------ words

fn kind_words(k: Kind) -> &'static str {
    match k {
        Kind::Shopping => "shopping",
        Kind::Todo => "to-do",
        Kind::Chores => "chores",
    }
}

/// A section's name: its own, or the usual one's in a language.
fn section_name(lang: &str, sections: &[Section], id: Option<&str>) -> String {
    if let Some(n) = sections
        .iter()
        .find(|s| Some(s.id.as_str()) == id)
        .and_then(|s| s.name.clone())
    {
        return n;
    }
    let usual = STANDARD
        .iter()
        .zip(SECTIONS)
        .find(|((s, _, _), _)| Some(*s) == id);
    homesm_words::text(lang, usual.map_or(SECTION_OTHER, |(_, key)| key)).to_owned()
}

fn quantity_of(it: &Item) -> Option<&str> {
    it.more.shop.as_deref().and_then(|f| f.quantity.as_deref())
}

fn section_of(it: &Item) -> Option<&str> {
    it.more.shop.as_deref().and_then(|f| f.section.as_deref())
}

/// An item as a chat and a file write it: "Milk, 2 l".
fn item_words(it: &Item) -> String {
    match quantity_of(it) {
        Some(q) => format!("{}, {q}", it.text),
        None => it.text.clone(),
    }
}

/// The items to do, as a person reads them: on a shopping list by the
/// list's sections in their order (those in none last), else what is
/// Important first; each in its place.
fn to_do(core: &Core, list: &str) -> (Vec<Item>, Vec<Section>) {
    let shopping = kind_of(core, list) == Kind::Shopping;
    let l = lock(&core.lists);
    let sections = shop::sections_of(&l, list);
    let mut open: Vec<Item> = l
        .items
        .get(list)
        .map(|v| v.iter().filter(|i| !i.done).cloned().collect())
        .unwrap_or_default();
    if shopping {
        let order = |it: &Item| {
            section_of(it)
                .and_then(|s| sections.iter().position(|x| x.id == s))
                .unwrap_or(usize::MAX)
        };
        open.sort_by_key(|it| (order(it), it.position));
    } else {
        open.sort_by_key(|it| (!todo::todo_of(it).is_some_and(|t| t.important), it.position));
    }
    (open, sections)
}

// ------------------------------------------------------------------ reading a quantity

/// Units every language writes.
const UNIVERSAL: [&str; 9] = ["g", "kg", "mg", "l", "ml", "cl", "dl", "x", "×"];

fn is_unit(s: &str, units: &[&str]) -> bool {
    let l = s.to_lowercase();
    let l = l.strip_suffix('.').unwrap_or(&l);
    UNIVERSAL.contains(&l) || units.contains(&l)
}

/// A number: 2, 1.5, 1,5, 1/2, ½.
fn is_number(s: &str) -> bool {
    if matches!(s, "½" | "¼" | "¾" | "⅓") {
        return true;
    }
    if let Some((a, b)) = s.split_once('/') {
        return !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit());
    }
    let (a, b) = match s.split_once(['.', ',']) {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    !a.is_empty()
        && a.bytes().all(|c| c.is_ascii_digit())
        && b.is_none_or(|b| !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()))
}

/// A number with its unit written to it: 2kg, 500g, 1.5l, 3x, 3×, x3.
fn is_joined(s: &str, units: &[&str]) -> bool {
    if let Some(n) = s.strip_prefix(['x', '×']) {
        return !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit());
    }
    let split = s
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.' || *c == ','))
        .map_or(s.len(), |(i, _)| i);
    let (num, unit) = s.split_at(split);
    let letters = unit.chars().count();
    is_number(num)
        && (unit == "×"
            || ((1..=5).contains(&letters) && unit.chars().all(char::is_alphabetic) && is_unit(unit, units)))
}

/// A quantity at token `i` (and the one after): how many tokens it takes.
fn quantity_at(toks: &[&str], i: usize, units: &[&str]) -> Option<usize> {
    let tok = toks.get(i)?;
    if is_joined(tok, units) {
        return Some(1);
    }
    if !is_number(tok) {
        return None;
    }
    Some(match toks.get(i + 1) {
        Some(next) if is_unit(next, units) => 2,
        _ => 1,
    })
}

/// Reads a text as the add field reads it (ui/src/lists/shop/read.ts): a
/// quantity first ("2 kg flour"), else last ("milk 2 l", "milk, 2 l"); the
/// rest is the item's text, without the comma before a quantity. A text that
/// would be left empty is itself.
pub fn read_quantity(line: &str, units: &[&str]) -> (String, Option<String>) {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let (from, n) = match quantity_at(&toks, 0, units) {
        Some(n) => (0, n),
        None if toks.len() > 1 => {
            let last = toks.len() - 1;
            match (is_unit(toks[last], units), quantity_at(&toks, last - 1, units)) {
                (true, Some(2)) => (last - 1, 2),
                _ => match quantity_at(&toks, last, units) {
                    Some(n) => (last, n),
                    None => return (toks.join(" "), None),
                },
            }
        }
        None => return (toks.join(" "), None),
    };
    let quantity = toks[from..from + n].join(" ");
    let rest: Vec<&str> = toks
        .iter()
        .enumerate()
        .filter(|(i, _)| *i < from || *i >= from + n)
        .map(|(_, t)| *t)
        .collect();
    let text = rest
        .join(" ")
        .trim_end_matches([',', ';', ':', '-', '–', '—'])
        .trim()
        .to_owned();
    if text.is_empty() {
        return (toks.join(" "), None);
    }
    (text, Some(quantity))
}

/// Whether a text is a quantity and nothing more: "2 l", "3×".
fn is_quantity(s: &str, units: &[&str]) -> bool {
    let toks: Vec<&str> = s.split_whitespace().collect();
    !toks.is_empty() && quantity_at(&toks, 0, units) == Some(toks.len())
}

fn units_of(w: &OutWords) -> Vec<&'static str> {
    w.units.split(' ').filter(|u| !u.is_empty()).collect()
}

// ------------------------------------------------------------------ written out

/// Items a rule's `list_items()` says, of all its lists together.
pub const MAX_SAID: usize = 50;

/// The items to do on a list as a message says them, in the order a person
/// reads them: "Apples (1 kg)".
pub fn open_words(core: &Core, list: &str) -> Vec<String> {
    to_do(core, list)
        .0
        .iter()
        .map(|it| match quantity_of(it) {
            Some(q) => format!("{} ({q})", it.text),
            None => it.text.clone(),
        })
        .collect()
}

/// What is to do on a list as plain text, one item per line in the order of
/// the shop: under each section's name with a colon when the list has items
/// in more than one, those in none last; "Milk, 2 l".
pub fn text_of(core: &Core, list: &str, lang: &str) -> String {
    let (open, sections) = to_do(core, list);
    let shopping = kind_of(core, list) == Kind::Shopping;
    let mut groups: Vec<(Option<&str>, Vec<&Item>)> = Vec::new();
    for it in &open {
        let s = if shopping { section_of(it) } else { None };
        match groups.last_mut() {
            Some((g, v)) if *g == s => v.push(it),
            _ => groups.push((s, vec![it])),
        }
    }
    let headed = groups.len() > 1 || groups.first().is_some_and(|(s, _)| s.is_some());
    let mut out = String::new();
    for (s, items) in groups {
        if headed {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&section_name(lang, &sections, s));
            out.push_str(":\n");
        }
        for it in items {
            out.push_str(&item_words(it));
            out.push('\n');
        }
    }
    out
}

/// A person's address in a file of to-dos.
fn address_of(person: &str) -> String {
    format!("urn:homesm:person:{person}")
}

/// A list's items as iCalendar to-dos: those ticked off with when, notes
/// included (`notes`, by item), the people each is for as attendees.
fn todos_of(core: &Core, list: &str, notes: &HashMap<String, String>) -> Vec<vtodo::Todo> {
    let items: Vec<Item> = lock(&core.lists).items.get(list).cloned().unwrap_or_default();
    let m = lock(&core.model);
    items
        .into_iter()
        .map(|it| {
            let t = todo::todo_of(&it);
            let attendees = t
                .map(|t| {
                    t.people
                        .iter()
                        .map(|p| vtodo::Attendee {
                            name: m.people.get(&**p).map(|x| x.name.clone()),
                            address: address_of(p),
                            completed: t.shares.iter().any(|s| s.person == *p),
                        })
                        .collect()
                })
                .unwrap_or_default();
            vtodo::Todo {
                uid: format!("{}@homesm", it.id),
                summary: it.text.clone(),
                due: it.due.map(|d| match d {
                    Due::Date(d) => When::Day(d),
                    Due::At(t) => When::At(t),
                }),
                repeat: t.and_then(|t| t.repeat.as_ref()).map(|r| r.rule.to_string()),
                after_done: t.and_then(|t| t.repeat.as_ref()).is_some_and(|r| r.after_done),
                notes: notes.get(&it.id).cloned(),
                priority: if t.is_some_and(|t| t.important) { 1 } else { 0 },
                attendees,
                completed: it.done.then_some(it.done_at.unwrap_or(it.changed)),
                created: Some(it.added),
                changed: Some(it.changed),
            }
        })
        .collect()
}

// ------------------------------------------------------------------ brought in

/// An item read from a file, to be brought in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Incoming {
    pub text: String,
    pub quantity: Option<String>,
    pub section: Option<String>,
    pub due: Option<Due>,
    pub todo: Option<todo::Todo>,
    pub note: Option<String>,
    /// Ticked off then.
    pub done_at: Option<i64>,
}

/// What bringing in came to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Brought {
    /// New on the list.
    pub added: usize,
    /// Ticked off before, or remembered, and back.
    pub back: usize,
    /// On the list already, or twice in the file.
    pub already: usize,
    /// Not read: a line past the limits, a text too long, a line ticked off.
    pub left_out: usize,
}

/// A line's mark that it is ticked off: `[x]`, `☑`, `✓`.
const DONE_MARKS: [&str; 6] = ["[x]", "[X]", "☑", "✓", "✔", "✅"];
/// Marks before an item to do: bullets and empty boxes.
const BULLETS: [&str; 9] = ["[ ]", "[]", "☐", "□", "-", "*", "•", "–", "+"];

/// A line without its bullet or number; `None` when it is marked done.
fn unmarked(line: &str) -> Option<&str> {
    let mut s = line.trim();
    loop {
        if DONE_MARKS.iter().any(|m| s.starts_with(*m)) {
            return None;
        }
        match BULLETS.iter().find(|b| s.starts_with(**b)) {
            Some(b) => s = s[b.len()..].trim_start(),
            None => break,
        }
    }
    // "1." or "1)" before the text.
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && digits <= 3 && s[digits..].starts_with(['.', ')']) && s[digits + 1..].starts_with(' ') {
        s = s[digits + 1..].trim_start();
    }
    Some(s)
}

/// The names a list's sections are read by: the usual names of those nobody
/// renamed, in lower case, each with its section, none for Other's.
type Names = Vec<(String, Option<String>)>;

fn usual_names(sections: &[Section], text: &dyn Fn(Key) -> String) -> Names {
    let unnamed = |id: &str| sections.iter().any(|s| s.id == id && s.name.is_none());
    STANDARD
        .iter()
        .zip(SECTIONS)
        .filter(|((id, _, _), _)| unnamed(id))
        .map(|((id, _, _), key)| (text(key).to_lowercase(), Some((*id).to_owned())))
        .chain(std::iter::once((text(SECTION_OTHER).to_lowercase(), None)))
        .collect()
}

/// A heading's section: one of the list's by its name in the reader's
/// language or in any other, `Some(None)` for Other, `None` for none of them.
/// `every` holds the names in every language once one needed them.
fn heading(
    name: &str,
    sections: &[Section],
    lang: &str,
    every: &mut Option<Names>,
) -> Option<Option<String>> {
    let want = name.trim().to_lowercase();
    let own = |s: &&Section| s.id == want || s.name.as_ref().is_some_and(|n| n.to_lowercase() == want);
    if let Some(s) = sections.iter().find(own) {
        return Some(Some(s.id.clone()));
    }
    let find = |names: &Names| names.iter().find(|(n, _)| *n == want).map(|(_, s)| s.clone());
    let read = |key: Key| homesm_words::text(lang, key).to_owned();
    find(&usual_names(sections, &read)).or_else(|| {
        find(every.get_or_insert_with(|| {
            let mut all = Vec::new();
            homesm_words::in_any(|text| {
                all.extend(usual_names(sections, text));
                false
            });
            all
        }))
    })
}

/// Reads plain text: one item per line, its bullet or box left out (a line
/// ticked off, `[x]`, is left out). On a shopping list a quantity is read
/// as the add field reads it ("2 kg flour", "milk, 2 l", "milk (2 l)"), and
/// a line that ends with a colon ("Dairy:") is the section of the lines
/// after it when it names one of the list's. Answers the items and how
/// many lines were left out.
pub fn read_text(text: &str, shopping: bool, sections: &[Section], lang: &str) -> (Vec<Incoming>, usize) {
    let w = out_words(lang);
    let units = units_of(&w);
    let mut out: Vec<Incoming> = Vec::new();
    let mut left_out = 0;
    let mut section: Option<String> = None;
    let mut every: Option<Names> = None;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        // "Dairy:", or a heading as Markdown writes it, "## Dairy".
        let markdown = line
            .strip_prefix('#')
            .map(|h| h.trim_start_matches('#'))
            .filter(|h| h.starts_with(' '));
        if let Some(h) = line.strip_suffix(':').or(markdown) {
            if shopping {
                section = heading(h, sections, lang, &mut every).flatten();
            }
            continue;
        }
        let Some(line) = unmarked(line) else {
            left_out += 1;
            continue;
        };
        if out.len() >= MAX_BRING {
            left_out += 1;
            continue;
        }
        let (text, quantity) = if shopping {
            // "Milk (2 l)": a quantity in brackets at the end.
            match line.strip_suffix(')').and_then(|l| l.rsplit_once('(')) {
                Some((t, q)) if !t.trim().is_empty() && is_quantity(q, &units) => {
                    (t.trim().to_owned(), Some(q.trim().to_owned()))
                }
                _ => read_quantity(line, &units),
            }
        } else {
            (line.to_owned(), None)
        };
        if text.chars().count() > super::MAX_TEXT
            || quantity
                .as_ref()
                .is_some_and(|q| q.chars().count() > shop::MAX_QUANTITY)
        {
            left_out += 1;
            continue;
        }
        out.push(Incoming {
            text,
            quantity,
            section: section.clone(),
            ..Incoming::default()
        });
    }
    (out, left_out)
}

/// Whether a person is one of a home's.
fn of_home(m: &Model, home: &str, person: &str) -> bool {
    m.people.contains_key(person) && (!m.building.on || m.building.membership(home, person).is_some())
}

/// The person of a home an attendee is: by HomeSM's address, else by their
/// whole name, else by a first name only one has.
fn person_of(m: &Model, home: &str, a: &vtodo::Attendee) -> Option<String> {
    if let Some(id) = a
        .address
        .strip_prefix("urn:homesm:person:")
        .filter(|id| of_home(m, home, id))
    {
        return Some(id.to_owned());
    }
    let name = a.name.as_deref()?.trim().to_lowercase();
    let people: Vec<&crate::model::Person> = m.people.values().filter(|p| of_home(m, home, &p.id)).collect();
    let whole: Vec<&&crate::model::Person> =
        people.iter().filter(|p| p.name.to_lowercase() == name).collect();
    if let [p] = whole.as_slice() {
        return Some(p.id.clone());
    }
    let first: Vec<&&crate::model::Person> = people
        .iter()
        .filter(|p| {
            p.name
                .split_whitespace()
                .next()
                .is_some_and(|f| f.to_lowercase() == name)
        })
        .collect();
    match first.as_slice() {
        [p] => Some(p.id.clone()),
        _ => None,
    }
}

/// A note as an item keeps it: line breaks kept, other control characters
/// as spaces, at most 500 characters.
fn note_of(s: &str) -> Option<String> {
    let n: String = s
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .take(todo::MAX_NOTE)
        .collect();
    let n = n.trim();
    (!n.is_empty()).then(|| n.to_owned())
}

/// To-dos read from a file as items of a list of a home: the people each
/// names who are of the home (at most 10), Important for a high priority,
/// a repeat the list takes (else none), its note, ticked off when it was.
pub fn from_todos(m: &Model, home: &str, todos: Vec<vtodo::Todo>, now: i64) -> (Vec<Incoming>, usize) {
    let mut out = Vec::new();
    let mut left_out = 0;
    for t in todos {
        let text: String = t.summary.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || out.len() >= MAX_BRING {
            left_out += 1;
            continue;
        }
        let due = t.due.map(|d| match d {
            When::Day(d) => Due::Date(d),
            When::At(x) => Due::At(x),
        });
        let mut people: Vec<Box<str>> = Vec::new();
        let mut shares: Vec<Share> = Vec::new();
        for a in &t.attendees {
            let Some(p) = person_of(m, home, a) else { continue };
            if people.iter().any(|x| **x == *p) || people.len() >= todo::MAX_FOR {
                continue;
            }
            if a.completed {
                shares.push(Share {
                    person: p.as_str().into(),
                    at: t.completed.or(t.changed).unwrap_or(now).min(now),
                });
            }
            people.push(p.into());
        }
        if people.len() < 2 {
            shares.clear();
        }
        let repeat = t
            .repeat
            .as_deref()
            .filter(|r| todo::check_rule(r, t.after_done).is_ok() && (t.after_done || due.is_some()))
            .map(|r| Repeat {
                rule: r.into(),
                after_done: t.after_done,
            });
        let fields = todo::Todo {
            important: t.is_high(),
            people: people.into_boxed_slice(),
            shares: shares.into_boxed_slice(),
            repeat,
            ..todo::Todo::default()
        };
        out.push(Incoming {
            text,
            due,
            todo: (fields != todo::Todo::default()).then_some(fields),
            note: t.notes.as_deref().and_then(note_of),
            done_at: t.completed.map(|c| c.min(now)),
            ..Incoming::default()
        });
    }
    (out, left_out)
}

/// Brings items into a list as one change: a text the list has to do stays
/// as it is, one ticked off comes back to do, one the list remembers comes
/// back with what it had (unless the file gives a quantity or a section),
/// any other is new, until the list holds 500. Written to disk at once, sent
/// to screens in one message, without an `item_added` for each.
pub async fn bring_in(
    core: &Arc<Core>,
    list: &str,
    incoming: Vec<Incoming>,
    act: &Act,
    left_out: usize,
) -> Result<Brought, ApiError> {
    let mut b = Brought {
        left_out,
        ..Brought::default()
    };
    // What the list remembers of the texts it does not have.
    let keys: Vec<String> = {
        let l = lock(&core.lists);
        let items = l.items.get(list).ok_or_else(|| ApiError::not_found("list"))?;
        let mut keys: Vec<String> = incoming
            .iter()
            .map(|i| super::key_of(&i.text))
            .filter(|k| !items.iter().any(|x| super::key_of(&x.text) == *k))
            .collect();
        keys.sort();
        keys.dedup();
        keys
    };
    let remembered: HashMap<String, Remembered> = if keys.is_empty() {
        HashMap::new()
    } else {
        let list2 = list.to_owned();
        core.db
            .call(move |dbs| {
                let mut out = HashMap::new();
                for k in keys {
                    if let Some(r) = super::remembered_row(&dbs.home, &list2, &k).map_err(super::sql)? {
                        out.insert(k, r);
                    }
                }
                Ok(out)
            })
            .await?
    };
    let mut seen: Vec<String> = Vec::new();
    let mut befores: Vec<Item> = Vec::new();
    let mut news: Vec<String> = Vec::new();
    let mut rows: Vec<Item> = Vec::new();
    let mut notes: Vec<(String, String)> = Vec::new();
    {
        let mut l = lock(&core.lists);
        for inc in incoming {
            let key = super::key_of(&inc.text);
            if seen.contains(&key) {
                b.already += 1;
                continue;
            }
            seen.push(key.clone());
            let given = Given {
                quantity: inc.quantity.clone().map(Some),
                section: inc.section.clone().map(Some),
            };
            let more = shop::new_more(&l, list, &given, remembered.get(&key));
            let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
            if items
                .iter()
                .any(|i| !i.done && super::same_text(&i.text, &inc.text))
            {
                b.already += 1;
                continue;
            }
            if let Some(it) = items
                .iter_mut()
                .filter(|i| i.done && super::same_text(&i.text, &inc.text))
                .max_by_key(|i| i.done_at)
            {
                if inc.done_at.is_some() {
                    b.already += 1;
                    continue;
                }
                befores.push(it.clone());
                it.done = false;
                it.done_at = None;
                it.done_by = None;
                it.due = inc.due;
                it.added = act.at;
                it.added_by = act.by.clone();
                it.changed = it.changed.max(act.at);
                shop::apply(it, &given);
                if let Some(t) = inc.todo {
                    it.more.todo = Some(Box::new(t));
                }
                if let Some(n) = inc.note {
                    it.more.noted = true;
                    notes.push((it.id.clone(), n));
                }
                rows.push(it.clone());
                b.back += 1;
                continue;
            }
            if items.len() >= super::MAX_ITEMS {
                b.left_out += 1;
                continue;
            }
            let r = remembered.get(&key);
            let it = Item {
                id: homesm_base::ids::new("i_"),
                text: r.map_or_else(|| inc.text.clone(), |r| r.text.clone()),
                done: inc.done_at.is_some(),
                due: inc.due,
                added: act.at,
                added_by: act.by.clone(),
                done_at: inc.done_at,
                done_by: None,
                position: super::last_position(items),
                changed: act.at,
                more: More {
                    todo: inc.todo.map(Box::new),
                    noted: inc.note.is_some(),
                    ..more
                },
            };
            if let Some(n) = inc.note {
                notes.push((it.id.clone(), n));
            }
            news.push(it.id.clone());
            items.push(it.clone());
            rows.push(it);
            if r.is_some() {
                b.back += 1;
            } else {
                b.added += 1;
            }
        }
    }
    if rows.is_empty() {
        return Ok(b);
    }
    let (list2, rows2) = (list.to_owned(), rows.clone());
    let written = core
        .db
        .call(move |dbs| {
            super::write_items(&dbs.home, &list2, &rows2)?;
            todo::write_notes(&dbs.home, &notes).map_err(super::sql)
        })
        .await;
    if let Err(e) = written {
        if let Some(items) = lock(&core.lists).items.get_mut(list) {
            items.retain(|i| !news.contains(&i.id));
            for was in befores {
                if let Some(x) = items.iter_mut().find(|x| x.id == was.id) {
                    *x = was;
                }
            }
        }
        return Err(ApiError::internal(e));
    }
    super::send_items(core, list, super::items_json(core, list, &rows));
    super::publish_counts(core, list, None);
    core.lists_wake.notify_one();
    Ok(b)
}

// ------------------------------------------------------------------ an AI assistant

/// A moment of the home, as an assistant reads it: `2026-11-12 17:00` in
/// the home's time zone, or a date alone.
fn due_words(m: &Model, home: &str, d: &Due) -> String {
    match d {
        Due::Date(_) => d.text(),
        Due::At(t) => {
            let c = m.tz_of(home).civil(*t);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                c.year, c.month, c.day, c.hour, c.minute
            )
        }
    }
}

/// The lists a person sees, as `read_list` answers them without items.
fn overview(core: &Core, p: &Principal) -> Vec<Json> {
    of_kind(core, &p.home, None)
        .into_iter()
        .filter(|id| p.device_right(&lock(&core.model), id) >= Right::See)
        .filter_map(|id| super::list_json(core, &id))
        .map(|v| json!({ "id": v["id"], "name": v["name"], "kind": v["kind"], "default": v["default"], "open": v["open"], "due": v["due"] }))
        .collect()
}

fn overview_words(lists: &[Json]) -> String {
    lists
        .iter()
        .map(|v| {
            let kind = Kind::parse(v["kind"].as_str().unwrap_or_default()).map_or("", kind_words);
            let main = if v["default"] == true { ", main" } else { "" };
            format!(
                "{} [{}] ({kind}{main}): {} to do",
                v["name"].as_str().unwrap_or_default(),
                v["id"].as_str().unwrap_or_default(),
                v["open"]
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// What `read_list` answers: one list with its items to do (and those ticked
/// off, with `done`), named by its id, else the home's main list of `kind`
/// as the person may see it; and every list the person sees. Without either,
/// the lists alone. The text names the list first.
pub fn read_for_assistant(
    core: &Core,
    p: &Principal,
    list: Option<&str>,
    kind: Option<&str>,
    done: bool,
) -> Result<(String, Json), ApiError> {
    let sees = |id: &str| {
        let m = lock(&core.model);
        m.devices.get(id).is_some_and(|d| d.module == MODULE) && p.device_right(&m, id) >= Right::See
    };
    let lists = overview(core, p);
    let id = match (list, kind) {
        (Some(id), _) => {
            if !sees(id) {
                return Err(ApiError::not_found("list"));
            }
            id.to_owned()
        }
        (None, Some(k)) => {
            let k = Kind::parse(k).ok_or_else(|| ApiError::invalid("/kind", "shopping, todo or chores"))?;
            meant(core, &p.home, k, sees).ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("there is no {} list you may see", kind_words(k)),
                )
            })?
        }
        (None, None) => {
            let text = match lists.len() {
                0 => "There are no lists you may see.".to_owned(),
                1 => format!("1 list: {}.", overview_words(&lists)),
                n => format!(
                    "{n} lists: {}. Name one with list, or a kind with kind.",
                    overview_words(&lists)
                ),
            };
            return Ok((text, json!({ "lists": lists })));
        }
    };
    let mut v = super::list_with_items(core, &id, super::more::Reader::Person(p))
        .ok_or_else(|| ApiError::not_found("list"))?;
    let kind = kind_of(core, &id);
    let (open, sections) = to_do(core, &id);
    let ticked: Vec<Item> = if done {
        lock(&core.lists)
            .items
            .get(&id)
            .map(|v| v.iter().filter(|i| i.done).cloned().collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if !done && let Some(items) = v["items"].as_array_mut() {
        items.retain(|i| i["done"] != true);
    }
    let m = lock(&core.model);
    let name = v["name"].as_str().unwrap_or_default().to_owned();
    let what = if v["default"] == true {
        format!("the home's main {} list", kind_words(kind))
    } else {
        format!("a {} list", kind_words(kind))
    };
    let mut text = format!("{name} [{id}], {what}: {} to do", open.len());
    if let Some(n) = v["due"].as_u64().filter(|n| *n > 0) {
        text.push_str(&format!(", {n} due"));
    }
    if done {
        text.push_str(&format!(", {} ticked off", ticked.len()));
    }
    text.push('.');
    let line = |it: &Item, text: &mut String| {
        text.push_str("\n- ");
        if it.done {
            text.push_str("[done] ");
        }
        text.push_str(&item_words(it));
        if kind == Kind::Shopping && section_of(it).is_some() {
            text.push_str(&format!(" ({})", section_name("en", &sections, section_of(it))));
        }
        if let Some(d) = &it.due {
            text.push_str(&format!(", due {}", due_words(&m, &p.home, d)));
        }
        if let Some(t) = todo::todo_of(it) {
            if !t.people.is_empty() {
                let names: Vec<String> = t
                    .people
                    .iter()
                    .filter_map(|x| m.people.get(&**x).map(|p| p.name.clone()))
                    .collect();
                text.push_str(&format!(", for {}", names.join(" and ")));
            }
            if t.repeat.is_some() {
                text.push_str(", repeats");
            }
            if t.important {
                text.push_str(", important");
            }
        }
    };
    for it in open.iter().chain(ticked.iter()) {
        line(it, &mut text);
    }
    drop(m);
    let others: Vec<Json> = lists.iter().filter(|x| x["id"] != id.as_str()).cloned().collect();
    if !others.is_empty() {
        text.push_str(&format!("\nOther lists: {}.", overview_words(&others)));
    }
    if kind != Kind::Shopping || open.is_empty() {
        v.as_object_mut().map(|o| o.remove("sections"));
    }
    Ok((text, json!({ "list": v, "lists": lists })))
}

// ------------------------------------------------------------------ a chat

/// The people a chat is a channel of, in its home, whose hours are now:
/// their ids and rights there.
pub(crate) fn chat_people(core: &Core, device: &str, home: &str) -> Vec<(String, Rights)> {
    let m = lock(&core.model);
    let channels = lock(&core.channels);
    let tz = m.tz_of(home).clone();
    let now = now_ms();
    let mut out: Vec<(String, Rights)> = channels
        .all()
        .filter(|(_, chs)| chs.iter().any(|(d, _)| d == device))
        .filter_map(|(id, _)| {
            let p = m.people.get(id)?;
            if p.rights.valid.as_ref().is_some_and(|v| !v.open_at(&tz, now)) {
                return None;
            }
            Some((id.clone(), crate::building::rights_in(&m, p, home)?))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The widest right any of a chat's people has on a list.
fn chat_right(core: &Core, people: &[(String, Rights)], list: &str) -> Right {
    let m = lock(&core.model);
    people
        .iter()
        .map(|(id, r)| m.right_of(Some(id), r, list))
        .max()
        .unwrap_or(Right::None)
}

/// A list's items for a chat, one a line, at most [`CHAT_ITEMS`] and
/// [`CHAT_CHARS`], and how many more in the chat's language.
fn chat_items(lang: &str, items: &[Item]) -> String {
    let mut out = String::new();
    let mut n = 0;
    for it in items {
        let line = format!("\n• {}", item_words(it));
        if n >= CHAT_ITEMS || out.chars().count() + line.chars().count() > CHAT_CHARS {
            break;
        }
        out.push_str(&line);
        n += 1;
    }
    if items.len() > n {
        let more = super::words::words(lang).due_more;
        out.push_str(&format!(
            "\n… {}",
            more.replace("{count}", &(items.len() - n).to_string())
        ));
    }
    out
}

/// Answers `/buy` and `/list` in a chat: what to say, and the person it is
/// said for when the chat is one person's. `/buy` adds each line after it to
/// the home's main shopping list (or the first the chat may change), its
/// quantity read as the add field reads it, as that person; `/list` says
/// what is to do on the main shopping list, or on the list named after it.
pub async fn chat(core: &Arc<Core>, device: &str, word: &str, args: &str) -> (Option<String>, String) {
    let home = core.home_of_device(device);
    let people = chat_people(core, device, &home);
    let one = match people.as_slice() {
        [(id, _)] => Some(id.clone()),
        _ => None,
    };
    let lang = language_of_chat(core, one.as_deref());
    let w = out_words(&lang);
    if people.is_empty() {
        return (None, w.nobody.to_owned());
    }
    let may = |list: &str, need: Right| chat_right(core, &people, list) >= need;
    let say = |s: &str, list: &str| s.replace("{list}", &name_of(core, list));
    if word == "list" {
        let id = if args.trim().is_empty() {
            meant(core, &home, Kind::Shopping, |id| may(id, Right::See))
        } else {
            named(core, &home, args, |id| may(id, Right::See))
        };
        let Some(id) = id else {
            let names: Vec<String> = of_kind(core, &home, None)
                .into_iter()
                .filter(|id| may(id, Right::See))
                .map(|id| name_of(core, &id))
                .collect();
            if args.trim().is_empty() && names.is_empty() {
                return (one, w.no_shopping.to_owned());
            }
            let text = w
                .no_such
                .replace("{name}", args.trim())
                .replace("{lists}", &names.join(", "));
            return (one, text);
        };
        let (open, _) = to_do(core, &id);
        if open.is_empty() {
            return (one, say(w.nothing, &id));
        }
        let head = say(w.to_do, &id).replace("{count}", &open.len().to_string());
        return (one, format!("{head}{}", chat_items(&lang, &open)));
    }
    // /buy
    let lines: Vec<&str> = args
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(MAX_BUY)
        .collect();
    if lines.is_empty() {
        return (one, w.buy_what.to_owned());
    }
    let Some(list) = meant(core, &home, Kind::Shopping, |id| may(id, Right::Control)) else {
        return match meant(core, &home, Kind::Shopping, |id| may(id, Right::See)) {
            Some(l) => (one, say(w.may_not, &l)),
            None => (one, w.no_shopping.to_owned()),
        };
    };
    let act = Act {
        by: one.as_deref().map(super::by_person),
        at: now_ms(),
    };
    let cause = match &one {
        Some(id) => Cause::new(CauseBy::Person, id),
        None => Cause {
            by: CauseBy::System,
            id: Some(format!("messages/{device}")),
            parent: None,
        },
    };
    let units = units_of(&w);
    let (mut added, mut back, mut there) = (Vec::new(), Vec::new(), Vec::new());
    let mut full = false;
    for l in lines {
        let (text, quantity) = read_quantity(l, &units);
        let given = Given {
            quantity: quantity.map(Some),
            section: None,
        };
        match super::add_item(core, &list, &text, None, given, &act, Some(cause.clone())).await {
            Ok((it, how)) => match how {
                Added::New => added.push(item_words(&it)),
                Added::Remembered | Added::Reopened => back.push(item_words(&it)),
                Added::There => there.push(item_words(&it)),
            },
            Err(e) if e.code == "limit_reached" => full = true,
            Err(e) => tracing::info!("{device}: /buy {text}: {}", e.message),
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (words, items) in [(w.added, added), (w.back, back), (w.there, there)] {
        if !items.is_empty() {
            out.push(say(words, &list).replace("{items}", &items.join("; ")));
        }
    }
    if full {
        out.push(say(w.full, &list));
    }
    (one, out.join("\n"))
}

// ------------------------------------------------------------------ the API

pub(super) fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/lists/{id}/export", get(export))
        .route("/lists/{id}/import", post(import))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportQuery {
    format: Option<String>,
}

/// A name for a file: the list's, with a fallback of plain letters for
/// programs that read no other (`filename`), and itself (`filename*`).
fn disposition(name: &str, ext: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .collect();
    let plain = if plain.trim().is_empty() {
        "list"
    } else {
        plain.trim()
    };
    let mut encoded = String::new();
    for b in name.trim().bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{plain}.{ext}\"; filename*=UTF-8''{encoded}.{ext}")
}

/// The language a person reads: the one rule's (`api::language`: the
/// request's first language HomeSM is shown in, else their own), else the
/// home's.
fn reader_language(core: &Core, p: &Principal, headers: &HeaderMap) -> String {
    crate::api::language(core, p, headers).unwrap_or_else(|| language_of(core, &p.person))
}

async fn export(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<ExportQuery>,
    headers: HeaderMap,
) -> R {
    super::may(&core, &p, &id, Right::See)?;
    let ical = match q.format.as_deref() {
        None => kind_of(&core, &id) != Kind::Shopping,
        Some("text") => false,
        Some("ical") => true,
        Some(_) => return Err(ApiError::invalid("/format", "text or ical")),
    };
    let name = name_of(&core, &id);
    let (body, kind, ext) = if ical {
        let noted: Vec<String> = lock(&core.lists)
            .items
            .get(&id)
            .map(|v| v.iter().filter(|i| i.more.noted).map(|i| i.id.clone()).collect())
            .unwrap_or_default();
        let notes: HashMap<String, String> = if noted.is_empty() {
            HashMap::new()
        } else {
            core.db
                .call(move |dbs| todo::notes_of(&dbs.home, &noted).map_err(super::sql))
                .await?
                .into_iter()
                .collect()
        };
        let tz = core.device_time_zone(&id);
        let todos = todos_of(&core, &id, &notes);
        (
            vtodo::write(&name, &todos, &tz, now_ms()),
            "text/calendar; charset=utf-8",
            "ics",
        )
    } else {
        (
            text_of(&core, &id, &reader_language(&core, &p, &headers)),
            "text/plain; charset=utf-8",
            "txt",
        )
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, kind.to_owned()),
            (header::CONTENT_DISPOSITION, disposition(&name, ext)),
        ],
        body,
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportIn {
    /// The file's text: iCalendar, or plain text.
    text: String,
}

async fn import(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(b): Body<ImportIn>,
) -> R {
    super::may(&core, &p, &id, Right::Control)?;
    if b.text.len() > MAX_FILE {
        return Err(ApiError::invalid("/text", "a file of at most 512 KiB"));
    }
    let act = super::act_of(&core, &p, None, None).await?;
    let ical = b
        .text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("BEGIN:VCALENDAR");
    let (incoming, left_out) = if ical {
        let tz = core.device_time_zone(&id);
        let (todos, cut) = vtodo::read(b.text.as_bytes(), &tz).map_err(|e| ApiError::invalid("/text", e))?;
        let (inc, left) = from_todos(&lock(&core.model), &p.home, todos, now_ms());
        (inc, left + cut)
    } else {
        let shopping = kind_of(&core, &id) == Kind::Shopping;
        let sections = shop::sections_of(&lock(&core.lists), &id);
        read_text(
            &b.text,
            shopping,
            &sections,
            &reader_language(&core, &p, &headers),
        )
    };
    let r = bring_in(&core, &id, incoming, &act, left_out).await?;
    super::answer(
        StatusCode::OK,
        json!({
            "format": if ical { "ical" } else { "text" },
            "added": r.added, "back": r.back, "already": r.already, "left_out": r.left_out,
        }),
    )
}

/// Makes a list its kind's main one, for the tests of other parts.
#[cfg(test)]
pub(crate) async fn make_main(core: &Arc<Core>, list: &str) {
    let _ = super::set_settings(core, list, None, Some(true)).await;
}

#[cfg(test)]
mod tests;
