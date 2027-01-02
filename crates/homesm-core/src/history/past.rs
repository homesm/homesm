//! A past written at once, for the maker of a demo's home (demo/past.rs):
//! what the values of its simulated devices would have left in the files had
//! the home run for a year. The rows are the history's own, by its own write
//! ([`History::write`]), so that nothing reads them differently from those a
//! home gathers. No other home is written this way: a meter's past from
//! elsewhere is brought in marked as such (energy/brought.rs).

use std::collections::HashSet;

use homesm_base::time::HOUR;
use homesm_base::{Cause, CauseBy, Data};
use rusqlite::params;
use serde_json::Value as Json;

use super::{ActivityRow, History, Pending, StatRow};
use crate::db::Dbs;
use crate::model::ValueNames;

/// Rows a batch holds before it is written, so that a year never stands in
/// memory at once.
pub(crate) const BATCH: usize = 40_000;

/// A batch of the past.
#[derive(Default)]
pub(crate) struct Past {
    rows: Pending,
    /// Entries of the log that go: when each is, and of which value.
    dropped: Vec<(i64, ValueNames)>,
    /// Counts the entries of the activity log, whose ids hold their time.
    seq: i64,
    written: usize,
}

impl Past {
    /// Rows waiting in the batch.
    pub fn len(&self) -> usize {
        self.rows.samples.len() + self.rows.states.len() + self.rows.stats.len() + self.rows.activity.len()
    }

    /// Rows this past was made of so far, those waiting too.
    pub fn written(&self) -> usize {
        self.written + self.len()
    }

    /// The batch to write now ([`write`]); what follows opens the next.
    pub fn batch(&mut self) -> Past {
        self.written += self.len();
        Past {
            rows: std::mem::take(&mut self.rows),
            dropped: std::mem::take(&mut self.dropped),
            ..Past::default()
        }
    }

    /// A reading of a number.
    pub fn number(&mut self, value: i64, t: i64, v: f64) {
        self.rows.samples.push((value, t, Some(v)));
    }

    /// A state a value took (its position in the list of its states).
    pub fn state(&mut self, value: i64, t: i64, state: i64) {
        self.rows.states.push((value, t, state, None));
    }

    /// A row of the hours, or of the 5 minutes.
    pub fn stat(&mut self, hour: bool, row: StatRow) {
        self.rows.stats.push((hour, row));
    }

    /// Takes the change of a value at `t` out of the log.
    pub fn drop_entry(&mut self, t: i64, value: &ValueNames) {
        self.dropped.push((t, value.clone()));
    }

    /// An entry of the activity log.
    #[allow(clippy::too_many_arguments)]
    pub fn activity(
        &mut self,
        t: i64,
        what: &str,
        subject: (Option<&str>, Option<&str>, Option<&str>, Option<&str>),
        data: &Json,
        cause: Option<&Cause>,
        text: Option<String>,
        home: &str,
    ) {
        self.seq = (self.seq + 1) % 1000;
        self.rows.activity.push(ActivityRow {
            id: t * 1000 + self.seq,
            t,
            what: what.into(),
            device: subject.0.map(Into::into),
            part: subject.1.map(Into::into),
            capability: subject.2.map(Into::into),
            value: subject.3.map(Into::into),
            data: Some(data.to_string()),
            outcome: None,
            cause_by: cause.map(|c| c.by.as_str().to_owned()),
            cause_id: cause.and_then(|c| c.id.clone()),
            parent: cause.and_then(|c| c.parent.clone()),
            text,
            home: Some(home.to_owned()),
        });
    }
}

/// The one place that says that nothing of a past lies after `now`: a row
/// later than that is a fault of what made it. A build with checks fails on
/// it, a release says so and leaves the row out.
pub(crate) fn come(t: i64, now: i64, what: &dyn Fn() -> String) -> Result<bool, String> {
    if t <= now {
        return Ok(true);
    }
    let late = format!(
        "{} lies {:.1} s after the moment the home is made for",
        what(),
        (t - now) as f64 / 1000.0
    );
    if cfg!(debug_assertions) {
        return Err(late);
    }
    tracing::error!("the demo's past: {late}; it is left out");
    Ok(false)
}

impl Past {
    /// Leaves out what has not come yet ([`come`]).
    fn only_come(&mut self, now: i64) -> Result<(), String> {
        let mut wrong = Ok(());
        let mut check = |t: i64, what: &dyn Fn() -> String| match come(t, now, what) {
            Ok(has) => has,
            Err(e) => {
                wrong = Err(e);
                false
            }
        };
        let r = &mut self.rows;
        r.samples
            .retain(|s| check(s.1, &|| format!("a reading of the value {}", s.0)));
        r.states
            .retain(|s| check(s.1, &|| format!("a state of the value {}", s.0)));
        r.stats.retain(|(hour, s)| {
            let len = if *hour { HOUR } else { super::FIVE_MIN };
            check(s.start + len, &|| {
                format!("the end of a summary of the value {}", s.value_id)
            })
        });
        r.activity.retain(|a| {
            check(a.t, &|| {
                format!("an entry of the log ({}, {:?})", a.what, a.device)
            })
        });
        wrong
    }
}

