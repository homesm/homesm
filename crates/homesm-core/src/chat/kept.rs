//! A person's counts of their conversations, kept with the open file
//! (architecture.md, "Writing marks, read marks and
//! counts"): for each person who holds the overview (`chats`) or the badge
//! (`chat_count`) on a connection, and for each conversation they are in,
//! unread and mentions up to [`MAX_COUNT`] and the place of the last message
//! they may see. They are counted from the file when first needed after the
//! file opened (a subscription, or the first change that concerns the
//! person), and then moved by each change the steps tell (`live::emit`),
//! without reading messages:
//!
//! - a new message adds itself;
//! - a removal, an edit, "Remove for me" and its taking back move the counts
//!   by the one message they change;
//! - a read mark that moves forward leaves what is after it, from the newest
//!   unread places and mentions each count keeps ([`TAIL`], [`SAID`]);
//! - someone out of a conversation lets its counts go.
//!
//! A person's counts of one conversation are counted from the file again
//! only where what is kept cannot tell: a mark that moved back (a start
//! set earlier), a mark that moved forward past the newest places kept but
//! not past every unread one, the night's taking away, and a change of one
//! message while a count stands at its bound of 100. What is kept goes
//! with the file, and with the last connection of its person that holds
//! the overview or the badge.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};

use super::header::Read;
use super::message::Row;
use super::overview::{Counts, Facts, MAX_COUNT};
use super::store::Loaded;

/// [`MAX_COUNT`] as a length.
const MAX: usize = MAX_COUNT as usize;

/// People whose counts are kept with one open file: a household's 100
/// people, each with the overview or the badge open (a building's home has
/// at most 20 members). Beyond it a person's counts are counted from the
/// file at each change that concerns them, as before: as right, and slower.
pub const MAX_PEOPLE: usize = 100;
/// The newest unread places a count keeps: a page marks what it shows, at
/// most once in 2 seconds, while a few more messages arrive, so a mark that
/// moves forward is followed without reading.
pub const TAIL: usize = 4;
/// The newest places of mentions a count keeps, for the same.
pub const SAID: usize = 2;

/// A count's newest places of a set, oldest first: the newest `len` of the
/// set's places, never another (so every place of the set that is not held
/// is older than the oldest held).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Newest<const N: usize> {
    at: [u32; N],
    len: u8,
}

impl<const N: usize> Default for Newest<N> {
    fn default() -> Self {
        Newest { at: [0; N], len: 0 }
    }
}

impl<const N: usize> Newest<N> {
    fn held(&self) -> &[u32] {
        &self.at[..usize::from(self.len)]
    }

    fn oldest(&self) -> Option<u32> {
        self.held().first().copied()
    }

    fn has(&self, q: u32) -> bool {
        self.held().contains(&q)
    }

    /// Whether `q`, which is not held, is in the set: no when every place
    /// of it is held (`all`) or `q` is newer than the oldest held; unknown
    /// otherwise.
    fn holds(&self, q: u32, all: bool) -> Option<bool> {
        if self.has(q) {
            Some(true)
        } else if all || self.oldest().is_some_and(|o| o < q) {
            Some(false)
        } else {
            None
        }
    }

    /// The places of a set as counted from the file: its newest `N`.
    fn of(places: &[u32]) -> Self {
        let mut n = Self::default();
        for q in places.iter().skip(places.len().saturating_sub(N)) {
            n.push(*q);
        }
        n
    }

    /// A place newer than every place of the set joins it.
    fn push(&mut self, q: u32) {
        let n = usize::from(self.len);
        if n < N {
            self.at[n] = q;
            self.len += 1;
        } else {
            self.at.rotate_left(1);
            self.at[N - 1] = q;
        }
    }

    /// A place joins the set in its order; `all`: every place of the set
    /// was held before.
    fn insert(&mut self, q: u32, all: bool) {
        let n = usize::from(self.len);
        let pos = self.held().partition_point(|x| *x < q);
        if pos == 0 && !all {
            // Older than the oldest held, with others between it and them.
            return;
        }
        if n < N {
            self.at.copy_within(pos..n, pos + 1);
            self.at[pos] = q;
            self.len += 1;
        } else if pos > 0 {
            self.at.copy_within(1..pos, 0);
            self.at[pos - 1] = q;
        }
    }

