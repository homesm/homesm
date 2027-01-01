//! The night through the program as it serves it (docs/contracts/api.md,
//! "Chat kept in HomeSM", "Keeping"): what the
//! keeping time let
//! go taken away by place with its own number, which never moves back; a
//! shorter keeping time only after its 7 days, its members told; people's
//! and automations' pictures past their times; the limits, the oldest first
//! and never a conversation's newest; a pin's end; keys after 8 days,
//! uploads unused and files no row holds; a night missed while the core was
//! stopped run at the next look; a clock never set or moved, which takes
//! nothing and says so. Old times are written into the file directly.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use homesm_base::time::{DAY, MINUTE, now_ms};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use super::held::Held;
use super::night;
use super::tests_rights::{House, house};
use super::todo::CLOCK_FLOOR_MS;
use crate::api::tests::{Answer, As, call, session};
use crate::core::{Core, lock};

const HERE: Option<&str> = Some("127.0.0.1");
const HOME: &str = "p_home";

pub(super) async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

fn key() -> String {
    homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

pub(super) fn text(s: &str) -> Json {
    json!([{ "kind": "text", "text": s }])
}

pub(super) async fn family(x: &House) -> String {
    let r = ask(x, "u_amy", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json[0]["id"].as_str().unwrap().to_owned()
}

/// Writes a message, which must be stored new: as it is answered.
pub(super) async fn say(x: &House, who: &str, cv: &str, words: &str) -> Json {
    let r = ask(
        x,
        who,
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": key(), "parts": text(words) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["message"].clone()
}

/// Runs `f` on the home's chat file on the writer; the counters are worked
/// out again after it, since it may write rows directly.
pub(super) async fn file<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&Connection) -> T + Send + 'static,
) -> T {
    core.db
        .call(move |d| {
            let fl = d.chat(HOME, crate::db::ChatOpen::Existing, now_ms())?.unwrap();
            let out = f(&fl.conn);
            fl.held = Held::default();
            Ok(out)
        })
        .await
        .unwrap()
}

fn places(c: &Connection, cv: &str) -> Vec<i64> {
    let mut st = c
        .prepare("SELECT place FROM message WHERE conversation = ?1 ORDER BY place")
        .unwrap();
    st.query_map([cv], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn expired(c: &Connection, cv: &str) -> i64 {
    c.query_row(
        "SELECT expired_before FROM conversation WHERE id = ?1",
        [cv],
        |r| r.get(0),
    )
    .unwrap()
}

async fn header(x: &House, cv: &str) -> Json {
    let r = ask(x, "u_amy", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

fn skipped(core: &Core) -> usize {
    lock(&core.history)
        .recent_activity()
        .filter(|a| a.what == "chat")
        .filter(|a| a.data.as_deref().is_some_and(|d| d.contains("expiry_skipped")))
        .count()
}

/// The steady clock as the night reads it, and a night at `now` after it.
async fn night_at(core: &Arc<Core>, now: i64, steady: i64) {
    night::night(core, HOME, now, steady).await.unwrap();
}

#[tokio::test]
async fn the_night_takes_away_by_place_with_a_number_of_its_own_that_never_moves_back() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let _one = say(&x, "u_amy", &fam, "one").await;
    let two = say(&x, "u_amy", &fam, "two").await;
    let three = say(&x, "u_amy", &fam, "three").await;
    // The second is edited after the third: the newest number is its change.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &format!(
            "/chat/conversations/{fam}/messages/{}",
            two["id"].as_str().unwrap()
        ),
        Some(json!({ "parts": text("two!"), "wording": two["wording"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let edited = r.json["message"]["rev"].as_i64().unwrap();
    let upto = two["place"].as_i64().unwrap();
    let before = header(&x, &fam).await["seq"].as_i64().unwrap();
    assert_eq!(before, edited);
    // Everything up to the second was stored 400 days ago.
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND place <= ?2",
            params![f2, upto, 400 * DAY],
        )
        .unwrap();
    })
    .await;
    let steady = night::steady_ms();
    night_at(core, now_ms(), steady).await;
    let f2 = fam.clone();
    let (left, exp) = file(core, move |c| (places(c, &f2), expired(c, &f2))).await;
    assert_eq!(exp, upto + 1, "its oldest places, up to one");
    assert!(left.iter().all(|p| *p > upto) && left.contains(&three["place"].as_i64().unwrap()));
    // Taking them away is a change with its own number, above the edit's,
    // and the number never moves back, also worked out from the file anew.
    let after = header(&x, &fam).await;
    assert_eq!(after["seq"].as_i64().unwrap(), edited + 1);
    assert_eq!(after["expired_before"], json!(upto + 1));
    core.db
        .call(|d| {
            d.chat_close(HOME);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(header(&x, &fam).await["seq"].as_i64().unwrap(), edited + 1);
    let next = say(&x, "u_amy", &fam, "four").await;
    assert_eq!(next["place"].as_i64().unwrap(), edited + 2);
    // A copy from before it is told to load again; one after it catches up.
    let path = format!("/chat/conversations/{fam}/messages?since=1");
    let r = ask(&x, "u_amy", "GET", &path, None).await;
    assert_eq!(r.json["reset"], json!(true), "{}", r.json);
    let path = format!("/chat/conversations/{fam}/messages?since={}", edited + 1);
    let r = ask(&x, "u_amy", "GET", &path, None).await;
    assert!(r.json.get("reset").is_none(), "{}", r.json);
    assert_eq!(r.json["upto"], json!(edited + 2));
    // Nothing more goes the same night, and no number is taken for nothing.
    night_at(core, now_ms(), night::steady_ms()).await;
    assert_eq!(header(&x, &fam).await["seq"].as_i64().unwrap(), edited + 2);
}

#[tokio::test]
async fn the_night_takes_at_most_500_in_a_step_each_with_a_number_of_its_own_and_keys_in_steps() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let now = now_ms();
    // 1,100 of Amy's written 400 days ago after what Family holds, which is
    // as old, and 600 written 9 days ago with their keys, then one today.
    let f2 = fam.clone();
    let (n_old, old, young) = file(core, move |c| {
        let base = super::held::counted(c, &f2).unwrap();
        c.execute(
            "UPDATE message SET at = ?2 WHERE conversation = ?1",
            params![f2, now - 401 * DAY],
        )
        .unwrap();
        let add = |place: i64, at: i64| {
            c.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts, key)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5, ?6)",
                params![f2, place, super::ids::message(place), at, text("a").to_string(), format!("{place:032}")],
            )
            .unwrap();
        };
        for i in 1..=1_100 {
            add(base + i, now - 400 * DAY + i);
        }
        for i in 1..=600 {
            add(base + 1_100 + i, now - 9 * DAY + i);
        }
        add(base + 1_701, now);
        let n_old: i64 = c
            .query_row(
                "SELECT count(*) FROM message WHERE conversation = ?1 AND place <= ?2",
                params![f2, base + 1_100],
                |r| r.get(0),
            )
            .unwrap();
        (n_old, base + 1_100, base + 1_701)
    })
    .await;
    let before = header(&x, &fam).await["seq"].as_i64().unwrap();
    assert_eq!(before, young);
    night_at(core, now, night::steady_ms()).await;
    let f2 = fam.clone();
    let (exp, keyed, left): (i64, Vec<i64>, usize) = file(core, move |c| {
        let mut st = c
            .prepare("SELECT place FROM message WHERE conversation = ?1 AND key IS NOT NULL ORDER BY place")
            .unwrap();
        let keyed = st
            .query_map([&f2], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        (expired(c, &f2), keyed, places(c, &f2).len())
    })
    .await;
    assert_eq!(exp, old + 1, "all that the keeping time let go");
    assert_eq!(left, 601);
    // What Family held before and the 1,100: in steps of at most 500, each
    // moving `expired_before` with a number of its own.
    let steps = (n_old + 499) / 500;
    assert!(steps >= 3);
    assert_eq!(
        header(&x, &fam).await["seq"].as_i64().unwrap(),
        before + steps,
        "{steps} steps"
    );
    // The 600 keys older than 8 days, more than one step of them, went;
    // today's stays.
    assert_eq!(keyed, [young]);
}

#[tokio::test]
async fn a_shorter_keeping_time_takes_away_only_after_its_seven_days_and_its_members_are_told() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "forty days old").await;
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?2 WHERE conversation = ?1",
            params![f2, 40 * DAY],
        )
        .unwrap();
    })
    .await;
    let keep = json!({ "messages": 30, "people_pictures": 30, "home_pictures": 30 });
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        "/chat",
        Some(json!({ "on": true, "keep": keep })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["keep_from"].is_string(), "{}", r.json);
    // Every member is told, in a notification that names no conversation.
    let told: i64 = core
        .db
        .call(|d| {
            d.home
                .query_row(
                    "SELECT count(*) FROM notification WHERE body LIKE '%Chat will keep less%'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let members: i64 = file(core, |c| {
        c.query_row(
            "SELECT count(DISTINCT id) FROM member WHERE kind = 'person' AND left IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert!(members > 1);
    assert_eq!(told, members);
    // Until then the longer time holds; 8 days later the shorter.
    let (now, steady) = (now_ms(), night::steady_ms());
    night_at(core, now, steady).await;
    let f2 = fam.clone();
    assert_eq!(file(core, move |c| expired(c, &f2)).await, 0);
    night_at(core, now + 8 * DAY, steady + 8 * DAY).await;
    let f2 = fam.clone();
    assert!(file(core, move |c| expired(c, &f2)).await > 1);
}

/// A picture of a message, written directly with its two files: its id.
async fn picture(x: &House, cv: &str, place: i64, kind: &str, age: i64) -> String {
    let cp = format!("cp_{}", homesm_base::ids::random(12));
    let folder = x.h.dir.join("chat").join(HOME).join("pictures");
    std::fs::write(folder.join(&cp), b"picture").unwrap();
    std::fs::write(folder.join(format!("{cp}.small")), b"small").unwrap();
    let mut att =
        json!({ "kind": "picture", "from": kind, "id": cp, "small": true, "width": 10, "height": 10 });
    if kind == "camera" {
        att["camera"] = json!({ "device": "d_cam", "part": "main" });
    }
    let (cv, cp2, kind) = (cv.to_owned(), cp.clone(), kind.to_owned());
    file(x.core(), move |c| {
        c.execute(
            "INSERT INTO picture (id, kind, type, by, at, bytes, width, height, small, small_type, conversation, place)
             VALUES (?1, ?2, 'jpeg', 'u_amy', ?3, 100, 10, 10, 10, 'jpeg', ?4, ?5)",
            params![cp2, if kind == "camera" { "camera" } else { "person" }, now_ms() - age, cv, place],
        )
        .unwrap();
        c.execute(
            "UPDATE message SET attachment = ?3 WHERE conversation = ?1 AND place = ?2",
            params![cv, place, att.to_string()],
        )
        .unwrap();
    })
    .await;
    cp
}

fn gone(c: &Connection, cp: &str) -> bool {
    c.query_row("SELECT coalesce(gone, 0) FROM picture WHERE id = ?1", [cp], |r| {
        r.get::<_, i64>(0)
    })
    .unwrap()
        != 0
}

#[tokio::test]
async fn pictures_go_after_their_own_times_and_answer_410() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let mut at = Vec::new();
    for w in ["a", "b", "c"] {
        at.push(say(&x, "u_amy", &fam, w).await["place"].as_i64().unwrap());
    }
    let old = picture(&x, &fam, at[0], "person", 91 * DAY).await;
    let still = picture(&x, &fam, at[1], "camera", 31 * DAY).await;
    let young = picture(&x, &fam, at[2], "person", 31 * DAY).await;
    let before = header(&x, &fam).await["seq"].as_i64().unwrap();
    night_at(core, now_ms(), night::steady_ms()).await;
    let ids = (old.clone(), still.clone(), young.clone());
    let (a, b, c) = file(core, move |c| (gone(c, &ids.0), gone(c, &ids.1), gone(c, &ids.2))).await;
    assert_eq!(
        (a, b, c),
        (true, true, false),
        "people's 90 days, automations' 30"
    );
    let folder = x.h.dir.join("chat").join(HOME).join("pictures");
    assert!(!folder.join(&old).exists() && !folder.join(format!("{old}.small")).exists());
    assert!(!folder.join(&still).exists());
    assert!(folder.join(&young).exists());
    let r = ask(&x, "u_amy", "GET", &format!("/chat/pictures/{old}"), None).await;
    assert_eq!(r.status, StatusCode::GONE);
    // Each message says so, as a change with its own number; the message
    // itself is kept.
    let path = format!("/chat/conversations/{fam}/messages?since={before}");
    let r = ask(&x, "u_amy", "GET", &path, None).await;
    let msgs = r.json["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 2, "{}", r.json);
    assert_eq!(msgs[0]["attachment"]["gone"], json!(true));
    assert_eq!(r.json["upto"], json!(before + 2));
}

#[tokio::test]
async fn beyond_its_limits_a_home_gives_up_its_oldest_but_never_a_conversations_newest() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // A quiet conversation of Amy's with 100 recent messages, and Family
    // with 300 old ones after what it holds.
    let now = now_ms();
    let f2 = fam.clone();
    let newest = file(core, move |c| {
        c.execute(
            "INSERT INTO conversation (id, kind, made) VALUES ('cv_quietquiet', 'group', ?1)",
            [now],
        )
        .unwrap();
        c.execute(
            "INSERT INTO member (conversation, kind, id, role, since, own, start) VALUES ('cv_quietquiet', 'person', 'u_amy', 'admin', ?1, 1, 0)",
            [now],
        )
        .unwrap();
        let base = super::held::counted(c, &f2).unwrap();
        let add = |cv: &str, place: i64, at: i64| {
            c.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                params![cv, place, super::ids::message(place), at, text("a").to_string()],
            )
            .unwrap();
        };
        for i in 1..=300 {
            add(&f2, base + i, now - 300 * DAY + i);
        }
        for i in 1..=100 {
            add("cv_quietquiet", i, now - DAY + i);
        }
        c.execute(
            "UPDATE message SET at = ?2 WHERE conversation = ?1 AND place <= ?3",
            params![f2, now - 301 * DAY, base],
        )
        .unwrap();
        base + 300
    })
    .await;
    // Two pictures of 100 bytes, against a limit of 150: the older goes.
    let older = picture(&x, "cv_quietquiet", 1, "person", 2 * DAY).await;
    let newer = picture(&x, "cv_quietquiet", 2, "person", DAY).await;
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night.limits = Some((250, u64::MAX, 150));
    }
    night_at(core, now_ms(), night::steady_ms()).await;
    let f2 = fam.clone();
    let ids = (older.clone(), newer.clone());
    let (fam_left, quiet_left, exp, a, b) = file(core, move |c| {
        (
            places(c, &f2),
            places(c, "cv_quietquiet"),
            expired(c, &f2),
            gone(c, &ids.0),
            gone(c, &ids.1),
        )
    })
    .await;
    assert_eq!((a, b), (true, false), "the oldest picture first");
    assert_eq!(fam_left.len(), 200, "Family's newest 200 stay");
    assert_eq!(fam_left.first(), Some(&(newest - 199)));
    assert_eq!(exp, newest - 199);
    assert_eq!(quiet_left.len(), 100, "a quiet conversation is not emptied");
}