/// Writes a batch of the past at `now`.
pub(crate) fn write(dbs: &mut Dbs, mut past: Past, now: i64) -> Result<(), String> {
    past.only_come(now)?;
    for (t, (device, part, capability, value)) in std::mem::take(&mut past.dropped) {
        dbs.history_named(&crate::db::week_name(t))?
            .prepare_cached(
                "DELETE FROM activity WHERE t = ?1 AND what = 'change'
                   AND device = ?2 AND part = ?3 AND capability = ?4 AND value = ?5",
            )
            .and_then(|mut st| st.execute(params![t, device, part, capability, value]))
            .map_err(|e| e.to_string())?;
    }
    let w = History::write(&past.rows, dbs, now);
    if let Some((e, _)) = w.failed {
        return Err(e);
    }
    match w.left.first() {
        Some((week, e, _)) => Err(format!("{week}: {e}")),
        None => Ok(()),
    }
}

/// Changes a person, a rule, a scene or a routine made: the story's own,
/// which stay when the past is written around them.
const MADE: &str = "('person', 'rule', 'scene', 'routine')";

/// Values, each with its names.
pub(crate) type Values = Vec<(i64, ValueNames)>;

/// What [`clear`] left of the log, oldest first: what someone or something
/// of the story made.
#[derive(Default)]
pub(crate) struct Kept {
    /// Changes of the values: when each was, whose, to what, and what made
    /// it (`rule:hall_light_on`).
    pub changes: Vec<(i64, ValueNames, Data, String)>,
    /// The homes' modes: when, which home, its mode, and whether the entry
    /// names it; an entry that all went to sleep or that they woke up only
    /// says when it was night and when no more.
    pub modes: Vec<(i64, String, String, bool)>,
    /// Who went to sleep (`true`) and who woke up: when, in which home, who,
    /// and what did it.
    pub sleeps: Vec<(i64, String, String, bool, Option<Cause>)>,
}

