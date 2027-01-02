//! Saving, backups, restoring, moving and removing a person, through the
//! program as it serves them (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Saving", "Erasing", "Keeping"; "Moving a home"; "Moving in and moving
//! out"): a conversation and
//! all of one's own saved as a ZIP made as it streams, one at a time, while
//! chat is off too, with no camera named and no still the reader may not
//! see; a backup that holds each home's chat file and pictures but no
//! file being written and never a flat's; a restore that leaves a chat file
//! there is as it is and brings one back only where there is none, with a
//! new epoch, so that a page holding the old numbers loads again; a home
//! not moved away while it keeps chat, and a flat's chat gone with its
//! move-out; a person removed whose messages stay under their name or go.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, now_ms};
use homesm_rules::MessageKey;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::tests_night::{family, file, say, text};
use super::tests_pictures::{get, kept, with_picture};
use super::tests_rights::{House, house};
use super::write::{self, HomeDraft, HomeStored};
use super::zip::tests::{Read as Entry, unzip};
use crate::api::tests::{Answer, As, call, person, session};
use crate::core::{Config, Core, lock};
use crate::model::Rights;

const HERE: Option<&str> = Some("127.0.0.1");
const HOME: &str = "p_home";

async fn ask_at(core: &Arc<Core>, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(core, who);
    call(core, As::Cookie(&s), HERE, method, path, body, &[]).await
}

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    ask_at(x.core(), who, method, path, body).await
}

/// A core of its own on a data folder that exists, as a restart opens it.
async fn open(dir: &Path) -> Arc<Core> {
    Core::open(Config {
        data_dir: dir.to_owned(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap()
}

/// A folder of its own, gone with the test.
struct Temp(PathBuf);

impl Temp {
    fn new(what: &str) -> Temp {
        let p = std::env::temp_dir().join(format!("homesm-{what}-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A message of the home that holds a person's words, as the rules' side
/// writes it: its place.
async fn home_message(core: &Arc<Core>, words: &str, source: Option<(&str, &str)>) -> i64 {
    let d = HomeDraft {
        key: MessageKey {
            run: format!("op_run_{}", homesm_base::ids::random(6)),
            step: "say".into(),
            pass: 0,
        },
        conversation: "home".into(),
        parts: text(words),
        mention: None,
        reply_to: None,
        still: None,
        buttons: Vec::new(),
        wait_until: None,
        quiet: true,
        source: source.map(|(p, m)| (p.to_owned(), m.to_owned())),
        store_by: now_ms() + 8_000,
        saver: Some("u_amy".into()),
    };
    match write::submit_home(core, HOME, d).await.unwrap() {
        HomeStored::Stored { row, .. } => row.place,
        HomeStored::Nobody => panic!("nobody to write to"),
    }
}

/// A saved file's entries, read as a program reads them.
fn saved(r: &super::tests_pictures::Raw) -> Vec<Entry> {
    assert_eq!(r.status, StatusCode::OK, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.header("content-type"), "application/zip");
    assert!(
        r.header("content-disposition")
            .starts_with("attachment; filename=\"homesm-chat-")
    );
    assert_eq!(r.header("cache-control"), "private, no-store");
    unzip(&r.body)
}

fn entry<'a>(all: &'a [Entry], name: &str) -> &'a Entry {
    all.iter().find(|e| e.name == name).unwrap_or_else(|| {
        panic!(
            "{name} among {:?}",
            all.iter().map(|e| &e.name).collect::<Vec<_>>()
        )
    })
}

/// A camera's still in a message of the home, of a camera nobody may see:
/// its picture's id.
async fn hidden_still(core: &Arc<Core>, fam: &str) -> String {
    let place = home_message(core, "Someone at the door.", None).await;
    let cp = "cp_stillsecret".to_owned();
    let (f, c2) = (fam.to_owned(), cp.clone());
    file(core, move |c| {
        let a = json!({ "kind": "picture", "from": "camera", "camera": { "device": "d_secretcam", "part": "main" }, "id": c2, "width": 4, "height": 4 });
        c.execute(
            "UPDATE message SET attachment = ?3 WHERE conversation = ?1 AND place = ?2",
            params![f, place, a.to_string()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO picture (id, kind, type, at, bytes, camera, conversation, place)
             VALUES (?1, 'camera', 'jpeg', ?2, 5, ?3, ?4, ?5)",
            params![
                c2,
                now_ms(),
                json!({ "device": "d_secretcam", "part": "main" }).to_string(),
                f,
                place
            ],
        )
        .unwrap();
    })
    .await;
    let dir = super::pictures::folder(&core.cfg.data_dir, HOME).unwrap();
    std::fs::write(dir.join(&cp), b"still").unwrap();
    cp
}

#[tokio::test]
async fn a_conversation_is_saved_as_a_zip_of_its_messages_as_json_and_text_with_its_pictures() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let first = say(&x, "u_amy", &fam, "Buy milk\nand eggs").await;
    let cp = kept(core, "u_mia").await;
    let r = with_picture(core, "u_mia", &fam, &cp).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let reply = ask(
        &x,
        "u_mia",
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        Some(json!({ "client_id": "a".repeat(32), "parts": text("On it"), "reply_to": first["id"] })),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
    let still = hidden_still(core, &fam).await;
    let picture = std::fs::read(super::pictures::file(
        &super::pictures::folder(&core.cfg.data_dir, HOME).unwrap(),
        &cp,
        false,
    ))
    .unwrap();

    let r = get(core, "u_amy", &format!("/chat/conversations/{fam}/export")).await;
    let all = saved(&r);
    let names: Vec<&str> = all.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Family/messages.json",
            "Family/messages.txt",
            &format!("Family/pictures/{cp}.webp")
        ]
    );
    // The data: ChatMessages with every message from the asker's start.
    let j: Json = serde_json::from_slice(&entry(&all, "Family/messages.json").bytes).unwrap();
    assert_eq!(j["conversation"]["id"], json!(fam));
    assert_eq!(j["more"], json!(false));
    assert!(j["epoch"].as_str().is_some_and(|e| e.len() == 16), "{j}");
    let msgs = j["messages"].as_array().unwrap();
    assert!(
        msgs.iter()
            .any(|m| m["id"] == first["id"] && m["parts"][0]["alt"] == "Buy milk\nand eggs")
    );
    assert!(
        msgs.iter()
            .any(|m| m["reply_to"] == first["id"] && m["reply"]["line"] == "Buy milk")
    );
    assert!(msgs.iter().any(|m| m["attachment"]["id"] == json!(cp)));
    let s = msgs.iter().find(|m| m["attachment"]["from"] == "camera").unwrap();
    assert_eq!(
        s["attachment"],
        json!({ "kind": "picture", "from": "camera", "hidden": true })
    );
    // The places in order.
    let places: Vec<i64> = msgs.iter().map(|m| m["place"].as_i64().unwrap()).collect();
    assert!(places.windows(2).all(|w| w[0] < w[1]), "{places:?}");
    // The text, to read.
    let t = String::from_utf8(entry(&all, "Family/messages.txt").bytes.clone()).unwrap();
    assert!(t.starts_with("Family\n\n"), "{t}");
    // text-spaces: meant
    assert!(t.contains(" amy: Buy milk\n    and eggs\n"), "{t}");
    assert!(t.contains(&format!(" mia: [pictures/{cp}.webp]\n")), "{t}");
    assert!(t.contains(" mia (↩ amy: Buy milk): On it\n"), "{t}");
    assert!(
        t.contains(" Home: Someone at the door. [a picture from a camera you cannot see]\n"),
        "{t}"
    );
    // The picture byte for byte; the still the reader may not see is not in
    // it, and no camera is named anywhere.
    assert_eq!(entry(&all, &format!("Family/pictures/{cp}.webp")).bytes, picture);
    assert!(!all.iter().any(|e| e.name.contains(&still)));
    let whole = String::from_utf8_lossy(&r.body);
    assert!(!whole.contains("d_secretcam"), "no camera is named");

    // Not a member, or no such conversation: not_member.
    for (who, cv) in [("u_amy", "cv_nothere"), ("u_carl", fam.as_str())] {
        let r = get(core, who, &format!("/chat/conversations/{cv}/export")).await;
        assert_eq!(
            (r.status, r.json()["error"]["code"].clone()),
            (StatusCode::NOT_FOUND, json!("not_member")),
            "{who}"
        );
    }
    // A tool's token is refused.
    let t = crate::api::tests::token(core, "u_amy", "tool", Rights::administrator());
    let r = call(
        core,
        As::Bearer(&t),
        HERE,
        "GET",
        &format!("/chat/conversations/{fam}/export"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn all_of_ones_own_are_one_file_made_one_at_a_time_and_while_chat_is_off() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "In Family").await;
    let d = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": "b".repeat(32), "members": [{ "kind": "person", "id": "u_ted" }] })),
    )
    .await;
    assert_eq!(d.status, StatusCode::CREATED, "{}", d.json);
    let direct = d.json["id"].as_str().unwrap().to_owned();
    say(&x, "u_ted", &direct, "Just us").await;
    let all = saved(&get(core, "u_amy", "/chat/export").await);
    let names: Vec<&str> = all.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Family/messages.json",
            "Family/messages.txt",
            "ted/messages.json",
            "ted/messages.txt"
        ]
    );
    let t = String::from_utf8(entry(&all, "ted/messages.txt").bytes.clone()).unwrap();
    assert!(t.contains(" ted: Just us\n"), "{t}");
    // Someone else's saving has only theirs.
    let theirs = saved(&get(core, "u_gina", "/chat/export").await);
    assert!(!theirs.iter().any(|e| e.name.starts_with("ted/")));

    // One at a time in the installation.
    let one = core.chat_readers.save().unwrap();
    let r = get(core, "u_amy", "/chat/export").await;
    let e = r.json();
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        (
            e["error"]["code"].clone(),
            e["error"]["limit"].clone(),
            e["error"]["retry_after_s"].clone()
        ),
        (
            json!("limit_reached"),
            json!("chat_export"),
            json!(super::save::RETRY_S)
        )
    );
    drop(one);
    // A page that stops taking the file frees it at once.
    let s = session(core, "u_amy");
    let app = axum::Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(core.clone());
    let req = axum::http::Request::builder()
        .uri("/api/v1/chat/export")
        .header("x-requested-with", "test")
        .header("cookie", format!("{}={s}", crate::api::COOKIE))
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            50_000,
        ))))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    drop(resp);
    let mut free = false;
    for _ in 0..200 {
        if core.chat_readers.save().is_ok() {
            free = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(free, "the saving a page let go ends");

    // While chat is off: saved too, and no chat file is left open.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let off = saved(&get(core, "u_amy", "/chat/export").await);
    assert_eq!(off.len(), 4);
    let r = get(core, "u_amy", &format!("/chat/conversations/{direct}/export")).await;
    assert_eq!(saved(&r).len(), 2);
    assert_eq!(core.db.chat_files_open(), 0, "off costs no open file");
}

#[tokio::test]
async fn a_home_without_chat_saves_an_empty_file() {
    let h = crate::api::tests::home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let r = get(&h.core, &amy, "/chat/export").await;
    assert!(saved(&r).is_empty());
    assert_eq!(r.body.len(), 22, "the end of a ZIP file alone");
    assert!(!h.dir.join("chat").exists(), "no chat file made");
}

#[tokio::test]
async fn nothing_is_saved_at_a_wall_panel() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Not to be taken from the wall").await;
    for path in [
        format!("/chat/conversations/{fam}/export"),
        "/chat/export".to_owned(),
    ] {
        // A known panel, or a page in panel mode the hub knows as none.
        for q in ["?panel=pn_kitchen", "?panel="] {
            let r = get(core, "u_amy", &format!("{path}{q}")).await;
            assert_eq!(
                (r.status, r.json()["error"]["code"].clone()),
                (StatusCode::FORBIDDEN, json!("forbidden")),
                "{path}{q}"
            );
            assert!(r.header("content-disposition").is_empty(), "{path}{q}");
        }
        let r = get(core, "u_amy", &path).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        assert!(!saved(&r).is_empty(), "{path}");
    }
}

