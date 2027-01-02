//! Chat's budget (docs/targets.md, "Chat"), through
//! the API as the program serves it: the statements the writer runs for a
//! message, each named with what it read, and the lookups they go by; a
//! person's counts kept with the open file against the counts of the file
//! after every kind of change; read marks written at the core's minute.

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use homesm_base::time::{DAY, now_ms};
use homesm_rules::MessageKey;
use rusqlite::StatementStatus;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use serde_json::{Value as Json, json};

use super::inbox::{CHATS, COUNT};
use super::live::{Hold, Side};
use super::overview::Counts;
use super::tests_rights::{House, house};
use super::write::{HomeDraft, HomeStored};
use crate::api::tests::{Answer, As, call, session};
use crate::core::{Core, lock};
use crate::db::ChatOpen;

const HERE: Option<&str> = Some("127.0.0.1");

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

/// A fresh key, as a client makes one.
fn key() -> String {
    let r = homesm_base::ids::random(32);
    r.chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

fn text(s: &str) -> Json {
    json!([{ "kind": "text", "text": s }])
}

async fn family(x: &House) -> String {
    let r = ask(x, "u_amy", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json[0]["id"].as_str().unwrap().to_owned()
}

/// Writes a message, which must be stored new.
async fn say(x: &House, who: &str, cv: &str, words: &str) -> Json {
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

// ------------------------------------------------------------------ the writer's statements

/// One statement the writer ran: its text, its steps in SQLite's machine,
/// those of them that walked a table or an index whole, and the bytes the
/// writer's thread read from the disk (or the system's cache) meanwhile.
#[derive(Debug, Clone)]
struct Ran {
    sql: String,
    steps: i64,
    scans: i64,
    read: u64,
}

/// What the calling thread has read so far (`rchar` of
/// `/proc/thread-self/io`), and the bytes this reading itself took.
fn read_so_far() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/thread-self/io").unwrap_or_default();
    let n = s
        .lines()
        .find_map(|l| l.strip_prefix("rchar: "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    (n, u64::try_from(s.len()).unwrap_or(0))
}

/// The statements traced, and those still running.
#[derive(Default)]
struct Log {
    ran: Vec<Ran>,
    running: Vec<(String, i64, i64, u64)>,
}

fn on_trace(log: &Arc<Mutex<Log>>, e: TraceEvent<'_>) {
    match e {
        TraceEvent::Stmt(s, _) => {
            let (at, own) = read_so_far();
            let mut l = log.lock().unwrap();
            l.running.push((
                s.sql().into_owned(),
                i64::from(s.get_status(StatementStatus::VmStep)),
                i64::from(s.get_status(StatementStatus::FullscanStep)),
                at + own,
            ));
        }
        TraceEvent::Profile(s, _) => {
            let (at, _) = read_so_far();
            let sql = s.sql().into_owned();
            let mut l = log.lock().unwrap();
            if let Some(i) = l.running.iter().rposition(|r| r.0 == sql) {
                let (sql, steps, scans, from) = l.running.remove(i);
                l.ran.push(Ran {
                    sql,
                    steps: i64::from(s.get_status(StatementStatus::VmStep)) - steps,
                    scans: i64::from(s.get_status(StatementStatus::FullscanStep)) - scans,
                    read: at.saturating_sub(from),
                });
            }
        }
        _ => {}
    }
}

/// Traces the statements of the home's chat file and of `home.db` on the
/// writer, until [`untrace`].
async fn trace(core: &Arc<Core>) -> (Arc<Mutex<Log>>, Arc<Mutex<Log>>) {
    let (chat, home) = (
        Arc::new(Mutex::new(Log::default())),
        Arc::new(Mutex::new(Log::default())),
    );
    let (c, h) = (chat.clone(), home.clone());
    core.db
        .call(move |d| {
            let codes = TraceEventCodes::SQLITE_TRACE_STMT | TraceEventCodes::SQLITE_TRACE_PROFILE;
            d.home
                .trace_v2(codes, Some(move |e: TraceEvent<'_>| on_trace(&h, e)))
                .map_err(|e| e.to_string())?;
            let f = d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .unwrap();
            f.conn
                .trace_v2(codes, Some(move |e: TraceEvent<'_>| on_trace(&c, e)))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    (chat, home)
}

async fn untrace(core: &Arc<Core>) {
    core.db
        .call(|d| {
            let codes = TraceEventCodes::SQLITE_TRACE_STMT | TraceEventCodes::SQLITE_TRACE_PROFILE;
            d.home
                .trace_v2(codes, None::<fn(TraceEvent<'_>)>)
                .map_err(|e| e.to_string())?;
            if let Some(f) = d.chat("p_home", crate::db::ChatOpen::Existing, now_ms())? {
                f.conn
                    .trace_v2(codes, None::<fn(TraceEvent<'_>)>)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// What a log holds, one statement a line, and the bytes read in all.
fn report(name: &str, l: &Arc<Mutex<Log>>) -> u64 {
    let l = l.lock().unwrap();
    let mut all = 0;
    for r in &l.ran {
        all += r.read;
        let sql: String = r.sql.split_whitespace().collect::<Vec<_>>().join(" ");
        println!(
            "  {name}: read {:>7} B, {:>6} steps, {:>4} scanned: {}",
            r.read,
            r.steps,
            r.scans,
            sql.chars().take(160).collect::<String>()
        );
    }
    println!("  {name}: {} statements, {all} B read", l.ran.len());
    all
}

/// What a log ran that counts a person's unread or mentions from the file.
fn counting(l: &Arc<Mutex<Log>>) -> Vec<String> {
    l.lock()
        .unwrap()
        .ran
        .iter()
        .filter(|r| r.sql.contains("LIMIT 100") || r.sql.contains("count(*)"))
        .map(|r| r.sql.clone())
        .collect()
}

/// A connection of a person that holds their overview and badge, as a
/// phone's does, with both states read.
async fn holds_overview(core: &Arc<Core>, who: &str) -> Arc<Side> {
    let side = core.chat_live.join(who, "p_home", None, false);
    side.with(|st| {
        st.chats = Hold::Asked;
        st.count = Hold::Asked;
    });
    let a = {
        let m = lock(&core.model);
        super::may::Asker::now(core, &m, "p_home", who, None, now_ms()).unwrap()
    };
    for t in [CHATS, COUNT] {
        super::live::overview_state(core, &a, side.clone(), t)
            .await
            .unwrap();
    }
    side.drain();
    side
}

/// The writer's statements for a message of 200 and of 4,000 characters in
/// a conversation of 300 messages, with no event connection and with four
/// people holding their overview and badge: each named, with what it read.
/// Each lookup goes along its index, so the step reads only the
/// pages it writes, which its cache holds; nobody's counts are counted
/// from the file for a new message.
#[tokio::test]
async fn the_writers_statements_for_a_message() {
    let x = house().await;
    lock(&x.core().model).chat.unpaced = true;
    let fam = family(&x).await;
    for i in 0..300 {
        let who = if i % 2 == 0 { "u_amy" } else { "u_mia" };
        say(&x, who, &fam, &format!("{i} {}", "a".repeat(195))).await;
    }
    let mut sides = Vec::new();
    for overview in [false, true] {
        if overview {
            for who in ["u_amy", "u_ted", "u_mia", "u_leo"] {
                sides.push(holds_overview(x.core(), who).await);
            }
        }
        for (n, words) in [(200, "b".repeat(200)), (4000, "c".repeat(4000))] {
            let (chat, home) = trace(x.core()).await;
            say(&x, "u_amy", &fam, &words).await;
            untrace(x.core()).await;
            println!(
                "a message of {n} characters, {}:",
                if overview {
                    "four people holding their overview"
                } else {
                    "no event connection"
                }
            );
            let read = report("chat.db", &chat);
            report("home.db", &home);
            let most = chat
                .lock()
                .unwrap()
                .ran
                .iter()
                .map(|r| r.steps)
                .max()
                .unwrap_or(0);
            // A few pages the cache of 64 KiB did not hold, never the
            // conversation's (300 messages are about 30 pages).
            assert!(read <= 12 * 4096, "{n} characters: {read} B read");
            assert!(most < 1_000, "no statement walks the conversation: {most} steps");
            assert!(counting(&chat).is_empty(), "{:?}", counting(&chat));
            assert!(
                !chat
                    .lock()
                    .unwrap()
                    .ran
                    .iter()
                    .any(|r| r.sql.starts_with("SELECT at FROM message")),
                "the newest time is kept with the counter"
            );
            // The conversation is read once a step, by the step: what the
            // writer tells after it is made from what the step read.
            let reads = |what: &str| {
                chat.lock()
                    .unwrap()
                    .ran
                    .iter()
                    .filter(|r| r.sql.contains(what))
                    .count()
            };
            assert_eq!(
                (
                    reads("FROM conversation WHERE id = ?1"),
                    reads("FROM member WHERE conversation = ?1")
                ),
                (1, 1),
                "the conversation and its members read once"
            );
        }
    }
    for s in sides {
        x.core().chat_live.leave(s.id);
    }
}

/// The plan SQLite makes of a statement of the chat file.
fn plan(c: &rusqlite::Connection, sql: &str) -> String {
    let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let n = st.parameter_count();
    let ps: Vec<String> = (0..n).map(|i| format!("x{i}")).collect();
    st.query_map(rusqlite::params_from_iter(ps.iter()), |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .join("; ")
}

/// The lookups of a message's key, of a change's place and of the home's
/// messages that hold a person's words go along their own index: SQLite
/// walks a conversation's rows along its key instead for any column that
/// a lookup does not hold, so they ask for the place alone.
#[test]
fn the_lookups_of_the_write_path_go_by_their_index() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(crate::db::CHAT_TABLES).unwrap();
    let walks = "SELECT * FROM message WHERE conversation = ?1 AND author_id = ?2 AND key = ?3";
    assert!(
        plan(&c, walks).contains("PRIMARY KEY (conversation=?)"),
        "{}",
        plan(&c, walks)
    );
    for (sql, by) in [
        (
            "SELECT place FROM message WHERE conversation = ?1 AND author_id = ?2 AND key = ?3",
            "COVERING INDEX message_key",
        ),
        (
            "SELECT place FROM message WHERE conversation = ?1 AND author_id IS NULL AND key = ?2",
            "COVERING INDEX message_key",
        ),
        (
            "SELECT place FROM message WHERE conversation = ?1 AND rev = ?2 AND rev > place",
            "COVERING INDEX message_changed",
        ),
        (
            "SELECT place FROM message INDEXED BY message_source
             WHERE conversation = ?1 AND source_place = ?2 AND removed IS NULL LIMIT ?3",
            "INDEX message_source",
        ),
    ] {
        assert!(plan(&c, sql).contains(by), "{sql}: {}", plan(&c, sql));
    }
}

// ------------------------------------------------------------------ counts kept with the open file

/// What a person's counts of a conversation are as kept with the open
/// file, and as the file counts them now: unread and mentions, and the
/// place of the last message they may see.
type Seen = Option<(Counts, Option<i64>)>;

async fn kept_and_counted(core: &Arc<Core>, cv: &str, who: &str) -> (Seen, Seen) {
    let (cv, who) = (cv.to_owned(), who.to_owned());
    core.db
        .call(move |d| {
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            let loaded = super::store::load(&f.conn, &cv)?.unwrap();
            let x = super::header::Read {
                seq: f.held.seq(&f.conn, &cv)?,
                epoch: f.epoch.clone(),
                newest: None,
                pins: Vec::new(),
                marks: f.held.waiting_marks(&cv),
                loaded,
            };
            let kept = f
                .held
                .kept
                .of(&who)
                .and_then(|m| m.get(&cv))
                .map(|c| (c.counts(), c.last()));
            Ok((kept, super::kept::as_counted(&f.conn, &x, &who)))
        })
        .await
        .unwrap()
}

/// The kept counts equal the counted ones, and are kept (or, when the
/// person is out, neither).
async fn same(core: &Arc<Core>, cv: &str, who: &str, after: &str) -> Seen {
    let (kept, counted) = kept_and_counted(core, cv, who).await;
    assert_eq!(kept, counted, "after {after}");
    kept
}

/// A message of the home in a conversation, as the rules' side writes one.
async fn home_says(core: &Arc<Core>, cv: &str, words: &str) -> String {
    let d = HomeDraft {
        key: MessageKey {
            run: format!("op_run_{}", homesm_base::ids::random(6)),
            step: "say".into(),
            pass: 0,
        },
        conversation: cv.into(),
        parts: text(words),
        mention: None,
        reply_to: None,
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: true,
        source: None,
        store_by: now_ms() + 8_000,
        saver: Some("u_amy".into()),
    };
    match super::write::submit_home(core, "p_home", d).await.unwrap() {
        HomeStored::Stored { row, .. } => row.id,
        HomeStored::Nobody => panic!("nobody to write to"),
    }
}

fn mp(cv: &str, m: &Json, rest: &str) -> String {
    format!(
        "/chat/conversations/{cv}/messages/{}{rest}",
        m["id"].as_str().unwrap()
    )
}

/// A person's counts kept with the open file are the counts of the file
/// after every kind of change: messages (others', their own, one
/// that mentions them, the home's), edits that add and drop a mention,
/// removals, "Remove for me" and its taking back, read marks forward to a
/// place before the newest and to the newest, being taken out and added
/// again with earlier messages (a mark that moves back), and the night's
/// taking away.
#[tokio::test]
async fn kept_counts_equal_the_counted_ones_after_every_kind_of_change() {
    let x = house().await;
    let core = x.core();
    lock(&core.model).chat.unpaced = true;
    let cv = {
        let r = ask(
            &x,
            "u_amy",
            "POST",
            "/chat/conversations",
            Some(json!({ "kind": "group", "client_id": key(), "name": "Trip",
                "members": [{ "kind": "person", "id": "u_pat" }] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        r.json["id"].as_str().unwrap().to_owned()
    };
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        Some(json!({ "members": [{ "kind": "home" }] })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let side = holds_overview(core, "u_pat").await;
    assert!(same(core, &cv, "u_pat", "the overview").await.is_some());
    let one = say(&x, "u_amy", &cv, "one").await;
    let counts = same(core, &cv, "u_pat", "a message").await.unwrap().0;
    assert_eq!(counts.unread, 1);
    say(&x, "u_pat", &cv, "her own").await;
    same(core, &cv, "u_pat", "a message of her own").await;
    let mention = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": key(),
            "parts": [{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " look" }] })),
    )
    .await
    .json["message"]
        .clone();
    let c = same(core, &cv, "u_pat", "a mention").await.unwrap().0;
    assert_eq!((c.unread, c.mentions), (2, 1));
    let home_id = home_says(core, &cv, "The washing is done").await;
    same(core, &cv, "u_pat", "a message of the home").await;
    let hp = format!("/chat/conversations/{cv}/messages/{home_id}/hidden");
    assert_eq!(
        ask(&x, "u_pat", "PUT", &hp, None).await.status,
        StatusCode::NO_CONTENT
    );
    let c = same(core, &cv, "u_pat", "Remove for me").await.unwrap();
    assert_eq!(c.0.unread, 2);
    assert_eq!(
        ask(&x, "u_pat", "DELETE", &hp, None).await.status,
        StatusCode::NO_CONTENT
    );
    same(core, &cv, "u_pat", "taking it back").await;
    // Edits: a mention added, then dropped.
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &mp(&cv, &one, ""),
        Some(
            json!({ "parts": [{ "kind": "person", "person": "u_pat" }, { "kind": "text", "text": " one" }],
            "wording": one["wording"] }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let c = same(core, &cv, "u_pat", "an edit that mentions her")
        .await
        .unwrap()
        .0;
    assert_eq!(c.mentions, 2);
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &mp(&cv, &one, ""),
        Some(json!({ "parts": text("one, again"), "wording": r.json["message"]["wording"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    same(core, &cv, "u_pat", "an edit that drops the mention").await;
    // Removals: the mention, then one without.
    assert_eq!(
        ask(&x, "u_amy", "DELETE", &mp(&cv, &mention, ""), None)
            .await
            .status,
        StatusCode::OK
    );
    let c = same(core, &cv, "u_pat", "a removal").await.unwrap().0;
    assert_eq!(c.mentions, 0);
    let more: Vec<Json> = {
        let mut v = Vec::new();
        for i in 0..6 {
            v.push(say(&x, "u_amy", &cv, &format!("more {i}")).await);
        }
        v
    };
    assert_eq!(
        ask(&x, "u_amy", "DELETE", &mp(&cv, &more[1], ""), None)
            .await
            .status,
        StatusCode::OK
    );
    same(core, &cv, "u_pat", "a removal of one unread").await;
    // A read mark forward to a place before the newest, then to the newest.
    let h = ask(&x, "u_pat", "GET", &format!("/chat/conversations/{cv}"), None)
        .await
        .json;
    let rp = format!("/chat/conversations/{cv}/read");
    let mark = |seq: &Json| json!({ "seq": seq, "epoch": h["epoch"] });
    for to in [&more[3]["place"], &more[4]["place"], &h["seq"]] {
        assert_eq!(
            ask(&x, "u_pat", "POST", &rp, Some(mark(to))).await.status,
            StatusCode::NO_CONTENT
        );
        same(core, &cv, "u_pat", "a read mark forward").await;
    }
    let c = same(core, &cv, "u_pat", "the newest read").await.unwrap().0;
    assert_eq!((c.unread, c.mentions), (0, 0));
    // Out, and in again with the earlier messages: her start, and so her
    // mark, moves back.
    say(&x, "u_amy", &cv, "while she is here").await;
    let out = format!("/chat/conversations/{cv}/members?member=u_pat");
    assert!(ask(&x, "u_amy", "DELETE", &out, None).await.status.is_success());
    assert_eq!(same(core, &cv, "u_pat", "being taken out").await, None);
    say(&x, "u_amy", &cv, "while she is out").await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_pat" }], "earlier": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let c = same(core, &cv, "u_pat", "joining again with the earlier messages")
        .await
        .unwrap()
        .0;
    assert!(c.unread > 0);
    // A mark that moves back, as rows brought back would hold it: the next
    // change counts her counts from the file again.
    super::idle::minute(core, now_ms()).await;
    let cv2 = cv.clone();
    core.db
        .call(move |d| {
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            f.conn
                .execute(
                    "UPDATE member SET read = NULL WHERE conversation = ?1 AND kind = 'person' AND id = 'u_pat'",
                    [cv2],
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        &mp(&cv, &more[5], "/reactions"),
        Some(json!({ "emoji": "👍" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    same(core, &cv, "u_pat", "a mark that moved back").await;
    // The night takes the oldest away.
    let upto = more[2]["place"].as_i64().unwrap();
    let cv2 = cv.clone();
    core.db
        .call(move |d| {
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            f.conn
                .execute(
                    "UPDATE message SET at = at - ?3 WHERE conversation = ?1 AND place <= ?2",
                    rusqlite::params![cv2, upto, 400 * DAY],
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    super::night::night(core, "p_home", now_ms(), super::night::steady_ms())
        .await
        .unwrap();
    same(core, &cv, "u_pat", "the night's taking away").await;
    // The badge the connection was last told is the one the counts make.
    let (_, counted) = kept_and_counted(core, &cv, "u_pat").await;
    let badge = core
        .db
        .call(|d| {
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            Ok(f.held.kept.badge("u_pat"))
        })
        .await
        .unwrap();
    let unread = counted.map(|c| c.0).unwrap_or_default();
    assert_eq!(badge.map(|b| b.1), Some(unread.mentions));
    // With no connection that holds them, nothing of her counts is kept.
    core.chat_live.leave(side.id);
    say(&x, "u_amy", &cv, "nobody holds her overview").await;
    assert_eq!(kept_and_counted(core, &cv, "u_pat").await.0, None);
}

/// A message written at a wall panel as someone chosen under "Who is
/// writing?" is theirs in the kept counts as in the file's: neither
/// unread nor a mention for the person chosen, and moved without reading.
#[tokio::test]
async fn kept_counts_leave_out_a_message_written_at_a_wall_panel_as_the_person_chosen() {
    let x = house().await;
    let core = x.core();
    lock(&core.model).chat.unpaced = true;
    let fam = family(&x).await;
    let p = x.put("POST", "/panels", json!({ "name": "Kitchen" })).await;
    let panel = p["id"].as_str().unwrap().to_owned();
    x.put("PUT", &format!("/panels/{panel}/pin"), json!({ "pin": "4711" }))
        .await;
    let side = holds_overview(core, "u_ted").await;
    same(core, &fam, "u_ted", "the overview").await;
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        Some(json!({ "client_id": key(),
            "parts": [{ "kind": "person", "person": "u_ted" }, { "kind": "text", "text": " milk is in" }],
            "via": { "panel": panel, "as": "u_ted" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let c = same(core, &fam, "u_ted", "a message written at a panel as him")
        .await
        .unwrap()
        .0;
    assert_eq!((c.unread, c.mentions), (0, 0));
    say(&x, "u_amy", &fam, "dinner at six").await;
    let c = same(core, &fam, "u_ted", "a message of Amy's own")
        .await
        .unwrap()
        .0;
    assert_eq!(c.unread, 1);
    core.chat_live.leave(side.id);
}

// ------------------------------------------------------------------ read marks at the minute

async fn read_on_disk(core: &Arc<Core>, cv: &str, person: &str) -> Option<i64> {
    let (cv, person) = (cv.to_owned(), person.to_owned());
    core.db
        .call(move |d| {
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            f.conn
                .query_row(
                    "SELECT read FROM member WHERE conversation = ?1 AND kind = 'person' AND id = ?2",
                    [&cv, &person],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

/// A read mark goes to the person's other connections at once, and is
/// written at the core's minute with every mark that waits, in one step;
/// one that waits at an orderly stop is written then.
#[tokio::test]
async fn a_read_mark_goes_out_at_once_and_is_written_at_the_minute_or_at_a_clean_stop() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let m = say(&x, "u_amy", &fam, "one").await;
    let h = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{fam}"), None)
        .await
        .json;
    // Mia's other device holds Family, its state read.
    let other = core.chat_live.join("u_mia", "p_home", None, false);
    other.with(|st| st.open.insert(fam.clone(), 3));
    let rp = format!("/chat/conversations/{fam}/read");
    for who in ["u_mia", "u_ted"] {
        let r = ask(
            &x,
            who,
            "POST",
            &rp,
            Some(json!({ "seq": m["rev"], "epoch": h["epoch"] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    }
    let (frames, _) = other.drain();
    assert!(
        frames
            .iter()
            .any(|f| f.contains(r#""type":"read""#) && f.contains("u_mia")),
        "at once: {frames:?}"
    );
    assert_eq!(
        read_on_disk(core, &fam, "u_mia").await,
        None,
        "waits for the minute"
    );
    // The minute at its time, as the core's tick gives it.
    super::idle::minute(core, now_ms() + 60_000).await;
    assert_eq!(read_on_disk(core, &fam, "u_mia").await, m["rev"].as_i64());
    assert_eq!(read_on_disk(core, &fam, "u_ted").await, m["rev"].as_i64());
    // One more, then an orderly stop.
    let n = say(&x, "u_amy", &fam, "two").await;
    let r = ask(
        &x,
        "u_mia",
        "POST",
        &rp,
        Some(json!({ "seq": n["rev"], "epoch": h["epoch"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(read_on_disk(core, &fam, "u_mia").await, m["rev"].as_i64());
    super::idle::stop(core).await;
    assert_eq!(read_on_disk(core, &fam, "u_mia").await, n["rev"].as_i64());
    core.chat_live.leave(other.id);
}

/// The writer's statements for a message of 4,000 characters in a
/// conversation of such messages. A row that long spills over to
/// a page of its own, and SQLite reads a spilled row whole for each key it
/// compares on the way down the table, so each walk of the table reads
/// several pages: the step walks it once, to store the message; the time
/// of the conversation's newest message is kept with its counter, and the
/// row stored is not read back.
#[tokio::test]
async fn the_writers_statements_for_a_long_message_among_long_messages() {
    let x = house().await;
    lock(&x.core().model).chat.unpaced = true;
    let fam = family(&x).await;
    for i in 0..120 {
        let who = if i % 2 == 0 { "u_amy" } else { "u_mia" };
        say(&x, who, &fam, &format!("{i} {}", "a".repeat(3_995))).await;
    }
    for _ in 0..3 {
        let (chat, _home) = trace(x.core()).await;
        let m = say(&x, "u_amy", &fam, &"c".repeat(4000)).await;
        untrace(x.core()).await;
        println!("a message of 4,000 characters among 120 of them:");
        report("chat.db", &chat);
        let l = chat.lock().unwrap();
        let walks = l
            .ran
            .iter()
            .filter(|r| {
                r.sql.contains("FROM message WHERE conversation = ?1 AND place")
                    || r.sql.starts_with("SELECT at FROM message")
                    || r.sql.starts_with("INSERT INTO message")
            })
            .count();
        assert_eq!(walks, 1, "the table is walked once, to store it");
        assert!(l.ran.iter().all(|r| r.steps < 1_000));
        assert_eq!(m["parts"][0]["text"].as_str().map(str::len), Some(4000));
    }
}

// ------------------------------------------------------------------ statements prepared once

/// A statement as it began: its text, how many runs it had behind it, and
/// how often SQLite had prepared it again.
#[derive(Debug, Clone)]
struct Began {
    sql: String,
    runs: i32,
    again: i32,
}

fn on_begin(log: &Arc<Mutex<Vec<Began>>>, e: TraceEvent<'_>) {
    if let TraceEvent::Stmt(s, _) = e {
        log.lock().unwrap().push(Began {
            sql: s.sql().split_whitespace().collect::<Vec<_>>().join(" "),
            runs: s.get_status(StatementStatus::Run),
            again: s.get_status(StatementStatus::RePrepare),
        });
    }
}

/// Notes each statement of the home's chat file and of `home.db` on the
/// writer as it begins, until [`unbegin`].
async fn begin(core: &Arc<Core>) -> (Arc<Mutex<Vec<Began>>>, Arc<Mutex<Vec<Began>>>) {
    let (chat, home) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let (c, h) = (chat.clone(), home.clone());
    core.db
        .call(move |d| {
            let codes = TraceEventCodes::SQLITE_TRACE_STMT;
            d.home
                .trace_v2(codes, Some(move |e: TraceEvent<'_>| on_begin(&h, e)))
                .map_err(|e| e.to_string())?;
            let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
            f.conn
                .trace_v2(codes, Some(move |e: TraceEvent<'_>| on_begin(&c, e)))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    (chat, home)
}

async fn unbegin(core: &Arc<Core>) {
    core.db
        .call(|d| {
            let codes = TraceEventCodes::SQLITE_TRACE_STMT;
            d.home
                .trace_v2(codes, None::<fn(TraceEvent<'_>)>)
                .map_err(|e| e.to_string())?;
            if let Some(f) = d.chat("p_home", ChatOpen::Existing, now_ms())? {
                f.conn
                    .trace_v2(codes, None::<fn(TraceEvent<'_>)>)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// The statements of a log that were prepared for this use (no run behind
/// them) or prepared again since an earlier use, each once, with the uses.
/// A transaction's own words are left out: rusqlite's transactions prepare
/// `BEGIN` and `COMMIT` each time, which SQLite does without planning
/// anything.
fn prepared_anew(l: &Arc<Mutex<Vec<Began>>>) -> Vec<String> {
    let l = l.lock().unwrap();
    let mut out: Vec<String> = Vec::new();
    let mut first: std::collections::BTreeMap<&str, i32> = std::collections::BTreeMap::new();
    for b in l.iter() {
        if ["BEGIN", "COMMIT", "ROLLBACK"]
            .iter()
            .any(|w| b.sql.starts_with(w))
        {
            continue;
        }
        let again = *first.entry(&b.sql).or_insert(b.again) != b.again;
        if (b.runs == 0 || again) && !out.contains(&b.sql) {
            out.push(b.sql.clone());
        }
    }
    out
}

/// Each statement of a log once, with how often it began.
fn statements(name: &str, l: &Arc<Mutex<Vec<Began>>>) -> usize {
    let l = l.lock().unwrap();
    let mut seen: Vec<(String, usize, i32, i32)> = Vec::new();
    for b in l.iter() {
        match seen.iter_mut().find(|s| s.0 == b.sql) {
            Some(s) => {
                s.1 += 1;
                s.3 = b.again;
            }
            None => seen.push((b.sql.clone(), 1, b.runs, b.again)),
        }
    }
    for (sql, n, runs, again) in &seen {
        println!(
            "  {name}: {n:>2} uses, {runs:>4} runs before, prepared again {again:>3}: {}",
            sql.chars().take(140).collect::<String>()
        );
    }
    seen.len()
}

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// A page of a person's that holds Family, the overview and the badge, with
/// their states read.
async fn page(x: &House, who: &str, fam: &str) -> Ws {
    use futures_util::SinkExt;
    let s = session(x.core(), who);
    let mut ws = crate::api::tests::events(x.core(), &s).await;
    let topics = [format!("chat:{fam}"), CHATS.to_owned(), COUNT.to_owned()];
    let sub = json!({ "op": "sub", "topics": topics });
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        sub.to_string().into(),
    ))
    .await
    .unwrap();
    let mut want: Vec<String> = topics.to_vec();
    while !want.is_empty() {
        let v = crate::api::tests::next_json(&mut ws).await;
        assert_ne!(v["type"], json!("error"), "{v}");
        if v["type"] == json!("state")
            && let Some(i) = want.iter().position(|t| v["topic"] == json!(t))
        {
            want.remove(i);
        }
    }
    ws
}

/// Frames on a page until the change of Family that a message took.
async fn told(ws: &mut Ws, fam: &str, seq: &Json) {
    let topic = format!("chat:{fam}");
    for _ in 0..50 {
        let v = crate::api::tests::next_json(ws).await;
        if v["type"] == json!("changed") && v["topic"] == json!(topic) && v["data"]["seq"] == *seq {
            return;
        }
    }
    panic!("the message's change did not reach the page");
}

/// The statements the writer runs for a message, its read mark and a plain
/// change of the home (a person's colour, as the bench's floor), with four
/// pages holding Family, the overview and the badge, are prepared once and
/// kept: from the second time on each comes from its connection's cache
/// with runs behind it, and SQLite never prepares one again.
/// The cache of each connection holds every statement of the round
/// (`db::CHAT_STATEMENTS`, `db::HOME_STATEMENTS`).
#[tokio::test]
async fn the_statements_of_a_message_and_of_a_change_are_prepared_once() {
    let x = house().await;
    lock(&x.core().model).chat.unpaced = true;
    let fam = family(&x).await;
    let h = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    let epoch = h.json["epoch"].clone();
    // Amy and Mia, Family's two who may talk with everyone in it, with a
    // page and a phone each that hold it.
    let who = ["u_amy", "u_mia"];
    let mut pages = Vec::new();
    for w in [who, who].concat() {
        pages.push(page(&x, w, &fam).await);
    }
    // One session each, as a page keeps it: its token's use is written
    // once in ten minutes, not with every request.
    let signed: Vec<String> = who.iter().map(|w| session(x.core(), w)).collect();
    let round = |n: usize| {
        let (x, fam, epoch, signed) = (&x, fam.clone(), epoch.clone(), &signed);
        async move {
            let (by, reader) = (&signed[n % 2], &signed[(n + 1) % 2]);
            let path = format!("/chat/conversations/{fam}/messages");
            let body = json!({ "client_id": key(), "parts": text(&"b".repeat(200)) });
            let r = call(x.core(), As::Cookie(by), HERE, "POST", &path, Some(body), &[]).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            let seq = r.json["message"]["rev"].clone();
            let path = format!("/chat/conversations/{fam}/read");
            let mark = json!({ "seq": seq, "epoch": epoch });
            let r = call(x.core(), As::Cookie(reader), HERE, "POST", &path, Some(mark), &[]).await;
            assert!(r.status.is_success(), "{} {}", r.status, r.json);
            let colour = json!({ "colour": if n.is_multiple_of(2) { "teal" } else { "amber" } });
            let r = call(
                x.core(),
                As::Cookie(&signed[0]),
                HERE,
                "PATCH",
                "/people/u_amy",
                Some(colour),
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            seq
        }
    };
    // Twice before, so that every statement of a round ran once.
    for n in 0..2 {
        let seq = round(n).await;
        for p in &mut pages {
            told(p, &fam, &seq).await;
        }
    }
    let (chat, home) = begin(x.core()).await;
    for n in 2..5 {
        let seq = round(n).await;
        for p in &mut pages {
            told(p, &fam, &seq).await;
        }
    }
    unbegin(x.core()).await;
    println!("three rounds of a message, its read mark and a person's colour:");
    let (c, h) = (statements("chat.db", &chat), statements("home.db", &home));
    println!("  {c} statements of the chat file, {h} of home.db");
    assert_eq!(prepared_anew(&chat), Vec::<String>::new(), "the chat file's");
    assert_eq!(prepared_anew(&home), Vec::<String>::new(), "home.db's");
}

/// What SQLite holds for a connection, in bytes (`sqlite3_db_status`): its
/// prepared statements, its cache of pages and its schema; and how many
/// statements it has prepared now.
#[allow(unsafe_code)]
fn held_by(c: &rusqlite::Connection) -> (i32, i32, i32, usize) {
    let status = |op: i32| {
        let (mut now, mut most) = (0, 0);
        // SAFETY: `c` is open and used by nothing else meanwhile (the
        // writer's thread runs this call); SQLite writes the two counts and
        // keeps neither pointer.
        let rc = unsafe { rusqlite::ffi::sqlite3_db_status(c.handle(), op, &mut now, &mut most, 0) };
        assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
        now
    };
    let mut n = 0;
    // SAFETY: as above; sqlite3_next_stmt only walks the connection's own
    // list of statements, none of which is finalized meanwhile.
    let mut s = unsafe { rusqlite::ffi::sqlite3_next_stmt(c.handle(), std::ptr::null_mut()) };
    while !s.is_null() {
        n += 1;
        s = unsafe { rusqlite::ffi::sqlite3_next_stmt(c.handle(), s) };
    }
    (
        status(rusqlite::ffi::SQLITE_DBSTATUS_STMT_USED),
        status(rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED),
        status(rusqlite::ffi::SQLITE_DBSTATUS_SCHEMA_USED),
        n,
    )
}

/// The chat file's writing connection at three sizes of its cache of
/// prepared statements (`db::CHAT_STATEMENTS`): what SQLite holds for it
/// (its statements, its pages and its schema), and how many statements
/// each round prepares anew or SQLite prepares again, in the home of the
/// bench's `idle` and `load` made smaller: Family and 9 conversations with
/// a message each, every person's overview read, then rounds of a message
/// to Family held by 4 pages, its read mark and one person's overview read
/// (as a phone opened), the last 6 rounds traced. A measurement, not a
/// check: run it with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement"]
async fn the_chat_files_connection_at_three_statement_caches() {
    println!("cache | statements held | their bytes | pages | schema | all three | prepared anew a round");
    for size in [8, 12, 16] {
        let x = house().await;
        lock(&x.core().model).chat.unpaced = true;
        let fam = family(&x).await;
        x.core()
            .db
            .call(move |d| {
                let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
                f.conn.set_prepared_statement_cache_capacity(size);
                Ok(())
            })
            .await
            .unwrap();
        let readers = ["u_amy", "u_mia", "u_ted", "u_leo", "u_gran", "u_pat"];
        let signed: Vec<String> = readers.iter().map(|w| session(x.core(), w)).collect();
        for i in 0..9 {
            let others = ["u_mia", "u_gran", "u_pat"];
            let members: Vec<Json> = others
                .iter()
                .map(|p| json!({ "kind": "person", "id": p }))
                .collect();
            let r = call(
                x.core(),
                As::Cookie(&signed[0]),
                HERE,
                "POST",
                "/chat/conversations",
                Some(json!({ "kind": "group", "client_id": key(), "name": format!("Group {i}"), "members": members })),
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            let cv = r.json["id"].as_str().unwrap().to_owned();
            let path = format!("/chat/conversations/{cv}/messages");
            let body = json!({ "client_id": key(), "parts": text("hello") });
            let r = call(
                x.core(),
                As::Cookie(&signed[0]),
                HERE,
                "POST",
                &path,
                Some(body),
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        }
        for s in &signed {
            let r = call(
                x.core(),
                As::Cookie(s),
                HERE,
                "GET",
                "/chat/conversations",
                None,
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        }
        let h = call(
            x.core(),
            As::Cookie(&signed[0]),
            HERE,
            "GET",
            &format!("/chat/conversations/{fam}"),
            None,
            &[],
        )
        .await;
        let epoch = h.json["epoch"].clone();
        let mut pages = Vec::new();
        for w in ["u_amy", "u_mia", "u_amy", "u_mia"] {
            pages.push(page(&x, w, &fam).await);
        }
        let mut traced = None;
        let rounds = 10;
        for n in 0..rounds {
            if n == rounds - 6 {
                traced = Some(begin(x.core()).await);
            }
            let (by, reader) = (&signed[n % 2], &signed[(n + 1) % 2]);
            let path = format!("/chat/conversations/{fam}/messages");
            let body = json!({ "client_id": key(), "parts": text(&"b".repeat(200)) });
            let r = call(x.core(), As::Cookie(by), HERE, "POST", &path, Some(body), &[]).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            let seq = r.json["message"]["rev"].clone();
            for p in &mut pages {
                told(p, &fam, &seq).await;
            }
            let path = format!("/chat/conversations/{fam}/read");
            let mark = json!({ "seq": seq, "epoch": epoch });
            let r = call(x.core(), As::Cookie(reader), HERE, "POST", &path, Some(mark), &[]).await;
            assert!(r.status.is_success(), "{} {}", r.status, r.json);
            let opened = &signed[2 + n % 4];
            let r = call(
                x.core(),
                As::Cookie(opened),
                HERE,
                "GET",
                "/chat/conversations",
                None,
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        }
        unbegin(x.core()).await;
        let (chat, _) = traced.unwrap();
        // Prepared for this use (no run behind it), or prepared again by
        // SQLite since its last use.
        let mut last: std::collections::BTreeMap<String, i32> = std::collections::BTreeMap::new();
        let anew: Vec<String> = chat
            .lock()
            .unwrap()
            .iter()
            .filter(|b| {
                let again = last.insert(b.sql.clone(), b.again).is_some_and(|a| a != b.again);
                !["BEGIN", "COMMIT", "ROLLBACK"]
                    .iter()
                    .any(|w| b.sql.starts_with(w))
                    && (b.runs == 0 || again)
            })
            .map(|b| b.sql.chars().take(100).collect())
            .collect();
        let mut kinds = anew.clone();
        kinds.sort();
        kinds.dedup();
        for k in &kinds {
            let n = anew.iter().filter(|a| *a == k).count();
            println!("      {size}: prepared anew {n} times in 6 rounds: {k}");
        }
        let anew = anew.len();
        let (stmts, pages_b, schema, held) = x
            .core()
            .db
            .call(|d| {
                let f = d.chat("p_home", ChatOpen::Existing, now_ms())?.unwrap();
                Ok(held_by(&f.conn))
            })
            .await
            .unwrap();
        println!(
            "{size:>5} | {held:>15} | {stmts:>11} | {pages_b:>5} | {schema:>6} | {:>9} | {:.1}",
            stmts + pages_b + schema,
            anew as f64 / 6.0
        );
    }
}