    fn remove(&mut self, q: u32) {
        let n = usize::from(self.len);
        if let Some(i) = self.held().iter().position(|x| *x == q) {
            self.at.copy_within(i + 1..n, i);
            self.len -= 1;
        }
    }

    /// Leaves the places after `m`.
    fn after(&mut self, m: u32) {
        let n = usize::from(self.len);
        let from = self.held().partition_point(|x| *x <= m);
        self.at.copy_within(from..n, 0);
        self.len = u8::try_from(n - from).unwrap_or(0);
    }
}

/// A count up to [`MAX_COUNT`] and its newest places.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Counted<const N: usize> {
    n: u8,
    newest: Newest<N>,
}

impl<const N: usize> Counted<N> {
    fn of(places: &[u32]) -> Self {
        Counted {
            n: u8::try_from(places.len().min(MAX)).unwrap_or(u8::MAX),
            newest: Newest::of(places),
        }
    }

    fn count(&self) -> u32 {
        u32::from(self.n)
    }

    /// Every place of the set is held.
    fn all(&self) -> bool {
        usize::from(self.newest.len) == usize::from(self.n) && u32::from(self.n) < MAX_COUNT
    }

    /// A place newer than every one of the set joins it.
    fn push(&mut self, q: u32) {
        if u32::from(self.n) < MAX_COUNT {
            self.n += 1;
        }
        self.newest.push(q);
    }

    /// A place joins the set.
    fn add(&mut self, q: u32) {
        let all = self.all();
        if u32::from(self.n) < MAX_COUNT {
            self.n += 1;
        }
        self.newest.insert(q, all);
    }

    /// A place of the set leaves it: false when the count stood at its
    /// bound, so that what it is now cannot be told.
    fn take(&mut self, q: u32) -> bool {
        if u32::from(self.n) >= MAX_COUNT {
            return false;
        }
        self.newest.remove(q);
        self.n = self.n.saturating_sub(1);
        true
    }

    /// The mark moved forward to `m`: false when places after it may be
    /// among those not held.
    fn forward(&mut self, m: u32) -> bool {
        if self.all() || self.newest.oldest().is_some_and(|o| o <= m) {
            self.newest.after(m);
            self.n = self.newest.len;
            true
        } else {
            false
        }
    }
}

/// One person's counts of one conversation, as kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Count {
    /// The read mark they are counted after (at least their start).
    mark: u32,
    /// The place of the last message they may see; 0 for none.
    last: u32,
    unread: Counted<TAIL>,
    mentions: Counted<SAID>,
}

impl Count {
    /// Unread and mentions.
    pub fn counts(&self) -> Counts {
        Counts {
            unread: self.unread.count(),
            mentions: self.mentions.count(),
        }
    }

    /// The place of the last message they may see.
    pub fn last(&self) -> Option<i64> {
        (self.last > 0).then_some(i64::from(self.last))
    }
}

/// Every person's counts kept with one open file: at most [`MAX_PEOPLE`],
/// each with every conversation they are in (at most a home's 200).
#[derive(Debug, Default)]
pub struct Kept {
    people: HashMap<String, BTreeMap<String, Count>>,
}

impl Kept {
    /// A person's counts of each of their conversations, when kept.
    pub fn of(&self, person: &str) -> Option<&BTreeMap<String, Count>> {
        self.people.get(person)
    }

    /// The badge as a person's kept counts make it: conversations with
    /// unread, and mentions.
    pub fn badge(&self, person: &str) -> Option<(u32, u32)> {
        let of = self.people.get(person)?;
        let unread = of.values().filter(|c| c.unread.n > 0).count();
        let mentions: u32 = of.values().map(|c| c.mentions.count()).sum();
        Some((u32::try_from(unread).unwrap_or(u32::MAX), mentions))
    }