#[tokio::test]
async fn a_pin_is_taken_down_at_its_end_as_a_change_of_its_message() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "the plumber comes at 9").await;
    let id = m["id"].as_str().unwrap().to_owned();
    let pin = format!("/chat/conversations/{fam}/messages/{id}/pin");
    let r = ask(&x, "u_amy", "PUT", &pin, Some(json!({ "until": "tonight" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let end = homesm_base::time::parse_rfc3339(r.json["pins"][0]["until"].as_str().unwrap()).unwrap();
    // Chat's one timer takes it down then.
    let due = lock(&core.model).chat.homes[HOME].night.pin;
    assert_eq!(due, Some(end));
    // A second with the same end, and a third that stays.
    let mut more = Vec::new();
    for (words, until) in [
        ("keys under the mat", json!("tonight")),
        ("the wifi", json!(null)),
    ] {
        let id = say(&x, "u_amy", &fam, words).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = format!("/chat/conversations/{fam}/messages/{id}/pin");
        let body = if until.is_null() {
            json!({})
        } else {
            json!({ "until": until })
        };
        let r = ask(&x, "u_amy", "PUT", &path, Some(body)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        more.push(id);
    }
    let rev = header(&x, &fam).await["seq"].as_i64().unwrap();
    // Their end came.
    file(core, |c| {
        c.execute(
            "UPDATE pin SET until = ?1 WHERE until IS NOT NULL",
            [now_ms() - 1_000],
        )
        .unwrap();
    })
    .await;
    night::pins(core, HOME, now_ms()).await.unwrap();
    let h = header(&x, &fam).await;
    let left: Vec<Json> = h["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["message"].clone())
        .collect();
    assert_eq!(left, [json!(more[1])], "the pin without an end stays");
    assert_eq!(
        h["seq"].as_i64().unwrap(),
        rev + 2,
        "each a change with its own number"
    );
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages/{id}"),
        None,
    )
    .await;
    let first = r.json["message"]["rev"].as_i64().unwrap();
    assert!(first == rev + 1 || first == rev + 2, "{}", r.json);
    assert_eq!(
        lock(&core.model).chat.homes[HOME].night.pin,
        None,
        "no timer left"
    );
}

#[tokio::test]
async fn a_night_missed_while_the_core_was_stopped_runs_at_the_next_look() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "old").await;
    let now = now_ms();
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?2 WHERE conversation = ?1",
            params![f2, 400 * DAY],
        )
        .unwrap();
        // The night last ran two days ago.
        c.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('night', ?1)",
            [(now - 2 * DAY).to_string()],
        )
        .unwrap();
    })
    .await;
    // As at a start: nothing known of the file yet, so it is looked at now.
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night = night::Due::default();
    }
    assert!(night::next_due(core).is_some_and(|t| t <= now_ms()));
    night::run_due(core, HOME, now, night::steady_ms()).await.unwrap();
    let f2 = fam.clone();
    assert!(file(core, move |c| expired(c, &f2)).await > 1, "the night ran");
    let d = lock(&core.model).chat.homes[HOME].night.clone();
    assert!(d.looked && d.file && !d.running);
    assert_eq!(d.last, Some(now));
    assert!(d.used > 0, "what chat takes is measured");
    // Its next is tomorrow's.
    assert!(night::next_due(core).is_some_and(|t| t > now && t <= now + DAY));
}