/// The manifest of a backup.
fn manifest(dir: &Path, id: &str) -> Json {
    let tar = crate::backup::backups_dir(dir).join(format!("{id}.tar"));
    let out = dir.join(format!("manifest-{id}.json"));
    assert!(crate::backup::extract_one(&tar, "manifest.json", &out).unwrap());
    serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap()
}

fn listed(m: &Json) -> Vec<String> {
    m["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_owned())
        .filter(|p| p.starts_with("chat/"))
        .collect()
}

#[tokio::test]
async fn a_households_backup_holds_its_chat_and_pictures_but_no_file_being_written() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Kept in the backup").await;
    let cp = kept(core, "u_amy").await;
    assert_eq!(
        with_picture(core, "u_amy", &fam, &cp).await.status,
        StatusCode::CREATED
    );
    let pics = super::pictures::folder(&core.cfg.data_dir, HOME).unwrap();
    std::fs::write(pics.join(".cp_half.up"), b"half").unwrap();
    let id = crate::backup::make(core).await.unwrap();
    let m = manifest(&x.h.dir, &id);
    let mut got = listed(&m);
    got.sort();
    assert_eq!(
        got,
        [
            "chat/p_home/chat.db".to_owned(),
            format!("chat/p_home/pictures/{cp}"),
            format!("chat/p_home/pictures/{cp}.small"),
        ]
    );
    // The file is a consistent copy that SQLite made, with the messages.
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));
    let copy = x.h.dir.join("copy.db");
    assert!(crate::backup::extract_one(&tar, "chat/p_home/chat.db", &copy).unwrap());
    let c = rusqlite::Connection::open(&copy).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM message WHERE parts LIKE '%Kept in the backup%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    // Its size counts in the backup.
    let listed_bytes: u64 = m["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["path"].as_str().unwrap().starts_with("chat/"))
        .map(|f| f["bytes"].as_u64().unwrap())
        .sum();
    let r = ask(&x, "u_amy", "GET", "/system/backups", None).await;
    let bytes = r.json[0]["bytes"].as_u64().unwrap();
    assert!(listed_bytes > 0 && bytes > listed_bytes, "{bytes} {listed_bytes}");
    // Nothing of the making is left beside the backups.
    let left: Vec<String> = std::fs::read_dir(crate::backup::backups_dir(&x.h.dir))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".work-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A file that is closed is copied by a reader of its own, as whole.
    core.db
        .call(|d| {
            d.chat_close(HOME);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(core.db.chat_files_open(), 0);
    let id = crate::backup::make(core).await.unwrap();
    assert_eq!(core.db.chat_files_open(), 0, "a backup opens no chat file");
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));
    let copy = x.h.dir.join("copy-closed.db");
    assert!(crate::backup::extract_one(&tar, "chat/p_home/chat.db", &copy).unwrap());
    let c = rusqlite::Connection::open(&copy).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM message WHERE parts LIKE '%Kept in the backup%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn a_restore_on_a_new_machine_brings_chat_back_with_a_new_epoch_and_pages_load_again() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let before = say(&x, "u_amy", &fam, "Before the backup").await;
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let old = page.json["epoch"].as_str().unwrap().to_owned();
    let id = crate::backup::make(core).await.unwrap();
    let after = say(&x, "u_amy", &fam, "After the backup").await;
    let _ = after["rev"].as_i64().unwrap();
    let seq = before["rev"].as_i64().unwrap();
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));

    // A new machine: nothing of chat there.
    let new = Temp::new("restored");
    crate::backup::stage(&new.0, &tar).unwrap();
    assert!(crate::backup::apply_pending(&new.0).unwrap());
    let folder = crate::db::chat_dir(&new.0, HOME).unwrap();
    assert!(folder.join(crate::db::CHAT_RESTORED).is_file(), "marked restored");
    let c2 = open(&new.0).await;
    // A page that held the old file's numbers is answered reset, with the
    // new epoch and the messages as the backup has them.
    let r = ask_at(
        &c2,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages?since={seq}&epoch={old}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["reset"], json!(true), "{}", r.json);
    let new_epoch = r.json["epoch"].as_str().unwrap().to_owned();
    assert_ne!(new_epoch, old);
    let ids: Vec<&Json> = r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert!(
        ids.contains(&&before["id"]) && !ids.contains(&&after["id"]),
        "{ids:?}"
    );
    assert!(
        !folder.join(crate::db::CHAT_RESTORED).exists(),
        "the marker goes once"
    );
    // The same epoch again is no reset.
    let r = ask_at(
        &c2,
        "u_amy",
        "GET",
        &format!(
            "/chat/conversations/{fam}/messages?since={}&epoch={new_epoch}",
            r.json["upto"].as_i64().unwrap()
        ),
        None,
    )
    .await;
    assert_eq!(r.json.get("reset"), None, "{}", r.json);
    // The phone's messages that waited: one the restored file does not have
    // is stored anew, one it has is answered as stored, nothing twice.
    let send = |m: &Json, words: &str| json!({ "client_id": m["client_id"], "parts": text(words) });
    assert!(after["client_id"].is_string(), "{after}");
    let path = format!("/chat/conversations/{fam}/messages");
    let r = ask_at(
        &c2,
        "u_amy",
        "POST",
        &path,
        Some(send(&after, "After the backup")),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = ask_at(
        &c2,
        "u_amy",
        "POST",
        &path,
        Some(send(&before, "Before the backup")),
    )
    .await;
    assert_eq!(
        (r.status, r.json["message"]["id"].clone()),
        (StatusCode::OK, before["id"].clone()),
        "{}",
        r.json
    );
    // Its settings came with the home's: chat is on.
    assert_eq!(
        ask_at(&c2, "u_amy", "GET", "/chat", None).await.json["epoch"],
        json!(new_epoch)
    );
}

