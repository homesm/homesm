//! The presence of a past written at once, for the maker of a demo's home
//! (demo/past.rs): each home's modes in `state.db`, and since when its
//! people and its mode are what they are now. The entries of who came and
//! went are the activity log's, which the maker writes with the rest of the
//! past, in the words of [`super::change_text`].

use homesm_rules::{HomeMode, PresenceChange};
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::core::{Core, lock};
use crate::db::Dbs;

/// What an entry of the activity log says of a person's change: its data
/// and its words.
pub(crate) fn person_entry(home: &str, person: &str, name: &str, change: PresenceChange) -> (Json, String) {
    let mut data = json!({ "person": person, "place": home });
    let (key, is) = match change {
        PresenceChange::Arrives => ("home", true),
        PresenceChange::Leaves => ("home", false),
        PresenceChange::FallsAsleep => ("asleep", true),
        PresenceChange::WakesUp => ("asleep", false),
    };
    data[key] = json!(is);
    (data, super::change_text(name, change))
}

/// What an entry of the log says of a home's new mode.
pub(crate) fn mode_entry(home: &str, mode: HomeMode) -> (Json, String) {
    (
        json!({ "home_mode": mode.as_str(), "place": home }),
        format!("the home's mode is now {}", mode.as_str()),
    )
}

/// Puts a home's modes, oldest first, in place of those it has.
pub(crate) fn put_modes(dbs: &mut Dbs, home: &str, all: &[(i64, HomeMode)], now: i64) -> Result<(), String> {
    let e = |e: rusqlite::Error| format!("state.db: {e}");
    let tx = dbs.state.unchecked_transaction().map_err(e)?;
    tx.execute("DELETE FROM mode_change WHERE home = ?1", params![home])
        .map_err(e)?;
    for (at, mode) in all {
        if !crate::history::past::come(*at, now, &|| format!("the mode {}", mode.as_str()))? {
            continue;
        }
        tx.prepare_cached("INSERT OR REPLACE INTO mode_change (home, at, mode) VALUES (?1, ?2, ?3)")
            .and_then(|mut st| st.execute(params![home, at, mode.as_str()]))
            .map_err(e)?;
    }
    tx.commit().map_err(e)
}

/// Has every home count whoever is out as gone, and itself as empty when
/// nobody is left, without the time it waits for either: a demo's story goes
/// from moment to moment, and no wait is left when its home is shown. The
/// home itself works it out, first the people, and then, called again, that
/// it is empty.
pub(crate) fn count_out(core: &Core) {
    {
        let mut m = lock(&core.model);
        let now = homesm_base::time::now_ms();
        for hp in m.presence.homes.values_mut() {
            let delays: Vec<(String, i64)> = hp
                .state
                .keys()
                .map(|p| (p.clone(), hp.settings(p).leave_delay))
                .collect();
            for (person, delay) in delays {
                if let Some(s) = hp.state.get_mut(&person) {
                    s.leave_from = s.leave_from.map(|from| from.min(now - delay));
                }
            }
            if let Some(e) = hp.house.emptying.as_mut() {
                e.until = e.until.min(now);
            }
        }
    }
    core.presence_wake.notify_one();
}

/// Since when a home's people and its mode are what they are, and who sleeps
/// since when, as its past says it: the state itself stays the one the home
/// worked out.
pub(crate) async fn since(
    core: &Core,
    home: &str,
    people: &[(String, i64)],
    asleep: &[(String, Option<i64>)],
    mode: Option<i64>,
) -> Result<(), String> {
    let (states, house) = {
        let mut m = lock(&core.model);
        let Some(hp) = m.presence.homes.get_mut(home) else {
            return Ok(());
        };
        for (person, t) in people {
            if let Some(s) = hp.state.get_mut(person) {
                s.since = Some(*t);
                s.changes = vec![*t];
            }
        }
        for (person, since) in asleep {
            if let Some(s) = hp.state.get_mut(person) {
                s.asleep_since = *since;
            }
        }
        if let (Some(t), Some(x)) = (mode, hp.house.mode.as_mut()) {
            x.since = t;
        }
        let states: Vec<(String, String)> = hp
            .state
            .iter()
            .map(|(p, s)| (p.clone(), serde_json::to_string(s).unwrap_or_default()))
            .collect();
        (states, serde_json::to_string(&hp.house).unwrap_or_default())
    };
    let home = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| format!("state.db: {e}");
            for (person, doc) in states {
                dbs.state
                    .execute(
                        "INSERT OR REPLACE INTO presence_state (home, person, doc) VALUES (?1, ?2, ?3)",
                        params![home, person, doc],
                    )
                    .map_err(e)?;
            }
            dbs.state
                .execute(
                    "INSERT OR REPLACE INTO household_state (home, doc) VALUES (?1, ?2)",
                    params![home, house],
                )
                .map_err(e)?;
            Ok(())
        })
        .await
}