#[tokio::test]
async fn a_clock_never_set_or_moved_takes_nothing_and_says_so() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "old").await;
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?2 WHERE conversation = ?1",
            params![f2, 400 * DAY],
        )
        .unwrap();
    })
    .await;
    let steady = night::steady_ms();
    // Never set.
    night_at(core, CLOCK_FLOOR_MS - DAY, steady).await;
    let f2 = fam.clone();
    assert_eq!(file(core, move |c| expired(c, &f2)).await, 0);
    assert_eq!(skipped(core), 1, "an activity entry instead");
    // Set two years ahead while the core ran since the last night.
    let now = now_ms();
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night.last = Some(now);
        c.night.steady = Some(steady);
    }
    night_at(core, now + 730 * DAY, steady + DAY).await;
    let f2 = fam.clone();
    assert_eq!(file(core, move |c| expired(c, &f2)).await, 0);
    assert_eq!(skipped(core), 2);
    // The next night is judged against that one, and runs.
    night_at(core, now + 731 * DAY, steady + 2 * DAY).await;
    let f2 = fam.clone();
    assert!(file(core, move |c| expired(c, &f2)).await > 1);
    assert_eq!(skipped(core), 2);
}

/// Sets a file's time of change `ago` in the past.
fn aged(p: &std::path::Path, ago: Duration) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - ago).unwrap();
}