#[tokio::test]
async fn a_restore_leaves_a_chat_file_there_is_as_it_is() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before the backup").await;
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let epoch = page.json["epoch"].as_str().unwrap().to_owned();
    let id = crate::backup::make(core).await.unwrap();
    let after = say(&x, "u_amy", &fam, "After the backup").await;
    // The file as it is now, closed and so whole on the disk.
    core.db
        .call(|d| {
            d.chat_close(HOME);
            Ok(())
        })
        .await
        .unwrap();
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));
    let there = Temp::new("kept");
    let here = crate::db::chat_dir(&there.0, HOME).unwrap();
    std::fs::create_dir_all(here.join("pictures")).unwrap();
    let now = std::fs::read(crate::db::chat_path(&x.h.dir, HOME).unwrap()).unwrap();
    std::fs::write(here.join("chat.db"), &now).unwrap();
    crate::backup::stage(&there.0, &tar).unwrap();
    assert!(crate::backup::apply_pending(&there.0).unwrap());
    assert_eq!(std::fs::read(here.join("chat.db")).unwrap(), now, "as it is");
    assert!(!here.join(crate::db::CHAT_RESTORED).exists());
    let c3 = open(&there.0).await;
    let r = ask_at(
        &c3,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    assert_eq!(r.json["epoch"], json!(epoch), "the same file, the same epoch");
    assert!(
        r.json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == after["id"]),
        "what was written since stays"
    );
}

/// The data folder as it is now, closed and copied into a folder of its
/// own (`home.db` as SQLite copies it, the home's chat file), with the
/// backup `id` restored whole over it: a core opened on it, as the restart
/// after the restore opens it.
async fn restored_whole_over(x: &House, id: &str, there: &Temp) -> Arc<Core> {
    let dir = there.0.clone();
    x.core()
        .db
        .call(move |d| {
            d.chat_close(HOME);
            let to = dir.join("home.db").to_string_lossy().replace('\'', "''");
            d.home
                .execute_batch(&format!("VACUUM INTO '{to}'"))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let here = crate::db::chat_dir(&there.0, HOME).unwrap();
    std::fs::create_dir_all(here.join("pictures")).unwrap();
    std::fs::copy(
        crate::db::chat_path(&x.h.dir, HOME).unwrap(),
        here.join("chat.db"),
    )
    .unwrap();
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));
    crate::backup::stage(&there.0, &tar).unwrap();
    assert!(crate::backup::apply_pending(&there.0).unwrap());
    open(&there.0).await
}

/// The texts of Family's newest page, as `who` reads them.
async fn texts(core: &Arc<Core>, fam: &str) -> Vec<String> {
    let r = ask_at(
        core,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["parts"][0]["text"].as_str().map(str::to_owned))
        .collect()
}

/// A home's chat settings go with its chat files: a whole restore that
/// keeps the chat file there keeps the home's chat settings with it, so
/// that an erase taken back since the backup stays taken back.
#[tokio::test]
async fn a_whole_restore_brings_no_erase_back_over_the_chat_file_it_keeps() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before the backup").await;
    // An erase asked for, in the backup; taken back since, and the members
    // told so.
    x.put("POST", "/chat/erase", json!({})).await;
    let id = crate::backup::make(core).await.unwrap();
    x.put("DELETE", "/chat/erase", json!({})).await;
    say(&x, "u_amy", &fam, "After the backup").await;
    let there = Temp::new("whole-erase");
    let c2 = restored_whole_over(&x, &id, &there).await;
    // The erase's day passes: nothing is erased.
    super::night::run_due(&c2, HOME, now_ms() + 8 * DAY, super::night::steady_ms())
        .await
        .unwrap();
    assert!(
        crate::db::chat_path(&there.0, HOME).unwrap().is_file(),
        "the kept file stays"
    );
    let r = ask_at(&c2, "u_amy", "GET", "/chat/erase", None).await;
    assert_eq!(r.json, json!({}), "no erase comes: {}", r.json);
    let t = texts(&c2, &fam).await;
    assert!(
        t.contains(&"Before the backup".to_owned()) && t.contains(&"After the backup".to_owned()),
        "{t:?}"
    );
}

/// Nor does a shorter keeping time of the backup apply to the chat file it
/// keeps: the home's own times stay.
#[tokio::test]
async fn a_whole_restore_brings_no_shorter_keeping_time_over_the_chat_file_it_keeps() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Sixty days old").await;
    let f2 = fam.clone();
    file(core, move |c| {
        c.execute(
            "UPDATE message SET at = at - ?2 WHERE conversation = ?1",
            params![f2, 60 * DAY],
        )
        .unwrap();
    })
    .await;
    // In the backup: messages kept 30 days, its 7 days long over.
    let c3 = core.clone();
    core.db
        .call(move |d| {
            let mut s = super::settings::read(&d.home, HOME).unwrap();
            s.keep.messages = 30;
            super::settings::write(&d.home, HOME, &s)?;
            lock(&c3.model).chat.set(HOME, s);
            Ok(())
        })
        .await
        .unwrap();
    let id = crate::backup::make(core).await.unwrap();
    // 365 days again since, which holds at once.
    let long = json!({ "messages": 365, "people_pictures": 90, "home_pictures": 30 });
    x.put("PUT", "/chat", json!({ "on": true, "keep": long })).await;
    let there = Temp::new("whole-keep");
    let c2 = restored_whole_over(&x, &id, &there).await;
    let s = settings_of(&c2).await.unwrap();
    assert_eq!(
        serde_json::to_value(s.keep).unwrap(),
        long,
        "the home's own times"
    );
    super::night::night(&c2, HOME, now_ms() + DAY, super::night::steady_ms() + DAY)
        .await
        .unwrap();
    assert_eq!(texts(&c2, &fam).await, ["Sixty days old"], "kept");
}