    /// Keeps a person's counts of every conversation they are in, as
    /// counted from the file; none beyond [`MAX_PEOPLE`].
    pub fn keep(&mut self, person: &str, all: BTreeMap<String, Count>) {
        if self.people.len() < MAX_PEOPLE || self.people.contains_key(person) {
            self.people.insert(person.to_owned(), all);
        }
    }

    /// A person is out of a conversation: its counts go.
    pub fn forget(&mut self, person: &str, cv: &str) {
        if let Some(m) = self.people.get_mut(person) {
            m.remove(cv);
        }
    }

    /// Lets go of everyone not among `holding`: the people who hold the
    /// overview or the badge on a connection of the home now.
    pub fn only(&mut self, holding: impl Fn(&str) -> bool) {
        self.people.retain(|p, _| holding(p));
    }

    pub fn clear(&mut self) {
        self.people.clear();
    }

    /// People kept now.
    pub fn len(&self) -> usize {
        self.people.len()
    }

    pub fn is_empty(&self) -> bool {
        self.people.is_empty()
    }
}

// ------------------------------------------------------------------ counted from the file

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

/// A place as a count keeps it; none past what it holds, and the count is
/// then not kept.
fn p32(x: i64) -> Option<u32> {
    u32::try_from(x).ok()
}