#[tokio::test]
async fn keys_after_eight_days_unused_uploads_and_files_no_row_holds_go() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let old = say(&x, "u_amy", &fam, "nine days ago").await;
    let new = say(&x, "u_amy", &fam, "today").await;
    let (p_old, p_new) = (old["place"].as_i64().unwrap(), new["place"].as_i64().unwrap());
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND place = ?2",
            params![f2, p_old, 9 * DAY],
        )
        .unwrap();
        // An upload unused since 20 minutes, in a file the minute did not
        // see open.
        c.execute(
            "INSERT INTO picture (id, kind, type, by, at, bytes) VALUES ('cp_unused00001', 'person', 'webp', 'u_amy', ?1, 10)",
            [now_ms() - 20 * MINUTE],
        )
        .unwrap();
    })
    .await;
    let folder = x.h.dir.join("chat").join(HOME).join("pictures");
    for n in [
        "cp_unused00001",
        "cp_orphan00001",
        "cp_orphan00001.small",
        ".cp_upload0001.up",
        "cp_young000001",
    ] {
        std::fs::write(folder.join(n), b"x").unwrap();
    }
    for n in ["cp_orphan00001", "cp_orphan00001.small", ".cp_upload0001.up"] {
        aged(&folder.join(n), Duration::from_secs(3_600));
    }
    night_at(core, now_ms(), night::steady_ms()).await;
    let f2 = fam.clone();
    let (k_old, k_new, unused): (Option<String>, Option<String>, i64) = file(core, move |c| {
        let k = |p: i64| -> Option<String> {
            c.query_row(
                "SELECT key FROM message WHERE conversation = ?1 AND place = ?2",
                params![f2, p],
                |r| r.get(0),
            )
            .unwrap()
        };
        let unused = c
            .query_row(
                "SELECT count(*) FROM picture WHERE id = 'cp_unused00001'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (k(p_old), k(p_new), unused)
    })
    .await;
    assert_eq!(k_old, None, "a key older than 8 days");
    assert!(k_new.is_some());
    assert_eq!(unused, 0);
    let left: Vec<String> = {
        let mut v: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    assert_eq!(left, ["cp_young000001"], "a file written within 10 minutes stays");
}

#[tokio::test]
async fn pins_unused_uploads_and_files_no_row_holds_go_in_steps_of_500_until_none_is_left() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let now = now_ms();
    // 600 of each, more than a step: pins whose end came on 600 messages,
    // uploads unused for 20 minutes, and files no row holds, an hour old.
    let f2 = fam.clone();
    let base = file(core, move |c| {
        let tx = c.unchecked_transaction().unwrap();
        let base = super::held::counted(&tx, &f2).unwrap();
        for i in 1..=600 {
            let p = base + i;
            tx.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                params![f2, p, super::ids::message(p), now, text("a").to_string()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO pin (conversation, place, by, at, until) VALUES (?1, ?2, 'u_amy', ?3, ?4)",
                params![f2, p, now - DAY, now - 1_000],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO picture (id, kind, type, by, at, bytes) VALUES (?1, 'person', 'webp', 'u_amy', ?2, 10)",
                params![format!("cp_unused{i:05}"), now - 20 * MINUTE],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        base
    })
    .await;
    let folder = x.h.dir.join("chat").join(HOME).join("pictures");
    for i in 1..=600 {
        let p = folder.join(format!("cp_orphan{i:05}"));
        std::fs::write(&p, b"x").unwrap();
        aged(&p, Duration::from_secs(3_600));
    }
    night::pins(core, HOME, now).await.unwrap();
    let h = header(&x, &fam).await;
    assert_eq!(h["pins"], json!([]));
    assert_eq!(
        h["seq"].as_i64().unwrap(),
        base + 1_200,
        "each pin's end a change with a number of its own"
    );
    night_at(core, now, night::steady_ms()).await;
    let left: (i64, i64) = file(core, |c| {
        c.query_row(
            "SELECT (SELECT count(*) FROM pin), (SELECT count(*) FROM picture)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    })
    .await;
    assert_eq!(left, (0, 0), "every pin and every unused upload");
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        0,
        "every file no row holds"
    );
}

#[test]
fn the_nights_look_at_a_pictures_folder_takes_the_first_names_after_the_last_one() {
    let dir = std::env::temp_dir().join(format!("homesm-names-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    for n in [
        "cp_e00000001",
        ".cp_b0000001.up",
        "cp_a00000001.small",
        "cp_d00000001",
        "cp_c00000001",
        "other",
    ] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let later = now_ms() + MINUTE;
    let names = |n: &night::Names| -> Vec<String> {
        let mut v: Vec<String> = n
            .temp
            .iter()
            .chain(n.own.iter().map(|(_, p)| p))
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    // By name: ".cp_b…" < "cp_a…" < "cp_c…" < "cp_d…" < "cp_e…" < "other".
    let n = night::old_names(&dir, later, None, 3);
    assert_eq!(
        names(&n),
        [".cp_b0000001.up", "cp_a00000001.small", "cp_c00000001"]
    );
    assert_eq!(n.own[0].0, "cp_a00000001", "a small form by its picture's id");
    assert_eq!(n.next.as_deref(), Some("cp_c00000001"));
    // Then on after it: the rest, fewer than three, so the next round
    // begins from the first ("other" is no picture's and is left).
    let n = night::old_names(&dir, later, Some("cp_c00000001"), 3);
    assert_eq!(names(&n), ["cp_d00000001", "cp_e00000001"]);
    assert_eq!(n.next, None);
    // Exactly as many as it looks at: nothing is after the last.
    let n = night::old_names(&dir, later, Some("cp_a00000001.small"), 4);
    assert_eq!(n.next, None);
    // Only what is older than `before`.
    let n = night::old_names(&dir, now_ms() - MINUTE, None, 10);
    assert!(names(&n).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_night_looks_at_its_share_of_the_pictures_folder_and_goes_on_from_there_the_next_night() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "a file").await;
    let folder = x.h.dir.join("chat").join(HOME).join("pictures");
    std::fs::create_dir_all(&folder).unwrap();
    // Five more files no row holds than one night looks at.
    let n = night::MAX_FILES + 5;
    for i in 1..=n {
        std::fs::write(folder.join(format!("cp_orphan{i:05}")), b"").unwrap();
    }
    let from = || {
        file(core, |c| {
            c.query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [night::PICTURES_FROM],
                |r| r.get::<_, String>(0),
            )
            .ok()
        })
    };
    let left = |f: &std::path::Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(f)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    // The files are older than an upload's 10 minutes at these nights.
    let at = |k: i64| now_ms() + 20 * MINUTE + k;
    night_at(core, at(0), night::steady_ms()).await;
    let last = format!("cp_orphan{:05}", night::MAX_FILES);
    assert_eq!(from().await, Some(last), "it keeps the last name it looked at");
    let expect: Vec<String> = (night::MAX_FILES + 1..=n)
        .map(|i| format!("cp_orphan{i:05}"))
        .collect();
    assert_eq!(left(&folder), expect, "the first 20,000 by name");
    // A file before that name waits for the next round; the next night
    // goes on after the last name and ends the round.
    std::fs::write(folder.join("cp_orphan00000"), b"").unwrap();
    night_at(core, at(1), night::steady_ms()).await;
    assert_eq!(left(&folder), ["cp_orphan00000"]);
    assert_eq!(from().await, None, "the round is over");
    // Round again from the first.
    night_at(core, at(2), night::steady_ms()).await;
    assert!(left(&folder).is_empty());
}

#[tokio::test]
async fn a_homes_messages_are_counted_exactly_across_the_steps_of_the_count() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let now = now_ms();
    // More messages in Family than one step of the count reads, after what
    // it holds, so that the count crosses a step's bound.
    let n = night::COUNT_STEP + 100;
    let f2 = fam.clone();
    let total: i64 = file(core, move |c| {
        let tx = c.unchecked_transaction().unwrap();
        let base = super::held::counted(&tx, &f2).unwrap();
        for i in 1..=n {
            let p = base + i;
            tx.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                params![f2, p, super::ids::message(p), now - DAY + i, text("a").to_string()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        c.query_row("SELECT count(*) FROM message", [], |r| r.get(0))
            .unwrap()
    })
    .await;
    // A limit 50 under what the home holds: exactly 50 go, none more or less.
    let limit = u64::try_from(total - 50).unwrap();
    if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
        c.night.limits = Some((limit, u64::MAX, u64::MAX));
    }
    night_at(core, now, night::steady_ms()).await;
    let left: i64 = file(core, |c| {
        c.query_row("SELECT count(*) FROM message", [], |r| r.get(0))
            .unwrap()
    })
    .await;
    assert_eq!(left, total - 50);
}

#[tokio::test]
async fn past_its_cap_of_the_disk_chat_refuses_new_pictures_first_then_messages_and_tells_once() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let cap = night::cap(&x.h.dir);
    let set = |used: u64| {
        if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
            c.night.used = used;
        }
    };
    // Room for a message, none for a new picture.
    set(cap - 1_000);
    let e = night::room(core, HOME, super::pictures::MAX_FORM, true, now_ms()).unwrap_err();
    assert_eq!(
        (e.status, e.code),
        (StatusCode::INSUFFICIENT_STORAGE, "storage_low")
    );
    say(&x, "u_amy", &fam, "still fits").await;
    // Past the cap a message too.
    set(cap + 1);
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        Some(json!({ "client_id": key(), "parts": text("no room") })),
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::INSUFFICIENT_STORAGE, "storage_low")
    );
    // The home's administrators are told once.
    let told = || async {
        core.db
            .call(|d| {
                d.home
                    .query_row(
                        "SELECT count(*) FROM notification WHERE body LIKE '%Chat is full%'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
    };
    assert_eq!(told().await, 1, "Amy, once for both");
    // The night measures what chat takes: room again, and told again only
    // after that.
    night_at(core, now_ms(), night::steady_ms()).await;
    let d = lock(&core.model).chat.homes[HOME].night.clone();
    assert!(d.used > 0 && d.used < cap && !d.told_full);
    say(&x, "u_amy", &fam, "room again").await;
}

/// The data disk's size, for the cap of all of chat, is read at most once a
/// second: two messages in the same second read it once, one a
/// second later reads it again, and the cap still refuses a message once
/// what chat stored passes it, with the size as it was read.
#[tokio::test]
async fn the_disks_size_is_read_at_most_once_a_second_and_the_cap_still_refuses_at_its_limit() {
    let x = house().await;
    let core = x.core();
    let read = || lock(&core.model).chat.cap;
    // A day ahead: no reading of the house's own messages is that new.
    let t = now_ms() + DAY;
    night::room(core, HOME, 0, false, t).unwrap();
    let first = read().unwrap();
    assert_eq!(first.at, t, "read for the first message");
    night::room(core, HOME, 0, false, t + night::CAP_READ_MS - 1).unwrap();
    assert_eq!(
        read(),
        Some(first),
        "the second message in the same second reads nothing"
    );
    night::room(core, HOME, 0, false, t + night::CAP_READ_MS).unwrap();
    assert_eq!(
        read().map(|c| c.at),
        Some(t + night::CAP_READ_MS),
        "a second later it is read again"
    );
    // At its limit the cap refuses as before, with the size as read.
    let cap = read().unwrap().bytes;
    assert_eq!(cap, night::cap(&x.h.dir));
    let set = |used: u64| {
        if let Some(c) = lock(&core.model).chat.homes.get_mut(HOME) {
            c.night.used = used;
        }
    };
    set(cap);
    night::room(core, HOME, 0, false, t + night::CAP_READ_MS + 10).unwrap();
    set(cap + 1);
    let e = night::room(core, HOME, 0, false, t + night::CAP_READ_MS + 20).unwrap_err();
    assert_eq!(
        (e.status, e.code),
        (StatusCode::INSUFFICIENT_STORAGE, "storage_low")
    );
    assert_eq!(
        read().map(|c| c.at),
        Some(t + night::CAP_READ_MS),
        "still the one reading"
    );
    set(0);
}
