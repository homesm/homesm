//! What the writer holds with a home's open chat file (`db::ChatFile`),
//! and drops when it closes (architecture.md, "Inside a chat file"): each
//! conversation's counter, worked out from the file when first needed and
//! never written for each change; which roster of the home's people its
//! conversations were last worked out from; the read marks that wait for
//! the core's minute; and the counts of the people who hold their overview
//! ([`super::kept`]).

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};

/// Counters held at once: a home's 200 conversations, with room for those a
/// restore brought. Beyond it a counter is worked out from the file each
/// time, which is as right and a little slower.
pub const MAX_COUNTERS: usize = 256;

/// The writer's state of one open chat file.
#[derive(Debug, Default)]
pub struct Held {
    /// The version of the roster the conversations were worked out from
    /// (`roster::Roster::version`); none until they are, once the file is
    /// opened.
    pub settled: Option<u64>,
    /// Each conversation's newest number (`seq`).
    seq: HashMap<String, i64>,
    /// The time of each conversation's newest message, as its counter is
    /// held: a message is never stored earlier, and the step stores it
    /// without walking to the conversation's last row for it.
    at: HashMap<String, i64>,
    /// Read marks by conversation and person that wait to be written at
    /// the core's minute, all in one step.
    marks: HashMap<(String, String), i64>,
    /// Messages whose work to do was handed over: their `todo` is cleared
    /// with the next of these, at the core's minute or before the file
    /// closes, as far as it was written at the wording handed over.
    done: Vec<Given>,
    /// The counts of each person who holds their overview or badge, moved
    /// by each change ([`super::kept`]).
    pub kept: super::kept::Kept,
}

/// A message whose work was handed over, to be cleared: its conversation,
/// its place, and the wording its `todo` was written at when that work was
/// stored or read (the message's own, or the edit's that last wrote it). A
/// `todo` an edit wrote since, at a later wording, holds work not yet handed
/// over, and its clearing leaves it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Given {
    pub conversation: String,
    pub place: i64,
    pub wording: i64,
}

/// Read marks that wait at once: a building's busy flat, its 100 people in
/// a few conversations each, for a minute. Beyond it a mark is written at
/// once.
pub const MAX_MARKS: usize = 1_024;
/// Messages held whose `todo` waits to be cleared: beyond it they are
/// cleared at once.
pub const MAX_DONE: usize = 512;

impl Held {
    /// A conversation's newest number: the highest place, change or place
    /// taken away it has.
    pub fn seq(&mut self, conn: &Connection, cv: &str) -> Result<i64, String> {
        if let Some(n) = self.seq.get(cv) {
            return Ok(*n);
        }
        let n = counted(conn, cv)?;
        if self.seq.len() < MAX_COUNTERS {
            self.seq.insert(cv.to_owned(), n);
        }
        Ok(n)
    }

    /// Takes the next number of a conversation for a change the step being
    /// written stores; a step that fails calls [`Held::forget`], so that the
    /// number is not lost. A counter not held is worked out on the same
    /// connection, which sees the step's own rows.
    pub fn next(&mut self, conn: &Connection, cv: &str) -> Result<i64, String> {
        let n = self.seq(conn, cv)? + 1;
        if let Some(x) = self.seq.get_mut(cv) {
            *x = n;
        }
        Ok(n)
    }

    /// A step failed: its counters are worked out from the file again.
    pub fn forget(&mut self, cv: &str) {
        self.seq.remove(cv);
        self.at.remove(cv);
    }

    /// A step of several conversations failed: every counter is worked out
    /// from the file again.
    pub fn forget_all(&mut self) {
        self.seq.clear();
        self.at.clear();
    }

