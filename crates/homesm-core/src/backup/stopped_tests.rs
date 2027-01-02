//! Backups and restores that are cut off (docs/running.md, "Backups and
//! moving to another machine"): a restore stopped before any of its steps is
//! finished by the next start as if nothing had happened; one that is not
//! whole, or already in place, is never put in place; a backup that failed
//! is not among the backups; one that cannot be read to its end is not
//! handed out as if it were whole; how large one may be is the disk's to
//! say.

use std::collections::BTreeMap;

use super::*;
use crate::api::tests::{As, call, person, session};

fn folder(what: &str) -> PathBuf {
    std::env::temp_dir().join(format!("homesm-{what}-{}", homesm_base::ids::random(8)))
}

fn put(root: &Path, files: &[(&str, &str)]) {
    for (path, what) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, what).unwrap();
    }
}

/// A `home.db` that holds these homes.
fn home_db(root: &Path, homes: &[&str]) {
    let c = rusqlite::Connection::open(root.join("home.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE place (id TEXT, type TEXT, parent TEXT);",
    )
    .unwrap();
    for h in homes {
        c.execute("INSERT INTO place VALUES (?1, 'home', NULL)", [h])
            .unwrap();
    }
}

/// The home that runs, and a backup of another one, made by hand with a
/// module's key in it: its archive.
fn two_homes(root: &Path) -> (PathBuf, PathBuf) {
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    home_db(&data, &["p_home", "p_gone"]);
    put(
        &data,
        &[
            ("home.db-wal", "here"),
            ("secrets.db", "here"),
            ("state.db", "here"),
            ("stats.db", "here"),
            ("history/2026-w50.db", "here"),
            ("modules/tunnel/settings.json", "here"),
            ("modules/tunnel/private/key", "this machine's"),
            ("modules/names/private/token", "this machine's"),
            ("list-photos/li_1", "here"),
            ("chat/p_home/chat.db", "here"),
            ("chat/p_gone/chat.db", "here"),
            ("chat/p_new/pictures/cp_old", "left without its file"),
            ("backups/b_20261201_030000.tar", "kept"),
        ],
    );
    let made = root.join("made");
    std::fs::create_dir_all(&made).unwrap();
    home_db(&made, &["p_home", "p_new", "p_newer"]);
    put(
        &made,
        &[
            ("secrets.db", "backup"),
            ("state.db", "backup"),
            ("stats.db", "backup"),
            ("history/2026-w49.db", "backup"),
            ("modules/tunnel/settings.json", "backup"),
            ("modules/tunnel/private/key", "another machine's"),
            ("modules/other/private/key", "another machine's"),
            ("list-photos/li_2", "backup"),
            ("chat/p_home/chat.db", "backup"),
            ("chat/p_new/chat.db", "backup"),
            ("chat/p_newer/chat.db", "backup"),
        ],
    );
    let list: Vec<Json> = files_under(&made)
        .unwrap()
        .iter()
        .map(|p| json!({"path": p, "sha256": sha256_file(&made.join(p)).unwrap()}))
        .collect();
    let manifest = json!({"format": FORMAT, "files": list});
    std::fs::write(made.join("manifest.json"), manifest.to_string()).unwrap();
    let tar = root.join("backup.tar");
    write_tar(&made, &tar).unwrap();
    (data, tar)
}

/// Every file of the data folder and what is in it, the folder the home
/// that was there is kept in named `kept`.
fn all(data: &Path) -> BTreeMap<String, Vec<u8>> {
    let kept: Vec<String> = std::fs::read_dir(data)
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().into_string().ok())
        .filter(|n| n.starts_with("before-restore-"))
        .collect();
    assert!(kept.len() <= 1, "one restore, one folder: {kept:?}");
    let kept = kept.first().map_or("none", String::as_str);
    let named = |s: &str| s.replace(kept, "kept");
    files_under(data)
        .unwrap()
        .iter()
        .map(|p| {
            let what = std::fs::read(data.join(p)).unwrap();
            let what = match std::str::from_utf8(&what) {
                Ok(text) => named(text).into_bytes(),
                Err(_) => what,
            };
            (named(p), what)
        })
        .collect()
}

