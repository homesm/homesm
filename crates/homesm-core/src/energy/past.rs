//! The energy of a past written at once, for the maker of a demo's home
//! (demo/past.rs): its hourly rows are in the history already
//! (history/past.rs), plain rows as the home itself writes them. Here are
//! the charging sessions, which the follower finds in the ten days of states
//! kept alone (energy/sessions.rs), and every day and month worked out
//! again. What a person brings in from elsewhere is energy/brought.rs's,
//! which marks it.

use std::sync::Arc;

use serde_json::json;

use crate::core::Core;
use crate::db::Dbs;

/// A charging session that ended.
pub(crate) struct Session {
    pub start: i64,
    pub end: i64,
    /// Wh.
    pub energy: f64,
}

/// Puts the sessions of a charger's part in place of those the home has,
/// oldest first, with the car it charged. The days made again work out what
/// each of them cost ([`super::sessions::redo`]), and the follower goes on
/// from the newest of them.
pub(crate) fn put_sessions(
    dbs: &mut Dbs,
    home: &str,
    (device, part): (&str, &str),
    car: Option<&str>,
    all: &[Session],
    now: i64,
) -> Result<usize, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let tx = dbs.stats.unchecked_transaction().map_err(e)?;
    tx.execute(
        "DELETE FROM energy_session WHERE home = ?1 AND device = ?2 AND part = ?3",
        [home, device, part],
    )
    .map_err(e)?;
    let mut n = 0;
    for s in all {
        if !crate::history::past::come(s.end, now, &|| "a charging session".into())? {
            continue;
        }
        let line = json!({
            "device": device, "part": part, "start": s.start, "end": s.end, "wh": s.energy, "vehicle": car,
        });
        n += super::sessions::put_imported(&tx, home, &line)?;
    }
    tx.commit().map_err(e)?;
    Ok(n)
}

/// Works out the days and months of every home with energy on again, from
/// their first hourly row to `now`, and waits until they are.
pub(crate) async fn settle(core: &Arc<Core>, now: i64) -> Result<(), String> {
    let homes: Vec<String> = {
        let m = crate::core::lock(&core.model);
        m.homes().iter().map(|h| h.id.clone()).collect()
    };
    for home in &homes {
        super::device::touch_home(core, home);
    }
    core.db
        .call(move |dbs| {
            for home in &homes {
                super::days::redo_from(dbs, home, i64::MIN)?;
            }
            Ok(())
        })
        .await?;
    super::days::roll_at(core, now).await;
    Ok(())
}
