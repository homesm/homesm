//! Read marks (docs/contracts/api.md, "Chat kept in HomeSM", "Read marks,
//! writing marks, counts"): `POST /chat/conversations/{cv}/read`
//! with the number read and the epoch it was read in. A person has one mark
//! for a conversation, which starts at their start and only moves forward;
//! one of another epoch is dropped, one beyond the newest number is that
//! number. It takes no number of the conversation. It goes to the person's
//! other connections at once (`live::emit`), and the writer writes it at
//! the core's minute, every mark that waits in one step (`held::Held::mark`);
//! one of the last minute may be lost in a power cut. A page in
//! panel mode moves none: with `?panel=` it is refused (`403`).

use axum::extract::{Query, State};
use serde::Deserialize;

use crate::api::{ApiError, Auth, Body, R, St, no_content};

use super::conversations::cv_id;
use super::may::{self, Act, Asker, View};
use super::members::{self, Want};
use super::route::{Path, Route, route};
use super::store;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[route!(Post, "/chat/conversations/{cv}/read", read)];

/// `?panel=`: sent by a page in panel mode.
#[derive(Debug, Default, Deserialize)]
struct PanelQ {
    #[serde(default)]
    panel: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadIn {
    seq: i64,
    epoch: String,
}

async fn read(
    State(core): St,
    Auth(p): Auth,
    Path(cv): Path<String>,
    Query(q): Query<PanelQ>,
    Body(b): Body<ReadIn>,
) -> R {
    let a = Asker::of(&core, &p)?;
    // Asked before the file is opened: a wall panel moves no read mark.
    may::before(
        &a,
        &Act::Mark {
            panel: q.panel.is_some(),
        },
    )?;
    let cv = cv_id(&cv)?;
    if b.seq < 0 {
        return Err(ApiError::invalid("/seq", "a number"));
    }
    if !(8..=32).contains(&b.epoch.len())
        || !b
            .epoch
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(ApiError::invalid("/epoch", "an epoch"));
    }
    members::on_file(&core, &p.home, Want::Make, move |on| {
        let Some(l) = store::load(&on.file.conn, &cv)? else {
            return Ok(Err(ApiError::not_member()));
        };
        let v = View::of(&l, on.roster, &a.person);
        if let Err(e) = may::may(&a, &Act::Open, Some(&v)) {
            return Ok(Err(e));
        }
        // Read in another file: dropped.
        if b.epoch != on.file.epoch {
            return Ok(Ok(()));
        }
        let Some(me) = l.person(&a.person) else {
            return Ok(Err(ApiError::not_member()));
        };
        let start = me.start.unwrap_or(0);
        let has = me
            .read
            .unwrap_or(start)
            .max(start)
            .max(on.file.held.waiting_mark(&cv, &a.person).unwrap_or(0));
        let newest = on.file.held.seq(&on.file.conn, &cv)?;
        let seq = b.seq.min(newest);
        if seq > has {
            let crate::db::ChatFile { conn, held, .. } = &mut *on.file;
            held.mark(conn, &cv, &a.person, seq)?;
            on.notes.read.push((cv.clone(), a.person.clone(), seq));
        }
        Ok(Ok(()))
    })
    .await?;
    no_content()
}