#[test]
fn a_restore_stopped_anywhere_is_finished_by_the_next_start() {
    /// Runs a start that is stopped before its step `n`; the step.
    fn stopped(data: &Path, n: usize) -> Option<String> {
        let mut left = n;
        let r = apply(data, &mut |what| match left {
            0 => Err(what.to_owned()),
            _ => {
                left -= 1;
                Ok(())
            }
        });
        match r {
            Ok(done) => {
                assert!(done);
                None
            }
            Err(what) => Some(what),
        }
    }
    let root = folder("restore-whole");
    let (data, tar) = two_homes(&root);
    stage(&data, &tar).unwrap();
    assert!(apply_pending(&data).unwrap());
    let want = all(&data);
    let _ = std::fs::remove_dir_all(&root);
    let text = |p: &str| want.get(p).map(|b| String::from_utf8_lossy(b).into_owned());
    // The restored home, with this machine's keys and none of the backup's.
    for p in ["state.db", "list-photos/li_2", "modules/tunnel/settings.json"] {
        assert_eq!(text(p).as_deref(), Some("backup"), "{p}");
    }
    for p in ["modules/tunnel/private/key", "modules/names/private/token"] {
        assert_eq!(text(p).as_deref(), Some("this machine's"), "{p}");
    }
    assert!(!want.contains_key("modules/other/private/key"));
    assert!(!want.contains_key("list-photos/li_1"));
    // Chat: the file that was there stays, one comes back where none was.
    assert_eq!(text("chat/p_home/chat.db").as_deref(), Some("here"));
    assert_eq!(text("chat/p_new/chat.db").as_deref(), Some("backup"));
    assert!(want.contains_key(&format!("chat/p_new/{}", crate::db::CHAT_RESTORED)));
    // The home that was there, whole but for its keys.
    for p in ["home.db-wal", "list-photos/li_1", "chat/p_gone/chat.db"] {
        assert_eq!(text(&format!("kept/{p}")).as_deref(), Some("here"), "{p}");
    }
    assert!(want.keys().all(|p| !p.starts_with(PENDING)), "{:?}", want.keys());

    let mut steps = Vec::new();
    for n in 0.. {
        let root = folder("restore-stopped");
        let (data, tar) = two_homes(&root);
        stage(&data, &tar).unwrap();
        let Some(step) = stopped(&data, n) else {
            let _ = std::fs::remove_dir_all(&root);
            break;
        };
        // The next start is stopped too, one step on; the one after is not.
        let _ = stopped(&data, 1);
        apply_pending(&data).unwrap();
        assert!(!apply_pending(&data).unwrap(), "done once: {step}");
        let got = all(&data);
        assert_eq!(
            got.keys().collect::<Vec<_>>(),
            want.keys().collect::<Vec<_>>(),
            "stopped before: {step}"
        );
        for (p, what) in &want {
            // Each home.db is made anew: its homes say which it is.
            if p.ends_with("home.db") {
                let at = p.replace("kept", &keep_of(&data));
                let homes = homes_of(&data.join(at)).unwrap();
                assert_eq!(
                    homes.contains("p_new"),
                    p == "home.db",
                    "{p}, stopped before: {step}"
                );
            } else {
                assert_eq!(&got[p], what, "{p}, stopped before: {step}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
        steps.push(step);
    }
    for what in [
        "home.db aside",
        "home.db in place",
        "p_newer back",
        "machine's keys",
        "staging folder",
    ] {
        assert!(steps.iter().any(|s| s.contains(what)), "{what}: {steps:?}");
    }
}

/// The folder the home that was there is kept in.
fn keep_of(data: &Path) -> String {
    std::fs::read_dir(data)
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().into_string().ok())
        .find(|n| n.starts_with("before-restore-"))
        .unwrap()
}

#[test]
fn what_is_left_of_a_restore_that_is_not_whole_or_is_in_place_is_only_removed() {
    let root = folder("restore-left");
    let (data, _) = two_homes(&root);
    let before = all(&data);
    let pending = data.join(PENDING);
    // Without the file that says it is whole.
    put(&pending, &[("home.db", "half"), (MOVES, "{}")]);
    assert!(!apply_pending(&data).unwrap());
    assert!(!pending.exists());
    // With it and no home: nothing is taken away for it.
    put(&pending, &[("state.db", "alone"), (READY, "1")]);
    assert!(!apply_pending(&data).unwrap());
    assert!(!pending.exists());
    assert_eq!(all(&data), before);
    let _ = std::fs::remove_dir_all(&root);
}

/// One that fails while its archive is written, on a name too long for it,
/// is not listed, takes no kept one's place and leaves nothing behind.
#[tokio::test]
async fn a_backup_that_failed_is_not_among_the_backups() {
    let h = crate::api::tests::home().await;
    let data = h.core.cfg.data_dir.clone();
    let good = make(&h.core).await.unwrap();
    let there = files_under(&backups_dir(&data)).unwrap();
    assert_eq!(there, [format!("{good}.json"), format!("{good}.tar")]);
    let long = format!("modules/calsync/{}", "x".repeat(110));
    put(&data, &[(&long, "a")]);
    assert!(make(&h.core).await.is_err());
    assert_eq!(list_ids(&data), std::slice::from_ref(&good));
    assert_eq!(files_under(&backups_dir(&data)).unwrap(), there);
    // What a kill in the middle leaves goes at the next start.
    put(
        &backups_dir(&data),
        &[
            (".work-b_20261130_030000.tar", "part"),
            (".work-b_20261130_030000.json", "part"),
            ("b_20261130_030000.json", "{}"),
        ],
    );
    clean_work(&data);
    assert_eq!(files_under(&backups_dir(&data)).unwrap(), there);
}

/// A disk that stops giving a file in its middle.
struct Broken(usize);

impl tokio::io::AsyncRead for Broken {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(match self.0 {
            0 => Err(std::io::Error::other("unreadable")),
            _ => {
                self.0 -= 1;
                buf.put_slice(b"some");
                Ok(())
            }
        })
    }
}

#[tokio::test]
async fn a_download_that_cannot_be_read_to_its_end_breaks_off() {
    let got: Vec<_> = pieces(Broken(2)).collect().await;
    assert_eq!(got.len(), 3);
    assert!(got[0].is_ok() && got[1].is_ok() && got[2].is_err());
    let got: Vec<_> = pieces(&b"whole"[..]).collect().await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].as_ref().unwrap().as_ref(), b"whole");
}

#[test]
fn a_backup_may_be_as_large_as_the_disk_has_room_for() {
    const GIB: u64 = 1 << 30;
    assert!(largest_of(20 * GIB) > 9 * GIB, "no limit of its own");
    assert_eq!(largest_of(2 * 1000 + RESERVE), 1000, "the file and what is in it");
    assert_eq!(largest_of(RESERVE / 2), 0);
    let e = too_large(3 * GIB);
    assert_eq!(e.status, StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(e.code, "storage_low");
}

/// A second restore asked for while the first waits for the restart is
/// refused, and the first stays whole.
#[tokio::test]
async fn a_restore_that_waits_for_the_restart_is_not_replaced() {
    let h = crate::api::tests::home().await;
    let data = h.core.cfg.data_dir.clone();
    let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let id = make(&h.core).await.unwrap();
    let path = format!("/system/backups/{id}/restore");
    let r = call(&h.core, As::Cookie(&s), None, "POST", &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let staged = files_under(&data.join(PENDING)).unwrap();
    assert!(staged.iter().any(|p| p == READY));
    let r = call(&h.core, As::Cookie(&s), None, "POST", &path, None, &[]).await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    assert_eq!(files_under(&data.join(PENDING)).unwrap(), staged);
}
