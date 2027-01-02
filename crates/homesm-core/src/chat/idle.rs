//! Chat's part of the core's minute (architecture.md, "Inside a chat
//! file"): a chat file nothing read or wrote for [`IDLE_MS`] is closed, and
//! its home's roster let go; an open subscription is not a use; the counts
//! of pace whose window has passed go; uploads unused for their 10 minutes
//! are deleted, and a file that still holds one stays open until it goes.
//! With no chat file open and no count held it costs nothing, not even a
//! call to the writer.

use homesm_base::time::now_ms;

use crate::core::{Core, lock};

use super::IDLE_MS;

/// At the core's minute tick, at `now`: the homes whose chat file it
/// closed.
pub async fn minute(core: &Core, now: i64) -> Vec<String> {
    {
        let mut m = lock(&core.model);
        for h in m.chat.homes.values_mut() {
            if let Some(l) = h.live.as_mut()
                && !l.pace.is_empty()
            {
                l.pace.sweep(now);
            }
        }
        if !m.chat.pace.is_empty() {
            m.chat.pace.sweep(now);
        }
    }
    if core.db.chat_files_open() == 0 {
        return Vec::new();
    }
    // The read marks and the work handed over that wait are written first;
    // uploads unused for their 10 minutes go, and a file that still holds
    // one stays open until it goes.
    match core
        .db
        .call(move |dbs| {
            dbs.chat_flush(now);
            let keep = super::pictures::sweep(dbs, now);
            Ok(dbs.chat_close_idle(now, IDLE_MS, &keep))
        })
        .await
    {
        Ok(closed) => {
            // A home whose file closed lets its roster go: the next use makes
            // it again (roster::get).
            let mut m = lock(&core.model);
            for h in &closed {
                if let Some(l) = m.chat.homes.get_mut(h).and_then(|x| x.live.as_mut()) {
                    l.roster = None;
                }
            }
            closed
        }
        Err(e) => {
            tracing::warn!("chat: idle files were not closed: {e}");
            Vec::new()
        }
    }
}

/// At an orderly stop: what the open chat files hold to write is written.
pub async fn stop(core: &Core) {
    if core.db.chat_files_open() == 0 {
        return;
    }
    let now = now_ms();
    if let Err(e) = core
        .db
        .call(move |dbs| {
            dbs.chat_flush(now);
            Ok(())
        })
        .await
    {
        tracing::warn!("chat: what the files held was not written at the stop: {e}");
    }
}

/// [`minute`] at this moment, from the core's minute tick.
pub async fn tick(core: &Core) {
    let closed = minute(core, now_ms()).await;
    if !closed.is_empty() {
        tracing::debug!("chat: closed the idle files of {}", closed.join(", "));
    }
}