fn places(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<u32>, String> {
    let mut st = conn.prepare_cached(sql).map_err(e)?;
    let rows = st.query_map(p, |r| r.get::<_, i64>(0)).map_err(e)?;
    let mut out = Vec::new();
    for x in rows {
        match p32(x.map_err(e)?) {
            Some(q) => out.push(q),
            None => return Err("chat: a place beyond what a kept count holds".into()),
        }
    }
    Ok(out)
}

/// The places a person's unread counts after `mark` (overview::unread):
/// the first 100 in their order, and when there are so many, the newest
/// [`TAIL`] after them.
fn unread_places(
    conn: &Connection,
    cv: &str,
    person: &str,
    mark: i64,
    start: i64,
) -> Result<Vec<u32>, String> {
    // text-spaces: meant
    const WHERE: &str = "m.conversation = ?1 AND m.place > ?3 AND m.place >= ?4
         AND m.kind <> 'system' AND m.removed IS NULL
         AND (m.author_kind <> 'person' OR m.author_id IS NOT ?2)
         AND (m.via IS NULL OR json_extract(m.via, '$.as') IS NOT ?2)
         AND NOT EXISTS (SELECT 1 FROM hidden h
             WHERE h.person = ?2 AND h.conversation = ?1 AND h.place = m.place)";
    let mut first = places(
        conn,
        &format!("SELECT m.place FROM message m WHERE {WHERE} ORDER BY m.place LIMIT 100"),
        params![cv, person, mark, start],
    )?;
    if first.len() >= MAX {
        let mut newest = places(
            conn,
            &format!("SELECT m.place FROM message m WHERE {WHERE} ORDER BY m.place DESC LIMIT {TAIL}"),
            params![cv, person, mark, start],
        )?;
        newest.reverse();
        first.truncate(MAX - newest.len());
        first.extend(newest);
    }
    Ok(first)
}

/// The places of a person's mentions after `mark`, as [`unread_places`].
fn mention_places(conn: &Connection, cv: &str, person: &str, mark: i64) -> Result<Vec<u32>, String> {
    const WHERE: &str = "person = ?1 AND conversation = ?2 AND place > ?3";
    let mut first = places(
        conn,
        &format!("SELECT place FROM mention WHERE {WHERE} ORDER BY place LIMIT 100"),
        params![person, cv, mark],
    )?;
    if first.len() >= MAX {
        let mut newest = places(
            conn,
            &format!("SELECT place FROM mention WHERE {WHERE} ORDER BY place DESC LIMIT {SAID}"),
            params![person, cv, mark],
        )?;
        newest.reverse();
        first.truncate(MAX - newest.len());
        first.extend(newest);
    }
    Ok(first)
}

/// The place of the last message a person may see (overview::last),
/// read from the start of its rows alone.
fn last_place(conn: &Connection, cv: &str, person: &str, start: i64) -> Result<u32, String> {
    let q: Option<i64> = conn
        .prepare_cached(
            "SELECT m.place FROM message m WHERE m.conversation = ?1 AND m.place >= ?3 AND m.kind <> 'system'
               AND NOT EXISTS (SELECT 1 FROM hidden h
                   WHERE h.person = ?2 AND h.conversation = ?1 AND h.place = m.place)
             ORDER BY m.place DESC LIMIT 1",
        )
        .map_err(e)?
        .query_row(params![cv, person, start], |r| r.get(0))
        .optional()
        .map_err(e)?;
    p32(q.unwrap_or(0)).ok_or_else(|| "chat: a place beyond what a kept count holds".into())
}

/// A person's mark in a conversation as counts read it: the one the writer
/// holds when newer, else the one on the disk, else their start.
fn mark_in(l: &Loaded, marks: &[(String, i64)], person: &str) -> Option<(i64, i64)> {
    let row = l.person(person).filter(|m| m.is_in())?;
    let start = row.start.unwrap_or(0);
    let held = marks.iter().find(|(p, _)| p == person).map_or(0, |(_, s)| *s);
    Some((row.read.unwrap_or(start).max(start).max(held), start))
}

/// A person's counts of one conversation, counted from the file; none when
/// they are not in it.
pub fn count(
    conn: &Connection,
    l: &Loaded,
    marks: &[(String, i64)],
    person: &str,
) -> Result<Option<Count>, String> {
    let Some((mark, start)) = mark_in(l, marks, person) else {
        return Ok(None);
    };
    let cv = &l.conv.id;
    let Some(m32) = p32(mark) else {
        return Err("chat: a mark beyond what a kept count holds".into());
    };
    Ok(Some(Count {
        mark: m32,
        last: last_place(conn, cv, person, start)?,
        unread: Counted::of(&unread_places(conn, cv, person, mark, start)?),
        mentions: Counted::of(&mention_places(conn, cv, person, mark)?),
    }))
}

/// Every conversation a person is in, counted from the file.
pub fn count_all(
    conn: &Connection,
    marks: impl Fn(&str) -> Vec<(String, i64)>,
    person: &str,
) -> Result<BTreeMap<String, Count>, String> {
    let mut out = BTreeMap::new();
    for cv in super::store::of_person(conn, person)?
        .into_iter()
        .take(super::conversations::MAX_CONVERSATIONS)
    {
        if let Some(l) = super::store::load(conn, &cv)?
            && let Some(c) = count(conn, &l, &marks(&cv), person)?
        {
            out.insert(cv, c);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ moved by a step

/// What one number of a step changed, as counts follow it.
#[derive(Debug, Clone, Copy)]
pub struct Change<'a> {
    pub seq: i64,
    /// The message the change took the number of, as it is after the step.
    pub row: Option<&'a Row>,
    /// A change only this person sees whole ("Remove for me" and back).
    pub only: Option<&'a str>,
    /// `expired_before` moved with it.
    pub expired: bool,
}

/// Whether a message is in a person's unread from their mark on, but for
/// whether they removed it for themselves: not their own, nor one written
/// at a wall panel as them (`via.as`), as `overview::unread` counts.
fn countable(r: &Row, person: &str, mark: i64, start: i64) -> bool {
    let as_them = r
        .via
        .as_ref()
        .and_then(|v| v.get("as"))
        .and_then(serde_json::Value::as_str)
        == Some(person);
    !r.is_line()
        && r.place > mark
        && r.place >= start
        && !(r.author_kind == super::store::PERSON && r.author_id.as_deref() == Some(person))
        && !as_them
}

fn mentioned(conn: &Connection, person: &str, cv: &str, place: i64) -> Result<bool, String> {
    conn.prepare_cached("SELECT 1 FROM mention WHERE person = ?1 AND conversation = ?2 AND place = ?3")
        .map_err(e)?
        .query_row(params![person, cv, place], |_| Ok(()))
        .optional()
        .map(|x| x.is_some())
        .map_err(e)
}

/// A person's kept counts of a conversation moved by a step's changes, its
/// newest number `newest` after it; none when they must be counted from the
/// file again.
pub fn moved(
    conn: &Connection,
    x: &Read,
    person: &str,
    kept: Count,
    changes: &[Change<'_>],
) -> Result<Option<Count>, String> {
    let Some((mark, start)) = mark_in(&x.loaded, &x.marks, person) else {
        return Ok(None);
    };
    let cv = &x.loaded.conv.id;
    let Some(m32) = p32(mark) else { return Ok(None) };
    let mut k = kept;
    if m32 < k.mark {
        return Ok(None);
    }
    if m32 > k.mark {
        // Forward: everything up to the mark is read.
        let past = i64::from(m32) >= x.seq;
        if past {
            k.unread = Counted::default();
            k.mentions = Counted::default();
        } else if !(k.unread.forward(m32) && k.mentions.forward(m32)) {
            return Ok(None);
        }
        k.mark = m32;
    }
    for c in changes {
        if c.expired {
            return Ok(None);
        }
        let Some(r) = c.row else { continue };
        let Some(q) = p32(r.place) else { return Ok(None) };
        if r.is_line() {
            continue;
        }
        if c.seq == r.place {
            // A new message.
            if r.place >= start && q > k.last {
                k.last = q;
            }
            if countable(r, person, mark, start) && !r.is_removed() {
                k.unread.push(q);
            }
            if r.place > mark && mentioned(conn, person, cv, r.place)? {
                k.mentions.push(q);
            }
        } else if let Some(who) = c.only {
            if who != person || !r.by_home() {
                continue;
            }
            // Removed for themselves, or taken back.
            let hidden = super::message::hidden_for(conn, person, cv, r.place)?;
            if hidden {
                if countable(r, person, mark, start) && !r.is_removed() && !k.unread.take(q) {
                    return Ok(None);
                }
                if k.last == q {
                    k.last = last_place(conn, cv, person, start)?;
                }
            } else {
                if countable(r, person, mark, start) && !r.is_removed() {
                    k.unread.add(q);
                }
                if r.place >= start && q > k.last {
                    k.last = q;
                }
            }
        } else if r.is_removed() && r.rev == c.seq {
            // Removed for everyone: out of unread, and its mention gone.
            if countable(r, person, mark, start)
                && !(r.by_home() && super::message::hidden_for(conn, person, cv, r.place)?)
                && !k.unread.take(q)
            {
                return Ok(None);
            }
            if r.place > mark {
                match k.mentions.newest.holds(q, k.mentions.all()) {
                    Some(true) if !k.mentions.take(q) => return Ok(None),
                    Some(_) => {}
                    None => return Ok(None),
                }
            }
        } else if r.wording == c.seq && r.place > mark {
            // Edited: its mention may have come or gone.
            let now = mentioned(conn, person, cv, r.place)?;
            match (k.mentions.newest.holds(q, k.mentions.all()), now) {
                (None, _) => return Ok(None),
                (Some(true), false) => {
                    if !k.mentions.take(q) {
                        return Ok(None);
                    }
                }
                (Some(false), true) => k.mentions.add(q),
                _ => {}
            }
        }
    }
    Ok(Some(k))
}

/// The rows of last messages a step's summaries show, by place: those the
/// step read, and those read for a summary, each once.
pub type Rows = BTreeMap<i64, Option<Arc<Row>>>;

/// The facts of a summary from a kept count, with the row of its last
/// message: one the step already read, else read by its place.
pub fn facts(conn: &Connection, cv: &str, k: &Count, rows: &mut Rows) -> Result<Facts, String> {
    let last = match k.last() {
        Some(q) => match rows.get(&q) {
            Some(r) => r.clone(),
            None => {
                let r = super::message::at_place(conn, cv, q)?.map(Arc::new);
                rows.insert(q, r.clone());
                r
            }
        },
        None => None,
    };
    Ok(Facts {
        last,
        counts: k.counts(),
    })
}

/// A person's facts of a conversation a step changed, from their kept
/// counts moved by its changes: counted from the file when nothing is kept
/// of the person since the file opened (every conversation of theirs, for
/// the badge), when they joined it, and where [`moved`] cannot tell.
/// `waiting`: the read marks of a conversation that wait for the minute.
pub fn follow(
    kept: &mut Kept,
    conn: &Connection,
    waiting: &dyn Fn(&str) -> Vec<(String, i64)>,
    x: &Read,
    person: &str,
    changes: &[Change<'_>],
    rows: &mut Rows,
) -> Result<Facts, String> {
    let cv = &x.loaded.conv.id;
    let fresh = !kept.people.contains_key(person);
    if fresh {
        let all = count_all(conn, waiting, person)?;
        kept.keep(person, all);
    }
    let held = kept.people.get(person).and_then(|m| m.get(cv)).copied();
    let c = match held {
        Some(k) if !fresh => match moved(conn, x, person, k, changes)? {
            Some(c) => Some(c),
            None => count(conn, &x.loaded, &x.marks, person)?,
        },
        Some(k) => Some(k),
        None => count(conn, &x.loaded, &x.marks, person)?,
    };
    if let Some(m) = kept.people.get_mut(person) {
        match c {
            Some(c) => {
                m.insert(cv.clone(), c);
            }
            None => {
                m.remove(cv);
            }
        }
    }
    match c {
        Some(c) => facts(conn, cv, &c, rows),
        None => Ok(Facts::default()),
    }
}

/// A count read as the file says it, for tests: what the kept one must
/// equal after every change.
#[cfg(test)]
pub fn as_counted(conn: &Connection, x: &Read, person: &str) -> Option<(Counts, Option<i64>)> {
    count(conn, &x.loaded, &x.marks, person)
        .ok()
        .flatten()
        .map(|c| (c.counts(), c.last()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_places_stay_the_newest_of_their_set() {
        let mut n: Newest<4> = Newest::of(&[1, 2, 3, 5, 8, 9]);
        assert_eq!(n.held(), [3, 5, 8, 9]);
        n.push(10);
        assert_eq!(n.held(), [5, 8, 9, 10]);
        n.remove(8);
        assert_eq!(n.held(), [5, 9, 10]);
        n.insert(7, false);
        assert_eq!(n.held(), [5, 7, 9, 10]);
        n.insert(2, false);
        assert_eq!(n.held(), [5, 7, 9, 10], "older than the oldest held: not held");
        n.insert(6, false);
        assert_eq!(n.held(), [6, 7, 9, 10]);
        assert_eq!(n.holds(8, false), Some(false), "newer than the oldest held");
        assert_eq!(n.holds(3, false), None, "older: cannot be told");
        assert_eq!(n.holds(3, true), Some(false));
        n.after(7);
        assert_eq!(n.held(), [9, 10]);
        n.after(10);
        assert!(n.held().is_empty());
        let mut few: Newest<4> = Newest::of(&[4]);
        few.insert(2, true);
        assert_eq!(few.held(), [2, 4], "every place held: the older joins");
    }

    #[test]
    fn a_count_follows_a_mark_forward_while_what_is_after_it_is_held() {
        let mut c: Counted<4> = Counted::of(&[3, 5, 8, 9, 11]);
        assert_eq!(c.count(), 5);
        assert!(!c.all());
        assert!(c.forward(8), "every place not held is older than 5");
        assert_eq!((c.count(), c.newest.held()), (2, &[9, 11][..]));
        let mut c: Counted<4> = Counted::of(&[3, 5, 8, 9, 11]);
        assert!(
            !c.forward(4),
            "3 is read, but whether 4 places after it are 4 or more cannot be told"
        );
        // At the bound: a removal cannot tell 99 from 100.
        let all: Vec<u32> = (1..=100).collect();
        let mut c: Counted<4> = Counted::of(&all);
        assert_eq!(c.count(), MAX_COUNT);
        assert!(!c.take(100));
        c.push(101);
        assert_eq!((c.count(), c.newest.held()), (MAX_COUNT, &[98, 99, 100, 101][..]));
        assert!(c.forward(99));
        assert_eq!(c.count(), 2);
    }
}