/// The marker of a whole restore whose `home.db` kept beside it cannot be
/// read (there was none) leaves the chat settings there are, which are all
/// that is known, and goes.
#[tokio::test]
async fn a_restores_marker_without_the_home_db_kept_beside_it_leaves_the_settings_and_goes() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "kept").await;
    let was = settings_of(core).await;
    assert!(was.as_ref().is_some_and(|s| s.on));
    let marker = x.h.dir.join("chat").join(crate::backup::SETTINGS_KEPT);
    let doc = json!({ "before": "before-restore-20260101-000000", "homes": [HOME] });
    std::fs::write(&marker, doc.to_string()).unwrap();
    let c2 = open(&x.h.dir).await;
    assert!(!marker.exists(), "the marker goes");
    assert_eq!(settings_of(&c2).await, was, "the settings stay");
    assert_eq!(texts(&c2, &fam).await, ["kept"]);
}

/// A restore that keeps the home's chat file, from a backup whose chat was
/// off with the usual times, leaves the home a row of chat settings beside
/// it: its chat can be erased, and the night has it.
#[tokio::test]
async fn a_restore_that_keeps_the_file_keeps_its_chat_erasable() {
    let x = house().await;
    let core = x.core();
    // The backup holds chat off with the usual times.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let id = crate::backup::make(core).await.unwrap();
    x.put("PUT", "/chat", json!({ "on": true })).await;
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "kept").await;
    restore_one(&x, &id).await;
    assert!(
        crate::db::chat_path(&x.h.dir, HOME).unwrap().is_file(),
        "the file is kept"
    );
    assert_eq!(
        settings_of(core).await,
        Some(super::settings::Settings::default()),
        "a row stays beside a kept file"
    );
    let c2 = open(&x.h.dir).await;
    let r = ask_at(&c2, "u_amy", "GET", "/chat", None).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }));
    assert!(super::night::next_due(&c2).is_some(), "the night has the home");
    let r = ask_at(&c2, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// Removes the home's row of chat settings, on the disk and in memory, as a
/// restore or a stop could leave it; `doc` instead when given (a row that
/// cannot be read).
async fn lose_row(core: &Arc<Core>, doc: Option<&'static str>) {
    let c2 = core.clone();
    core.db
        .call(move |d| {
            match doc {
                Some(doc) => d.home.execute(
                    "UPDATE chat_home SET doc = ?2 WHERE home = ?1",
                    params![HOME, doc],
                ),
                None => d.home.execute("DELETE FROM chat_home WHERE home = ?1", [HOME]),
            }
            .map_err(|e| e.to_string())?;
            lock(&c2.model).chat.homes.remove(HOME);
            Ok(())
        })
        .await
        .unwrap();
}

/// A chat file left without its row of settings gets it back at the start:
/// the usual settings, on where the row it had says so, else off; it can be
/// erased then, and the night has it.
#[tokio::test]
async fn a_chat_file_without_its_row_gets_it_back_at_the_start() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "kept").await;
    lose_row(core, None).await;
    let c2 = open(&x.h.dir).await;
    assert_eq!(settings_of(&c2).await, Some(super::settings::Settings::default()));
    let r = ask_at(&c2, "u_amy", "GET", "/chat", None).await;
    assert_eq!(r.json, json!({ "on": false, "kept": true }));
    assert!(super::night::next_due(&c2).is_some(), "the night has the home");
    // A row that cannot be read, which says chat is on: on, the usual times.
    lose_row(&c2, Some(r#"{"on": true, "keep": "a year"}"#)).await;
    let c3 = open(&x.h.dir).await;
    let s = settings_of(&c3).await.unwrap();
    assert!(s.on && s.keep == super::settings::Keep::default() && s.erase.is_none());
    assert_eq!(texts(&c3, &fam).await, ["kept"]);
    let r = ask_at(&c3, "u_amy", "POST", "/chat/erase", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// Before a home is removed or moved away, a chat file it keeps without its
/// row gets the row back, so that the refusal's way out, erasing its chat,
/// is open.
#[tokio::test]
async fn a_chat_file_without_its_row_gets_it_back_before_its_home_is_removed_or_moved() {
    let x = house().await;
    let core = x.core();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Shed" })),
    )
    .await;
    let shed = r.json["id"].as_str().unwrap().to_owned();
    let at = |p: &str| format!("/homes/{shed}/api{p}");
    for (method, path) in [
        ("DELETE", format!("/installation/homes/{shed}")),
        ("POST", format!("/installation/homes/{shed}/move-away")),
    ] {
        let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": true }))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let (c2, s2) = (core.clone(), shed.clone());
        core.db
            .call(move |d| {
                d.home
                    .execute("DELETE FROM chat_home WHERE home = ?1", [&s2])
                    .map_err(|e| e.to_string())?;
                lock(&c2.model).chat.homes.remove(&s2);
                Ok(())
            })
            .await
            .unwrap();
        let r = ask(&x, "u_amy", method, &path, None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::CONFLICT, "conflict"),
            "{}",
            r.json
        );
        assert!(
            lock(&core.model).chat.settings(&shed).is_some_and(|s| !s.on),
            "{method}: the row is back, chat off"
        );
        let r = ask(&x, "u_amy", "POST", &at("/chat/erase"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{method}: {}", r.json);
        x.put("DELETE", &at("/chat/erase"), json!({})).await;
    }
}

/// The folder a one-home restore stages the backup's chat in goes when the
/// staging fails (a damaged file in the backup), and every one a stop left
/// goes at the start.
#[tokio::test]
async fn a_one_home_restores_staged_chat_goes_when_staging_fails_and_at_the_start() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before the backup").await;
    let id = crate::backup::make(core).await.unwrap();
    // The home's chat erased, with chat off: the backup's would come back.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    x.put("POST", "/chat/erase", json!({})).await;
    super::erase::run_home(core, HOME, now_ms() + 8 * DAY)
        .await
        .unwrap();
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/system/backups/{id}/homes/{HOME}"),
        None,
    )
    .await;
    assert_eq!(r.json["chat"], json!("restored"), "{}", r.json);
    // The backup's chat file damaged, as its manifest says it should be.
    let manifest = crate::moving::folder(&x.h.dir)
        .join(format!("backup-{id}"))
        .join("manifest.json");
    let mut m: Json = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    for f in m["files"].as_array_mut().unwrap() {
        if f["path"] == json!(format!("chat/{HOME}/chat.db")) {
            f["sha256"] = json!("0".repeat(64));
        }
    }
    std::fs::write(&manifest, m.to_string()).unwrap();
    let staged = x.h.dir.join("chat").join(format!(".restore-{HOME}"));
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/system/backups/{id}/homes/{HOME}/restore"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert!(!staged.exists(), "the staged chat goes with the refusal");
    // Left by a stop: gone at the start.
    std::fs::create_dir_all(staged.join("chat").join(HOME)).unwrap();
    std::fs::write(staged.join("chat").join(HOME).join("chat.db"), b"the backup's").unwrap();
    let _c2 = open(&x.h.dir).await;
    assert!(!staged.exists(), "gone at the start");
}

/// A one-home restore whose request is dropped while the backup's chat is
/// being staged (a page closed, a connection lost) leaves no
/// `chat/.restore-<home>`: the folder belongs to the staging's own task,
/// which removes it when it ends with nobody to take the copy over, and no
/// restore begins.
#[tokio::test]
async fn a_one_home_restore_dropped_in_the_middle_of_staging_leaves_no_staged_chat() {
    let x = house().await;
    let core = x.core().clone();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before the backup").await;
    let id = crate::backup::make(&core).await.unwrap();
    // The home's chat erased, with chat off: the backup's would come back.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    x.put("POST", "/chat/erase", json!({})).await;
    super::erase::run_home(&core, HOME, now_ms() + 8 * DAY)
        .await
        .unwrap();
    let path = format!("/system/backups/{id}/homes/{HOME}");
    let r = ask(&x, "u_amy", "GET", &path, None).await;
    assert_eq!(r.json["chat"], json!("restored"), "{}", r.json);
    // The staging is held before its copy begins.
    let (reached, at) = tokio::sync::oneshot::channel();
    let (go, wait) = std::sync::mpsc::channel();
    let (done, ended) = tokio::sync::oneshot::channel();
    crate::moving::restore::tests_hold::HOLDS.lock().unwrap().push(
        crate::moving::restore::tests_hold::Hold {
            data: core.cfg.data_dir.clone(),
            reached,
            go: wait,
            done,
        },
    );
    let (c, s) = (core.clone(), session(&core, "u_amy"));
    let request = tokio::spawn(async move {
        call(
            &c,
            As::Cookie(&s),
            HERE,
            "POST",
            &format!("{path}/restore"),
            None,
            &[],
        )
        .await
    });
    at.await.unwrap();
    // The request goes while its copy is under way.
    request.abort();
    assert!(
        matches!(request.await, Err(e) if e.is_cancelled()),
        "the request went"
    );
    go.send(()).unwrap();
    ended.await.unwrap();
    let staged = x.h.dir.join("chat").join(format!(".restore-{HOME}"));
    let mut left = true;
    for _ in 0..200 {
        left = staged.exists();
        if !left {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!left, "the staged chat goes with its task");
    assert!(
        !lock(&core.ops).iter().any(|o| o.kind == "home_restore"),
        "no restore began"
    );
    assert!(
        !crate::db::chat_dir(&x.h.dir, HOME).unwrap().exists(),
        "nothing came back"
    );
}

#[tokio::test]
async fn one_home_restored_brings_its_chat_back_only_where_it_has_none() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    say(&x, "u_amy", &fam, "Before the backup").await;
    let id = crate::backup::make(core).await.unwrap();
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/system/backups/{id}/homes/{HOME}"),
        None,
    )
    .await;
    assert_eq!(
        (r.status, r.json["chat"].clone()),
        (StatusCode::OK, json!("kept")),
        "{}",
        r.json
    );
    // The home's chat erased, with chat off: none is left.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    x.put("POST", "/chat/erase", json!({})).await;
    super::erase::run_home(core, HOME, now_ms() + 8 * DAY)
        .await
        .unwrap();
    assert!(!crate::db::chat_dir(&x.h.dir, HOME).unwrap().exists());
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/system/backups/{id}/homes/{HOME}"),
        None,
    )
    .await;
    assert_eq!(r.json["chat"], json!("restored"), "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/system/backups/{id}/homes/{HOME}/restore"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = r.json["id"].as_str().unwrap().to_owned();
    let mut done = Json::Null;
    for _ in 0..500 {
        if let Some(o) = lock(&core.ops).get(&op).filter(|o| o.is_final()) {
            done = o.json();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(done["state"], "done", "{done}");
    assert!(done.get("error").is_none(), "{done}");
    let here = crate::db::chat_dir(&x.h.dir, HOME).unwrap();
    assert!(here.join("chat.db").is_file() && here.join(crate::db::CHAT_RESTORED).is_file());
    assert!(!x.h.dir.join("chat").join(format!(".restore-{HOME}")).exists());
    // After the restart: its settings are the backup's, chat on, the file
    // with its messages under a new epoch.
    let c2 = open(&x.h.dir).await;
    let r = ask_at(
        &c2,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        r.json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["parts"][0]["text"] == "Before the backup")
    );
}

/// The home's chat settings as `home.db` keeps them.
async fn settings_of(core: &Arc<Core>) -> Option<super::settings::Settings> {
    core.db
        .call(|d| Ok(super::settings::read(&d.home, HOME)))
        .await
        .unwrap()
}

/// Restores the home from a backup through the route, until it is done.
async fn restore_one(x: &House, id: &str) {
    let r = ask(
        x,
        "u_amy",
        "POST",
        &format!("/system/backups/{id}/homes/{HOME}/restore"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = r.json["id"].as_str().unwrap().to_owned();
    for _ in 0..500 {
        if let Some(o) = lock(&x.core().ops).get(&op).filter(|o| o.is_final()) {
            let done = o.json();
            assert_eq!(done["state"], "done", "{done}");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the restore never ended");
}

#[tokio::test]
async fn one_home_restored_puts_its_chat_settings_back_but_a_coming_erase_and_a_shorter_time_waits() {
    let x = house().await;
    let core = x.core();
    // A shorter keeping time waits in the backup.
    let short = json!({ "messages": 30, "people_pictures": 30, "home_pictures": 30 });
    x.put("PUT", "/chat", json!({ "on": true, "keep": short })).await;
    let id = crate::backup::make(core).await.unwrap();
    // Since then: the longer times again, at once, and an erase asked for.
    let long = json!({ "messages": 365, "people_pictures": 90, "home_pictures": 30 });
    x.put("PUT", "/chat", json!({ "on": true, "keep": long })).await;
    x.put("POST", "/chat/erase", json!({})).await;
    let before = settings_of(core).await.unwrap();
    let erase = before.erase.clone().expect("an erase coming");
    assert_eq!(before.keep_from, None);
    let told = || async {
        core.db
            .call(|d| {
                d.home
                    .query_row(
                        "SELECT count(*) FROM notification WHERE body LIKE '%Chat will keep less%'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
    };
    let told_before = told().await;
    let t0 = now_ms();
    restore_one(&x, &id).await;
    let s = settings_of(core).await.unwrap();
    // The backup's switch and times; the erase as it was here.
    assert!(s.on);
    assert_eq!(serde_json::to_value(s.keep).unwrap(), short);
    assert_eq!(s.erase, Some(erase), "a restore takes no erase back");
    // The shorter time waits its 7 days from the restore, the longer
    // holding until then, and every member is told again.
    let from = s.keep_from.unwrap();
    assert!(from >= t0 + super::settings::SHORTER_AFTER_MS, "{from}");
    assert_eq!(serde_json::to_value(s.kept.unwrap()).unwrap(), long);
    assert!(told().await > told_before);

    // A backup with an erase coming, restored after it was taken back:
    // none comes back.
    let id2 = crate::backup::make(core).await.unwrap();
    x.put("DELETE", "/chat/erase", json!({})).await;
    assert_eq!(settings_of(core).await.unwrap().erase, None);
    let waits = settings_of(core).await.unwrap().keep_from;
    let told_before = told().await;
    restore_one(&x, &id2).await;
    let s = settings_of(core).await.unwrap();
    assert_eq!(s.erase, None, "a restore asks for no erase");
    assert_eq!(s.keep_from, waits, "the same times leave their wait as it is");
    assert_eq!(told().await, told_before, "nobody told twice");
}

#[tokio::test]
async fn a_home_that_keeps_chat_is_neither_moved_away_nor_removed_and_the_end_of_a_move_takes_its_chat() {
    let x = house().await;
    let core = x.core();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Cottage" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cottage = r.json["id"].as_str().unwrap().to_owned();
    let at = |p: &str| format!("/homes/{cottage}/api{p}");
    let r = ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/installation/homes/{cottage}/move-away"),
        None,
    )
    .await;
    assert_eq!(
        (r.status, r.json["chat"].clone()),
        (StatusCode::OK, json!(true)),
        "{}",
        r.json
    );
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/installation/homes/{cottage}/move-away"),
        None,
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    assert!(lock(&core.model).is_home(&cottage), "nothing ran");
    // Erased, and so nothing kept, it moves away.
    ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": false }))).await;
    let r = ask(&x, "u_amy", "POST", &at("/chat/erase"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    super::erase::run_home(core, &cottage, now_ms() + 8 * DAY)
        .await
        .unwrap();
    let r = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/installation/homes/{cottage}/move-away"),
        None,
    )
    .await;
    assert_eq!(r.json["chat"], json!(false), "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/installation/homes/{cottage}/move-away"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);

    // A home that keeps chat is not removed either, until its
    // chat is erased with its 7 days.
    let xr = &x;
    let new_home = |name: &'static str| async move {
        let r = ask(
            xr,
            "u_amy",
            "POST",
            "/installation/homes",
            Some(json!({ "name": name })),
        )
        .await;
        let id = r.json["id"].as_str().unwrap().to_owned();
        let r = ask(
            xr,
            "u_amy",
            "PUT",
            &format!("/homes/{id}/api/chat"),
            Some(json!({ "on": true })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert!(crate::db::chat_dir(&xr.h.dir, &id).unwrap().exists());
        id
    };
    let shed = new_home("Shed").await;
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/installation/homes/{shed}"),
        None,
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    assert!(lock(&core.model).is_home(&shed), "nothing removed");
    assert!(crate::db::chat_dir(&x.h.dir, &shed).unwrap().exists());
    let at = |p: &str| format!("/homes/{shed}/api{p}");
    ask(&x, "u_amy", "PUT", &at("/chat"), Some(json!({ "on": false }))).await;
    let r = ask(&x, "u_amy", "POST", &at("/chat/erase"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/installation/homes/{shed}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "within its 7 days: {}", r.json);
    super::erase::run_home(core, &shed, now_ms() + 8 * DAY)
        .await
        .unwrap();
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/installation/homes/{shed}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(!lock(&core.model).is_home(&shed));

    // The end of a move away (installation::remove_empty) still takes a
    // chat the home keeps with it, folder and settings, so that a home made
    // later finds none.
    let barn = new_home("Barn").await;
    crate::installation::remove_empty(core, "u_amy", &barn, super::gone::Kept::Taken)
        .await
        .unwrap();
    assert!(!crate::db::chat_dir(&x.h.dir, &barn).unwrap().exists());
    assert!(lock(&core.model).chat.settings(&barn).is_none());
    let s2 = barn.clone();
    let row: i64 = core
        .db
        .call(move |d| {
            d.home
                .query_row("SELECT count(*) FROM chat_home WHERE home = ?1", [&s2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(row, 0);
}

#[tokio::test]
async fn a_direct_conversation_whose_other_person_was_removed_is_named_by_the_name_kept() {
    let x = house().await;
    let core = x.core();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": "d".repeat(32), "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let asked = say(&x, "u_gran", &cv, "Lunch on Sunday?").await;
    // Amy's reply to a message that Gran then removes.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": "e".repeat(32), "parts": text("Yes, at one"), "reply_to": asked["id"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = ask(
        &x,
        "u_gran",
        "DELETE",
        &format!(
            "/chat/conversations/{cv}/messages/{}",
            asked["id"].as_str().unwrap()
        ),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = ask(&x, "u_amy", "DELETE", "/people/u_gran", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    // The overview shows her, gone, by the name the file kept.
    let r = ask(&x, "u_amy", "GET", "/chat/conversations", None).await;
    let s = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(cv))
        .cloned()
        .unwrap();
    let faces = s["faces"].as_array().unwrap();
    assert_eq!(faces.len(), 1, "{s}");
    assert_eq!(
        (&faces[0]["id"], &faces[0]["name"], &faces[0]["gone"]),
        (&json!("u_gran"), &json!("gran"), &json!(true)),
        "{s}"
    );
    // Alerts name it so: the name an alert and an outside channel give it.
    let (c2, cv2) = (core.clone(), cv.clone());
    let name = file(core, move |c| {
        let l = super::store::load(c, &cv2).unwrap().unwrap();
        let m = lock(&c2.model);
        super::alerts::conversation_name(&m, &super::words::of(&m, "u_amy"), &l, "u_amy")
    })
    .await;
    assert_eq!(name, "gran");
    // A saved file: its folder by her name, and the reply without a line
    // of the message it replied to, which was removed.
    let r = get(core, "u_amy", &format!("/chat/conversations/{cv}/export")).await;
    let all = saved(&r);
    let txt = String::from_utf8(entry(&all, "gran/messages.txt").bytes.clone()).unwrap();
    assert!(txt.contains("amy: Yes, at one"), "{txt}");
    assert!(!txt.contains('↩') && !txt.contains("Lunch"), "{txt}");
}

#[tokio::test]
async fn a_whole_restore_sets_aside_the_chat_of_homes_it_does_not_have() {
    let x = house().await;
    let core = x.core();
    let id = crate::backup::make(core).await.unwrap();
    let tar = crate::backup::backups_dir(&x.h.dir).join(format!("{id}.tar"));
    // Where it is restored: the home's chat, the chat of a home made since
    // the backup, and a one-home restore's own folder.
    let there = Temp::new("aside");
    let made_since = crate::db::chat_dir(&there.0, "p_cottage").unwrap();
    std::fs::create_dir_all(made_since.join("pictures")).unwrap();
    std::fs::write(made_since.join("chat.db"), b"the cottage's").unwrap();
    let ours = crate::db::chat_dir(&there.0, HOME).unwrap();
    std::fs::create_dir_all(&ours).unwrap();
    std::fs::write(ours.join("chat.db"), b"ours").unwrap();
    let working = there.0.join("chat").join(".restore-p_shed");
    std::fs::create_dir_all(&working).unwrap();
    crate::backup::stage(&there.0, &tar).unwrap();
    assert!(crate::backup::apply_pending(&there.0).unwrap());
    let keep = std::fs::read_dir(&there.0)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("before-restore-"))
        })
        .unwrap();
    assert!(!made_since.exists(), "not where a home made later finds it");
    assert_eq!(
        std::fs::read(keep.join("chat").join("p_cottage").join("chat.db")).unwrap(),
        b"the cottage's"
    );
    assert_eq!(
        std::fs::read(ours.join("chat.db")).unwrap(),
        b"ours",
        "kept as it is"
    );
    assert!(working.is_dir(), "a folder being worked in stays");
}

/// The `gone` of Family's newest page, by id.
async fn gone_of(x: &House, fam: &str) -> Vec<Json> {
    let r = ask(
        x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["gone"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_person_removed_is_out_with_their_name_on_what_stays_and_their_uploads_gone() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let mine = say(&x, "u_mia", &fam, "Mia's own").await;
    let unused = kept(core, "u_mia").await;
    let pics = super::pictures::folder(&core.cfg.data_dir, HOME).unwrap();
    assert!(pics.join(&unused).is_file());
    // A wrong choice removes nobody.
    let r = ask(&x, "u_amy", "DELETE", "/people/u_mia?chat_messages=both", None).await;
    assert_eq!(
        (r.status.as_u16(), r.json["error"]["field"].clone()),
        (422, json!("/chat_messages"))
    );
    assert!(lock(&core.model).people.contains_key("u_mia"));
    let r = ask(&x, "u_amy", "DELETE", "/people/u_mia", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    // Out of Family at once; the message stays under her name.
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert!(
        !r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "u_mia"),
        "{}",
        r.json
    );
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let m = page.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == mine["id"])
        .cloned()
        .unwrap();
    assert_eq!(m["parts"][0]["text"], "Mia's own");
    let gone = gone_of(&x, &fam).await;
    let g = gone.iter().find(|p| p["id"] == "u_mia").unwrap();
    assert_eq!(
        (g["name"].clone(), g["gone"].clone()),
        (json!("mia"), json!(true)),
        "{g}"
    );
    // Her picture uploaded and not yet used is gone, row and files.
    assert!(!pics.join(&unused).exists() && !pics.join(format!("{unused}.small")).exists());
    let u2 = unused.clone();
    let rows: i64 = file(core, move |c| {
        c.query_row("SELECT count(*) FROM picture WHERE id = ?1", [&u2], |r| r.get(0))
            .unwrap()
    })
    .await;
    assert_eq!(rows, 0);

    // A person without a sign-in is shown gone too, under their name.
    say(&x, "u_ted", &fam, "Ted's").await;
    lock(&core.model).people.get_mut("u_ted").unwrap().user = None;
    let gone = gone_of(&x, &fam).await;
    assert!(
        gone.iter()
            .any(|p| p["id"] == "u_ted" && p["name"] == "ted" && p["gone"] == true),
        "{gone:?}"
    );
}

#[tokio::test]
async fn a_person_removed_whose_messages_go_takes_the_homes_that_hold_their_words() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let theirs = say(&x, "u_mia", &fam, "@Home buy milk").await;
    let id = theirs["id"].as_str().unwrap().to_owned();
    let held = home_message(core, "Added: buy milk", Some(("u_mia", &id))).await;
    let other = say(&x, "u_amy", &fam, "Amy's stays").await;
    let r = ask(&x, "u_amy", "DELETE", "/people/u_mia?chat_messages=go", None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let (place, f2) = (theirs["place"].as_i64().unwrap(), fam.clone());
    let mut marks = (None, None);
    for _ in 0..200 {
        let f3 = f2.clone();
        marks = file(core, move |c| {
            let mark = |p: i64| -> Option<String> {
                c.query_row(
                    "SELECT removed FROM message WHERE conversation = ?1 AND place = ?2",
                    params![f3, p],
                    |r| r.get(0),
                )
                .unwrap()
            };
            (mark(place), mark(held))
        })
        .await;
        if marks.0.is_some() && marks.1.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let erased = |m: &Option<String>| {
        m.as_deref()
            .and_then(|s| serde_json::from_str::<Json>(s).ok())
            .is_some_and(|j| j["erased"] == true)
    };
    assert!(erased(&marks.0) && erased(&marks.1), "{marks:?}");
    // Amy's stays as it is.
    let page = ask(
        &x,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    let amy = page.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == other["id"])
        .cloned()
        .unwrap();
    assert_eq!(amy["parts"][0]["text"], "Amy's stays");
    let ops: Vec<String> = lock(&core.ops)
        .iter()
        .filter(|o| o.kind == super::erase::OP_KIND)
        .map(|o| o.person.clone().unwrap_or_default())
        .collect();
    assert_eq!(ops, ["u_mia"], "an erase of her own, as hers");
}

#[tokio::test]
async fn a_stop_between_removing_a_person_and_their_chat_leaves_their_name_and_their_erase_to_go_on() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let mias = say(&x, "u_mia", &fam, "Mia's own").await;
    let tims = say(&x, "u_ted", &fam, "Ted's stays").await;
    // Removing Mia with her messages going, and Ted with his staying, as
    // DELETE /people does it, the core stopping after each removal before
    // chat's own part (gone::person) ran.
    let at = now_ms() - 1_000;
    let homes = vec![HOME.to_owned()];
    for (who, name, messages) in [
        ("u_mia", "Mia", super::gone::Messages::Go),
        ("u_ted", "Ted", super::gone::Messages::Stay),
    ] {
        super::gone::ahead(core, &homes, who, name, "teal", messages, at).await;
        crate::api::remove_person(core, who, Some("u_amy")).await.unwrap();
    }
    let (op, ted_erase): (String, Option<String>) = file(core, move |c| {
        let v = |k: &str| -> Option<String> {
            c.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
                .ok()
        };
        let mia: Json = serde_json::from_str(&v("erase_mine:u_mia").unwrap()).unwrap();
        assert_eq!(mia["asked"], json!(at), "kept at the time given");
        (mia["op"].as_str().unwrap().to_owned(), v("erase_mine:u_ted"))
    })
    .await;
    assert_eq!(ted_erase, None, "nothing of Ted's goes");
    // The next start takes the erase up again as its operation, at its
    // first look at the home's file (chat's timer, which the program runs).
    let c2 = open(&x.h.dir).await;
    // The core that stopped lives on in this test, and what it still writes
    // may lock the file for a moment.
    for left in (0..100).rev() {
        match super::night::look(&c2, HOME, now_ms()).await {
            Err(e) if e.contains("locked") && left > 0 => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            looked => {
                looked.unwrap();
                break;
            }
        }
    }
    let mut done = Json::Null;
    for _ in 0..500 {
        if let Some(o) = lock(&c2.ops).get(&op).filter(|o| o.is_final()) {
            done = o.json();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(done["state"], json!("done"), "{done}");
    assert_eq!(done["cause"]["id"], json!("u_mia"), "{done}");
    let r = ask_at(
        &c2,
        "u_amy",
        "GET",
        &format!("/chat/conversations/{fam}/messages"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let by_id = |id: &Json| {
        r.json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == *id)
            .cloned()
            .unwrap()
    };
    let m = by_id(&mias["id"]);
    assert_eq!(m["removed"]["erased"], json!(true), "{m}");
    assert_eq!(by_id(&tims["id"])["parts"][0]["text"], "Ted's stays");
    // Both are named by the names kept.
    let gone = r.json["gone"].as_array().cloned().unwrap_or_default();
    for (who, name) in [("u_mia", "Mia"), ("u_ted", "Ted")] {
        let g = gone
            .iter()
            .find(|g| g["id"] == json!(who))
            .unwrap_or_else(|| panic!("{who} not in {gone:?}"));
        assert_eq!(g["name"], json!(name), "{g}");
    }
}

#[tokio::test]
async fn a_file_a_restore_marked_opens_with_a_new_epoch_and_its_topics_load_again() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let old = ask(&x, "u_amy", "GET", "/chat", None).await.json["epoch"]
        .as_str()
        .unwrap()
        .to_owned();
    core.db
        .call(|d| {
            d.chat_close(HOME);
            Ok(())
        })
        .await
        .unwrap();
    let folder = crate::db::chat_dir(&x.h.dir, HOME).unwrap();
    std::fs::write(folder.join(crate::db::CHAT_RESTORED), b"1").unwrap();
    let mut bus = core.bus.subscribe();
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let new = r.json["epoch"].as_str().unwrap().to_owned();
    assert_ne!(new, old);
    assert!(!folder.join(crate::db::CHAT_RESTORED).exists());
    let mut reset = false;
    while let Ok(e) = bus.try_recv() {
        if let crate::events::Topic::Chat(c) = &e.topic
            && c.home == HOME
            && c.reset
        {
            reset = true;
        }
    }
    assert!(reset, "every chat topic of the home is told to load again");
    // Once: the next open keeps it.
    let again = ask(&x, "u_amy", "GET", "/chat", None).await.json["epoch"].clone();
    assert_eq!(again, json!(new));
}

#[tokio::test]
async fn a_group_the_home_no_longer_has_leaves_its_conversations() {
    let x = house().await;
    let g = ask(
        &x,
        "u_amy",
        "POST",
        "/chat/conversations",
        Some(
            json!({ "kind": "group", "client_id": "c".repeat(32), "name": "Ball",
            "members": [{ "kind": "group", "id": x.football }] }),
        ),
    )
    .await;
    assert_eq!(g.status, StatusCode::CREATED, "{}", g.json);
    let cv = g.json["id"].as_str().unwrap().to_owned();
    let has_group = |j: &Json| {
        j["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "group")
    };
    assert!(has_group(&g.json), "{}", g.json);
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("/people/groups/{}", x.football),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(!has_group(&r.json), "{}", r.json);
    let cv2 = cv.clone();
    let rows: i64 = file(x.core(), move |c| {
        c.query_row(
            "SELECT count(*) FROM member WHERE conversation = ?1 AND kind = 'group'",
            [&cv2],
            |r| r.get(0),
        )
        .unwrap()
    })
    .await;
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_saving_reads_a_long_conversation_in_bounded_steps_and_misses_none() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let n = 3 * super::save::CHUNK as i64 + 7;
    let f2 = fam.clone();
    // Messages of 6 KiB, so that a read stops at its bytes too.
    file(core, move |c| {
        let start: i64 = c
            .query_row(
                "SELECT max(place) FROM message WHERE conversation = ?1",
                [&f2],
                |r| r.get(0),
            )
            .unwrap();
        for i in 1..=n {
            let place = start + i;
            let words = format!("{i:04} {}", "w".repeat(6 * 1024));
            c.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                 VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                params![f2, place, super::ids::message(place), now_ms(), text(&words).to_string()],
            )
            .unwrap();
        }
    })
    .await;
    let all = saved(&get(core, "u_amy", &format!("/chat/conversations/{fam}/export")).await);
    let j: Json = serde_json::from_slice(&entry(&all, "Family/messages.json").bytes).unwrap();
    let mine: Vec<String> = j["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["parts"][0]["text"].as_str())
        .filter_map(|t| t.get(..4).map(str::to_owned))
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let want: Vec<String> = (1..=n).map(|i| format!("{i:04}")).collect();
    assert_eq!(mine, want, "each once, in order");
    let t = String::from_utf8(entry(&all, "Family/messages.txt").bytes.clone()).unwrap();
    assert_eq!(t.matches(": 0").count() as i64, n);
    // It leaves in pieces of about 64 KiB, each at most a piece and one
    // message more, never as one whole.
    let s = session(core, "u_amy");
    let app = axum::Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(core.clone());
    let req = axum::http::Request::builder()
        .uri(format!("/api/v1/chat/conversations/{fam}/export"))
        .header("x-requested-with", "test")
        .header("cookie", format!("{}={s}", crate::api::COOKIE))
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            50_000,
        ))))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let mut body = resp.into_body().into_data_stream();
    let mut sizes = Vec::new();
    while let Some(piece) = futures_util::StreamExt::next(&mut body).await {
        sizes.push(piece.unwrap().len());
    }
    let whole: usize = sizes.iter().sum();
    assert!(whole > 3 * super::save::PIECE, "{whole}");
    assert!(sizes.len() > whole / (2 * super::save::PIECE), "{sizes:?}");
    assert!(
        sizes
            .iter()
            .all(|s| *s <= super::save::PIECE + 2 * super::body::MAX_STORED),
        "{sizes:?}"
    );
}

#[tokio::test]
async fn a_flats_chat_is_in_no_backup_of_the_building_and_goes_with_its_move_out() {
    let h = crate::api::tests::home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let a = |m: &'static str, p: String, b: Option<Json>| {
        let s = s.clone();
        async move { call(core, As::Cookie(&s), HERE, m, &p, b, &[]).await }
    };
    let r = a(
        "PATCH",
        "/installation".into(),
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = a(
        "POST",
        "/installation/homes".into(),
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    let fid = r.json["id"].as_str().unwrap().to_owned();
    let r = a(
        "POST",
        format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Nina" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        core,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": r.json["code"], "user": "nina", "password": crate::api::tests::PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let nina = r.cookie.unwrap();
    let at = |p: &str| format!("/homes/{fid}/api{p}");
    let n = |m: &'static str, p: String, b: Option<Json>| {
        let nina = nina.clone();
        async move { call(core, As::Cookie(&nina), HERE, m, &p, b, &[]).await }
    };
    let r = n("PUT", at("/chat"), Some(json!({ "on": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = n("GET", at("/chat/conversations"), None).await;
    let fam = r.json[0]["id"].as_str().unwrap().to_owned();
    let r = n(
        "POST",
        at(&format!("/chat/conversations/{fam}/messages")),
        Some(json!({ "client_id": "d".repeat(32), "parts": text("Ours") })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert!(
        crate::db::chat_dir(&h.dir, &fid)
            .unwrap()
            .join("chat.db")
            .is_file()
    );
    // The building's backup holds none of it.
    let id = crate::backup::make(core).await.unwrap();
    assert!(listed(&manifest(&h.dir, &id)).is_empty(), "no flat's chat");
    // The move-out says so, its notice too, and deletes it.
    let r = a("GET", format!("/installation/homes/{fid}/move-out"), None).await;
    assert_eq!(
        (r.status, r.json["chat"].clone()),
        (StatusCode::OK, json!(true)),
        "{}",
        r.json
    );
    let soon = homesm_base::time::format_rfc3339(now_ms() + DAY);
    let r = a(
        "POST",
        format!("/installation/homes/{fid}/move-out"),
        Some(json!({ "at": soon })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = n("GET", at("/notifications"), None).await;
    assert!(
        r.json.to_string().contains("save your conversations of chat"),
        "{}",
        r.json
    );
    let r = a(
        "POST",
        format!("/installation/homes/{fid}/move-out"),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = r.json["id"].as_str().unwrap().to_owned();
    let mut done = Json::Null;
    for _ in 0..500 {
        if let Some(o) = lock(&core.ops).get(&op).filter(|o| o.is_final()) {
            done = o.json();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(done["state"], "done", "{done}");
    assert!(
        done["evidence"]
            .as_str()
            .unwrap_or_default()
            .contains("Its chat was deleted."),
        "{done}"
    );
    assert!(!crate::db::chat_dir(&h.dir, &fid).unwrap().exists());
    assert!(lock(&core.model).chat.settings(&fid).is_none());

    // The vacant flat restored from the backup made while it was lived in:
    // no chat comes back, and its chat stays off.
    let r = a("GET", format!("/system/backups/{id}/homes/{fid}"), None).await;
    assert_eq!(
        (r.status, r.json["fixtures_only"].clone(), r.json["chat"].clone()),
        (StatusCode::OK, json!(false), json!("none")),
        "{}",
        r.json
    );
    let r = a("POST", format!("/system/backups/{id}/homes/{fid}/restore"), None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let op = r.json["id"].as_str().unwrap().to_owned();
    let mut done = Json::Null;
    for _ in 0..500 {
        if let Some(o) = lock(&core.ops).get(&op).filter(|o| o.is_final()) {
            done = o.json();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(done["state"], "done", "{done}");
    assert!(!crate::db::chat_dir(&h.dir, &fid).unwrap().exists());
    let f2 = fid.clone();
    let rows: i64 = core
        .db
        .call(move |d| {
            d.home
                .query_row("SELECT count(*) FROM chat_home WHERE home = ?1", [&f2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "chat is not turned on in a vacant flat");
}