    /// The time of a conversation's newest message, when it has one:
    /// worked out from the file when first needed, and moved by each message
    /// the steps store ([`Held::stored_at`]).
    pub fn newest_at(&mut self, conn: &Connection, cv: &str) -> Result<Option<i64>, String> {
        if let Some(t) = self.at.get(cv) {
            return Ok(Some(*t));
        }
        let t = super::store::newest_at(conn, cv)?;
        if let Some(t) = t
            && self.at.len() < MAX_COUNTERS
        {
            self.at.insert(cv.to_owned(), t);
        }
        Ok(t)
    }

    /// A message of a conversation is stored at `at` in the step being
    /// written.
    pub fn stored_at(&mut self, cv: &str, at: i64) {
        if let Some(t) = self.at.get_mut(cv) {
            *t = (*t).max(at);
        } else if self.at.len() < MAX_COUNTERS {
            self.at.insert(cv.to_owned(), at);
        }
    }

    /// Counters held now.
    pub fn counters(&self) -> usize {
        self.seq.len()
    }

    /// A read mark that waits to be written, newer than the one on the
    /// disk.
    pub fn waiting_mark(&self, cv: &str, person: &str) -> Option<i64> {
        self.marks.get(&(cv.to_owned(), person.to_owned())).copied()
    }

    /// The read marks of a conversation that wait to be written.
    pub fn waiting_marks(&self, cv: &str) -> Vec<(String, i64)> {
        self.marks
            .iter()
            .filter(|((c, _), _)| c == cv)
            .map(|((_, p), s)| (p.clone(), *s))
            .collect()
    }

