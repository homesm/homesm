//! A notification that is over: the one place that writes it answered and
//! tells its person's screens. A rule's question is written so only after the
//! run that waited for it (`automation::answer_kept`).
//!
//! A question asked of several people is one notification for each. Where the
//! first answer settles it for all (a rule's `notify` with `wait`, a wish from
//! the Kids view, an energy alert somebody looks at), or nothing waits for an
//! answer any more, the copies nobody answered are closed here: their buttons
//! go, and they no longer count as waiting. What was sent to a person's
//! channels stays as it is; a button pressed there afterwards does nothing.

use crate::automation::ENGINE_NOTE;
use crate::core::{Core, NotificationRec, lock};
use crate::db::Dbs;
use crate::events::Topic;
use crate::model::FIRST_HOME;
use rusqlite::params;
use serde_json::Value as Json;

/// What a notification closed without an answer says, as one its person
/// dismissed.
pub(crate) const NO_ANSWER: &str = "dismissed";

/// Tells every screen of its person how a notification is now.
pub(crate) fn tell(core: &Core, rec: &NotificationRec) {
    core.bus.send(
        Topic::Notification {
            person: rec.person.clone(),
        },
        rec.json(),
    );
}

/// On the writer: a notification is answered. Written again it changes
/// nothing.
pub(crate) fn write(dbs: &Dbs, id: &str, answer: &str) -> Result<(), String> {
    dbs.home
        .execute(
            "UPDATE notification SET answered = ?1 WHERE id = ?2 AND answered IS NOT ?1",
            params![answer, id],
        )
        .map(|_| ())
        .map_err(|e| format!("home.db: {e}"))
}

/// Marks those that `which` picks and nobody answered as over, with `answer`,
/// and tells their people's screens. Their ids: the caller has them written.
pub(crate) fn settle(core: &Core, which: impl Fn(&NotificationRec) -> bool, answer: &str) -> Vec<String> {
    let closed: Vec<NotificationRec> = {
        let mut n = lock(&core.notifications);
        n.iter_mut()
            .filter(|x| x.answered.is_none() && which(x))
            .map(|x| {
                x.answered = Some(answer.to_owned());
                x.clone()
            })
            .collect()
    };
    closed
        .into_iter()
        .map(|rec| {
            tell(core, &rec);
            rec.id
        })
        .collect()
}

/// Closes those that `which` picks and nobody answered, as `answer`. For
/// those no rule's run waits for: a rule's own question is written closed
/// after its run (`automation::close_question`).
pub(crate) fn close(core: &Core, which: impl Fn(&NotificationRec) -> bool, answer: &str) {
    let ids = settle(core, which, answer);
    if !ids.is_empty() {
        post(core, ids, answer);
    }
}

/// Has notifications that are over written, without waiting.
pub(crate) fn post(core: &Core, ids: Vec<String>, answer: &str) {
    let answer = answer.to_owned();
    core.db.post(move |dbs| {
        for id in &ids {
            if let Err(e) = write(dbs, id, &answer) {
                tracing::warn!("notification {id} is over but was not written so: {e}");
            }
        }
    });
}

/// The home and the engine's id of a rule's notification that can be
/// answered; `None` for any other.
pub(crate) fn rules_own(rec: &NotificationRec) -> Option<(&str, &str)> {
    let engine = rec.body.get(ENGINE_NOTE).and_then(Json::as_str)?;
    let home = rec.body.get("home").and_then(Json::as_str).unwrap_or(FIRST_HOME);
    Some((home, engine))
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod tests;