/// Deletes the entries of a home that say that `person` went to sleep or
/// woke up, from `from` to `until`: the past writes them anew.
pub(crate) fn drop_sleeps(
    dbs: &mut Dbs,
    home: &str,
    person: &str,
    from: i64,
    until: i64,
) -> Result<(), String> {
    for week in dbs.week_names() {
        let conn = match dbs.history_named(&week) {
            Ok(c) => c,
            Err(x) if crate::db::is_not_current(&x) => continue,
            Err(x) => return Err(x),
        };
        conn.execute(
            "DELETE FROM activity WHERE what = 'person' AND t >= ?3 AND t <= ?4 AND home = ?1
               AND json_extract(data, '$.person') = ?2 AND json_extract(data, '$.asleep') IS NOT NULL",
            params![home, person, from, until],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Deletes what the files hold of `values` before `until`: what the devices
/// said while the home was made, which was asked of them at a moment here
/// and there. So a counter's rows hold no hour that counts the days since
/// the moment before. Of the activity log go the changes the devices told by
/// themselves, who came and went, and the homes' modes: the past writes them
/// at their hours. What a person, a rule, a scene or a routine did stays,
/// told by its cause, but of the values `worked_out`, which follow from
/// others.
pub(crate) fn clear(
    dbs: &mut Dbs,
    values: &[(i64, ValueNames)],
    worked_out: &[ValueNames],
    until: i64,
) -> Result<Kept, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let ids = Json::from(values.iter().map(|(v, _)| *v).collect::<Vec<_>>()).to_string();
    let named = |k: &ValueNames| format!("{}/{}/{}/{}", k.0, k.1, k.2, k.3);
    let names: HashSet<String> = values.iter().map(|(_, k)| named(k)).collect();
    let names = Json::from(names.into_iter().collect::<Vec<_>>()).to_string();
    let worked_out = Json::from(worked_out.iter().map(named).collect::<Vec<_>>()).to_string();
    let mut kept = Kept::default();
    for week in dbs.week_names() {
        let conn = match dbs.history_named(&week) {
            Ok(c) => c,
            // A week of another format is neither read nor written.
            Err(x) if crate::db::is_not_current(&x) => continue,
            Err(x) => return Err(x),
        };
        let tx = conn.unchecked_transaction().map_err(e)?;
        for table in ["sample", "state_change"] {
            tx.execute(
                &format!(
                    "DELETE FROM {table} WHERE t < ?2 AND value_id IN (SELECT value FROM json_each(?1))"
                ),
                params![ids, until],
            )
            .map_err(e)?;
        }
        let of_values = "what = 'change' AND device || '/' || part || '/' || capability || '/' || value \
                   IN (SELECT value FROM json_each(?1))";
        // Other entries of people (a sign-in) say nobody's presence.
        tx.execute(
            &format!(
                "DELETE FROM activity WHERE t < ?2 AND (cause_by IS NULL OR cause_by NOT IN {MADE})
                   AND (what = 'presence' OR (what = 'person' AND json_extract(data, '$.person') IS NOT NULL)
                     OR ({of_values}))"
            ),
            params![names, until],
        )
        .map_err(e)?;
        tx.execute(
            &format!("DELETE FROM activity WHERE t < ?2 AND {of_values}"),
            params![worked_out, until],
        )
        .map_err(e)?;
        {
            let mut st = tx
                .prepare(&format!(
                    "SELECT t, device, part, capability, value, data,
                       coalesce(cause_by, '') || ':' || coalesce(cause_id, '')
                     FROM activity WHERE t < ?2 AND {of_values}"
                ))
                .map_err(e)?;
            let rows = st
                .query_map(params![names, until], |r| {
                    let data: Option<String> = r.get(5)?;
                    let key: ValueNames = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
                    Ok((r.get(0)?, key, data, r.get(6)?))
                })
                .map_err(e)?;
            for row in rows {
                let (t, key, data, by) = row.map_err(e)?;
                if let Some(d) = data.and_then(|d| serde_json::from_str(&d).ok()) {
                    kept.changes.push((t, key, d, by));
                }
            }
            let mut st = tx
                .prepare(
                    "SELECT t, home, mode, named FROM (
                       SELECT t, home, json_extract(data, '$.home_mode') IS NOT NULL AS named,
                         coalesce(json_extract(data, '$.home_mode'),
                           CASE json_extract(data, '$.occupancy')
                             WHEN 'everyone_asleep' THEN 'night' WHEN 'someone_home' THEN 'home' END) AS mode
                       FROM activity WHERE t < ?1 AND what = 'presence' AND home IS NOT NULL)
                     WHERE mode IS NOT NULL",
                )
                .map_err(e)?;
            let rows = st
                .query_map(params![until], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(e)?;
            for row in rows {
                kept.modes.push(row.map_err(e)?);
            }
            let mut st = tx
                .prepare(
                    "SELECT t, home, json_extract(data, '$.person'), json_extract(data, '$.asleep'),
                       cause_by, cause_id, parent
                     FROM activity WHERE t < ?1 AND what = 'person' AND home IS NOT NULL
                       AND json_extract(data, '$.person') IS NOT NULL
                       AND json_extract(data, '$.asleep') IS NOT NULL",
                )
                .map_err(e)?;
            let rows = st
                .query_map(params![until], |r| {
                    let by: Option<String> = r.get(4)?;
                    let cause = match by.as_deref().and_then(CauseBy::parse) {
                        Some(by) => Some(Cause {
                            by,
                            id: r.get(5)?,
                            parent: r.get(6)?,
                        }),
                        None => None,
                    };
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, cause))
                })
                .map_err(e)?;
            for row in rows {
                kept.sleeps.push(row.map_err(e)?);
            }
        }
        tx.commit().map_err(e)?;
    }
    kept.changes.sort_by_key(|c| c.0);
    kept.modes.sort_by_key(|c| c.0);
    kept.sleeps.sort_by_key(|c| c.0);
    let tx = dbs.stats.unchecked_transaction().map_err(e)?;
    for (table, len) in [("stat_5min", super::FIVE_MIN), ("stat_hour", HOUR)] {
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE start < ?2 AND value_id IN (SELECT value FROM json_each(?1))"
            ),
            params![ids, until - until.rem_euclid(len) + len],
        )
        .map_err(e)?;
    }
    tx.execute(super::DELETE_RUNS_SQL, params![ids]).map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(kept)
}

impl History {
    /// Forgets the periods that run of these values and what is not written
    /// of them, readings after `until` aside: their past is written in
    /// place of it ([`clear`]).
    pub(crate) fn forget_before(&mut self, values: &HashSet<i64>, until: i64) {
        for v in values {
            self.drop_running(*v);
            self.seeds.remove(&(*v, true));
            self.seeds.remove(&(*v, false));
            self.last_stored.remove(v);
            self.held.remove(v);
        }
        self.samples.retain(|s| s.1 >= until || !values.contains(&s.0));
        self.states.retain(|s| s.1 >= until || !values.contains(&s.0));
        self.finished.retain(|(_, r)| !values.contains(&r.value_id));
        self.runs.retain(|r| !values.contains(&r.value_id));
        let list: Vec<i64> = values.iter().copied().collect();
        self.forget_on_times(&list);
        // What was worked out from rows that go.
        self.closed = Default::default();
        self.usual_days = Default::default();
    }
}