    /// A person's facts of a conversation a step changed, from their counts
    /// kept with the file and moved by the step ([`super::kept::follow`]).
    pub fn follow(
        &mut self,
        conn: &Connection,
        x: &super::header::Read,
        person: &str,
        changes: &[super::kept::Change<'_>],
        rows: &mut super::kept::Rows,
    ) -> Result<super::overview::Facts, String> {
        let marks = &self.marks;
        let waiting = |cv: &str| -> Vec<(String, i64)> {
            marks
                .iter()
                .filter(|((c, _), _)| c == cv)
                .map(|((_, p), s)| (p.clone(), *s))
                .collect()
        };
        super::kept::follow(&mut self.kept, conn, &waiting, x, person, changes, rows)
    }

    /// A person's read mark moves to `seq`, which is above the one they
    /// have: it waits for the core's minute, which writes every mark that
    /// waits in one step ([`Held::flush`]); beyond [`MAX_MARKS`] waiting it
    /// is written at once.
    pub fn mark(&mut self, conn: &Connection, cv: &str, person: &str, seq: i64) -> Result<(), String> {
        let key = (cv.to_owned(), person.to_owned());
        if self.marks.len() < MAX_MARKS || self.marks.contains_key(&key) {
            let m = self.marks.entry(key).or_insert(seq);
            *m = (*m).max(seq);
            return Ok(());
        }
        write_mark(conn, cv, person, seq)
    }

    /// A message's work was handed over: its `todo` is cleared later, where
    /// it is still the one written at `wording` or before. While flushes
    /// fail, at most twice [`MAX_DONE`] are held; beyond that the `todo`
    /// stays on the disk and is taken up again at the next start, which
    /// hands it over twice rather than never.
    pub fn handed(&mut self, g: Given) {
        if self.done.len() < 2 * MAX_DONE {
            self.done.push(g);
        }
    }

    /// Whether the work a message's `todo` holds, written at `wording`, was
    /// handed over in full: a clearing of it waits, at that wording or
    /// later. Only work already given comes here (`todo::cleared` follows
    /// `todo::give`).
    pub fn gave(&self, cv: &str, place: i64, wording: i64) -> bool {
        self.done
            .iter()
            .any(|g| g.place == place && g.wording >= wording && g.conversation == cv)
    }

    /// Whether marks or work to clear wait.
    pub fn waits(&self) -> bool {
        !self.done.is_empty() || !self.marks.is_empty()
    }

    /// Whether so much work to clear waits that it is cleared now.
    pub fn done_full(&self) -> bool {
        self.done.len() >= MAX_DONE
    }

    /// Writes what waits, in one step: the read marks that wait and the
    /// `todo` of messages handed over, each only where no edit wrote it
    /// since; at the core's minute, before the file closes and at an
    /// orderly stop. On a failure what waited is kept.
    pub fn flush(&mut self, conn: &Connection, _now: i64) -> Result<(), String> {
        if self.waits() {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            for ((cv, p), s) in &self.marks {
                write_mark(&tx, cv, p, *s)?;
            }
            for g in &self.done {
                tx.execute(
                    "UPDATE message SET todo = NULL WHERE conversation = ?1 AND place = ?2 AND wording <= ?3",
                    rusqlite::params![g.conversation, g.place, g.wording],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            self.done.clear();
            self.marks.clear();
        }
        Ok(())
    }
}

/// Writes a person's read mark of a conversation, only forward.
fn write_mark(conn: &Connection, cv: &str, person: &str, seq: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE member SET read = ?3 WHERE conversation = ?1 AND kind = 'person' AND id = ?2
            AND (read IS NULL OR read < ?3)",
        rusqlite::params![cv, person, seq],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A conversation's newest number as the file says: its highest place, the
/// highest change of a message (along the lookup of changed messages), the
/// places taken away and the number their taking away took.
pub fn counted(conn: &Connection, cv: &str) -> Result<i64, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let place: Option<i64> = conn
        .query_row(
            "SELECT place FROM message WHERE conversation = ?1 ORDER BY place DESC LIMIT 1",
            [cv],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    let rev: Option<i64> = conn
        .query_row(
            "SELECT rev FROM message WHERE conversation = ?1 AND rev > place ORDER BY rev DESC LIMIT 1",
            [cv],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    let kept: Option<(i64, i64)> = conn
        .query_row(
            "SELECT expired_before, seq FROM conversation WHERE id = ?1",
            [cv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(e)?;
    let (expired, seq) = kept.unwrap_or((0, 0));
    // Places before `expired_before` were taken away: the newest is at
    // least the one before it, and at least the number the taking away
    // took, which is kept with the conversation.
    Ok(place
        .unwrap_or(0)
        .max(rev.unwrap_or(0))
        .max(expired - 1)
        .max(seq)
        .max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        c.execute(
            "INSERT INTO conversation (id, kind, made) VALUES ('cv_a', 'group', 0)",
            [],
        )
        .unwrap();
        for i in 0..3 {
            c.execute(
                "INSERT INTO member (conversation, kind, id, since, start) VALUES ('cv_a', 'person', ?1, 0, 0)",
                [format!("u_{i}")],
            )
            .unwrap();
        }
        c
    }

    fn read(c: &Connection, person: &str) -> Option<i64> {
        c.query_row("SELECT read FROM member WHERE id = ?1", [person], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn read_marks_wait_for_the_minute_and_are_written_all_in_one_step() {
        let c = file();
        let mut h = Held::default();
        let t = 1_000_000;
        h.mark(&c, "cv_a", "u_0", 3).unwrap();
        h.mark(&c, "cv_a", "u_1", 2).unwrap();
        assert_eq!(read(&c, "u_0"), None, "not even the first at once");
        h.mark(&c, "cv_a", "u_0", 5).unwrap();
        h.mark(&c, "cv_a", "u_0", 4).unwrap();
        assert_eq!(h.waiting_mark("cv_a", "u_0"), Some(5), "the newest waits");
        let mut w = h.waiting_marks("cv_a");
        w.sort();
        assert_eq!(w, [("u_0".to_owned(), 5), ("u_1".to_owned(), 2)]);
        assert!(h.waits());
        // The minute: every mark that waits, in one step.
        let before = c.total_changes();
        h.flush(&c, t + 60_000).unwrap();
        assert_eq!((read(&c, "u_0"), read(&c, "u_1")), (Some(5), Some(2)));
        assert_eq!(c.total_changes() - before, 2, "two rows, one transaction");
        assert!(!h.waits() && h.marks.is_empty(), "nothing is held once written");
        // Only forward on the disk, whatever comes.
        write_mark(&c, "cv_a", "u_0", 2).unwrap();
        assert_eq!(read(&c, "u_0"), Some(5));
    }

    #[test]
    fn a_number_a_header_change_took_without_a_line_holds_once_the_counters_are_read_again() {
        let c = file();
        let mut h = Held::default();
        assert_eq!(h.seq(&c, "cv_a").unwrap(), 0);
        let n = crate::chat::members::numbered(&c, &mut h, "cv_a").unwrap();
        assert_eq!((n, h.seq(&c, "cv_a").unwrap()), (1, 1));
        // The file closed and opened again: the counters come from the
        // file, and no number is given twice.
        let mut again = Held::default();
        assert_eq!(again.seq(&c, "cv_a").unwrap(), 1);
        assert_eq!(again.next(&c, "cv_a").unwrap(), 2);
    }

    #[test]
    fn the_marks_held_are_bounded_and_beyond_them_a_mark_is_written_at_once() {
        let c = file();
        let mut h = Held::default();
        let t = 1_000_000;
        for i in 0..MAX_MARKS {
            h.mark(&c, &format!("cv_{i}"), "u_1", 1).unwrap();
        }
        assert_eq!(h.marks.len(), MAX_MARKS);
        h.mark(&c, "cv_a", "u_2", 4).unwrap();
        assert_eq!(read(&c, "u_2"), Some(4));
        assert_eq!(h.marks.len(), MAX_MARKS, "none more held");
        h.mark(&c, "cv_0", "u_1", 3).unwrap();
        assert_eq!(h.waiting_mark("cv_0", "u_1"), Some(3), "one that waits moves on");
        // Work handed over: cleared with the flush.
        c.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, todo)
             VALUES ('cv_a', 1, 'm_aaaaaaaa1', 1, 1, 0, 'text', 'person', '{}')",
            [],
        )
        .unwrap();
        h.handed(given(1, 1));
        assert!(h.waits() && !h.done_full());
        h.flush(&c, t).unwrap();
        assert_eq!(todo(&c, 1), None);
    }

    fn given(place: i64, wording: i64) -> Given {
        Given {
            conversation: "cv_a".into(),
            place,
            wording,
        }
    }

    fn todo(c: &Connection, place: i64) -> Option<String> {
        c.query_row("SELECT todo FROM message WHERE place = ?1", [place], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_clearing_takes_only_the_work_written_at_its_wording_or_before() {
        let c = file();
        let mut h = Held::default();
        let t = 1_000_000;
        c.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, todo)
             VALUES ('cv_a', 1, 'm_aaaaaaaa1', 1, 1, 0, 'text', 'person', '{\"alert\":true}')",
            [],
        )
        .unwrap();
        // The message's work was handed over; an edit then wrote work of its
        // own, at its own wording, before the clearing was written.
        h.handed(given(1, 1));
        assert!(h.gave("cv_a", 1, 1), "what is on the disk was handed over");
        assert!(!h.gave("cv_a", 1, 4) && !h.gave("cv_a", 2, 1) && !h.gave("cv_b", 1, 1));
        c.execute(
            "UPDATE message SET wording = 4, rev = 4, todo = '{\"alert\":[\"u_1\"]}' WHERE place = 1",
            [],
        )
        .unwrap();
        h.flush(&c, t).unwrap();
        assert_eq!(
            todo(&c, 1).as_deref(),
            Some("{\"alert\":[\"u_1\"]}"),
            "the edit's stays"
        );
        assert!(!h.waits(), "the clearing is written");
        // The edit's own clearing takes it; a reaction since, which writes
        // no work, does not hold it back.
        h.handed(given(1, 4));
        c.execute("UPDATE message SET rev = 5 WHERE place = 1", [])
            .unwrap();
        h.flush(&c, t).unwrap();
        assert_eq!(todo(&c, 1), None);
    }
}
