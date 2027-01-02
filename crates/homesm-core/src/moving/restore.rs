//! Restoring one home from a backup (docs/contracts/api.md, "Restoring one
//! home from a backup"): only the backup's `home.db` is read, copied out of
//! the archive a piece at a time, checked against the manifest's hash and
//! upgraded to this program's format; the run writes the home back in one
//! transaction of `home.db` with that copy attached, then restarts the core.
//! History is never rewound or deleted, other homes are not touched. A
//! home's chat comes back from the backup only where the home keeps no chat
//! file here, copied out and checked before anything is restored, and
//! marked so that it gets a new epoch; a chat file it keeps stays as it is.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body as HttpBody;
use axum::extract::{Path as UrlPath, State};
use futures_util::StreamExt;
use homesm_base::time::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use super::{Ids, folder, free_id, own_module, translate};
use crate::api::{ApiError, Auth, Principal, R, St, accepted, created, ok};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, FIRST_HOME, PartOverride};

fn need(p: &Principal) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    if !p.administers_installation() {
        return Err(if p.building {
            crate::building::installation_only()
        } else {
            ApiError::forbidden("only an administrator may restore")
        });
    }
    Ok(())
}

/// The archive of a backup: kept, or the one sent.
fn archive(data: &Path, id: &str) -> Result<PathBuf, ApiError> {
    let path = if id == "uploaded" {
        folder(data).join("uploaded.tar")
    } else if crate::backup::valid_id(id) {
        crate::backup::backups_dir(data).join(format!("{id}.tar"))
    } else {
        return Err(ApiError::not_found("backup"));
    };
    if !path.is_file() {
        return Err(ApiError::not_found("backup"));
    }
    Ok(path)
}

/// The backup's `home.db`, copied out, checked and upgraded; kept for the
/// next request while it is the one asked for. Answers it and when the
/// backup was made.
fn prepare(data: &Path, id: &str) -> Result<(PathBuf, String), ApiError> {
    let tar = archive(data, id)?;
    let dir = folder(data).join(format!("backup-{id}"));
    let db = dir.join("home.db");
    let made = dir.join("created");
    if db.is_file() && made.is_file() {
        return Ok((db, std::fs::read_to_string(made).unwrap_or_default()));
    }
    // One at a time.
    if let Ok(rd) = std::fs::read_dir(folder(data)) {
        for x in rd.flatten() {
            if x.file_name().to_string_lossy().starts_with("backup-") {
                let _ = std::fs::remove_dir_all(x.path());
            }
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    let r = (|| -> Result<String, ApiError> {
        let manifest = dir.join("manifest.json");
        if !crate::backup::extract_one(&tar, "manifest.json", &manifest)
            .map_err(|e| ApiError::invalid("", e))?
        {
            return Err(ApiError::invalid("", "this is not a HomeSM backup (no manifest)"));
        }
        let m: Json =
            serde_json::from_slice(&std::fs::read(&manifest).map_err(|e| ApiError::internal(e.to_string()))?)
                .map_err(|_| ApiError::invalid("", "the backup's manifest cannot be read"))?;
        if m["format"].as_u64() != Some(crate::backup::FORMAT) {
            return Err(ApiError::invalid(
                "",
                "the backup has a format this program does not read",
            ));
        }
        let want = m["files"]
            .as_array()
            .and_then(|f| f.iter().find(|x| x["path"] == "home.db"))
            .and_then(|x| x["sha256"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| ApiError::invalid("", "the backup holds no home"))?;
        if !crate::backup::extract_one(&tar, "home.db", &db).map_err(|e| ApiError::invalid("", e))? {
            return Err(ApiError::invalid("", "the backup holds no home"));
        }
        if crate::backup::sha256_file(&db).map_err(ApiError::internal)? != want {
            return Err(ApiError::invalid("", "the backup's home.db is damaged"));
        }
        crate::db::upgrade_copy(&db).map_err(|e| ApiError::invalid("", e))?;
        let created = m["created"].as_str().unwrap_or_default().to_owned();
        let _ = std::fs::write(&made, &created);
        Ok(created)
    })();
    match r {
        Ok(c) => Ok((db, c)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

async fn prepared(core: &Arc<Core>, id: &str) -> Result<(PathBuf, String), ApiError> {
    let (data, id) = (core.cfg.data_dir.clone(), id.to_owned());
    tokio::task::spawn_blocking(move || prepare(&data, &id))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
}

fn read_only(path: &Path) -> Result<Connection, ApiError> {
    crate::db::open_read(path).map_err(ApiError::internal)
}

/// Whether the backup is of this installation.
fn same(core: &Core, c: &Connection) -> bool {
    let theirs: Option<String> = c
        .query_row("SELECT value FROM meta WHERE key = 'home_id'", [], |r| r.get(0))
        .ok();
    // A backup made before installations had ids is of this one.
    theirs.is_none_or(|t| t == core.homes.lock().home_id)
}

fn e(e: rusqlite::Error) -> ApiError {
    ApiError::internal(e.to_string())
}

/// The backup's homes (`BackupHomes`).
fn homes_json(core: &Core, id: &str, created: &str, c: &Connection) -> Result<Json, ApiError> {
    let mut st = c
        .prepare(
            "SELECT p.id, p.name, h.kind,
                    (SELECT count(*) FROM device d WHERE d.home = p.id),
                    (SELECT count(*) FROM automation a WHERE a.home = p.id)
             FROM place p LEFT JOIN home h ON h.id = p.id
             WHERE p.type = 'home' AND p.parent IS NULL ORDER BY p.id <> 'p_home', p.ord, p.name",
        )
        .map_err(e)?;
    let name: Option<String> = c
        .query_row("SELECT value FROM meta WHERE key = 'name'", [], |r| r.get(0))
        .ok();
    let m = lock(&core.model);
    let homes: Vec<Json> = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(e)?
        .flatten()
        .map(|(hid, hname, kind, devices, documents)| {
            let shown = if hid == FIRST_HOME {
                name.clone().filter(|n| !n.is_empty()).unwrap_or(hname)
            } else {
                hname
            };
            let mut v = json!({ "id": hid, "name": shown, "here": m.is_home(&hid), "devices": devices, "documents": documents });
            if let Some(k) = kind {
                v["kind"] = json!(k);
            }
            v
        })
        .collect();
    drop(m);
    Ok(json!({
        "backup": id, "created": created, "installation": if same(core, c) { "same" } else { "other" },
        "homes": homes,
    }))
}

pub async fn homes(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    need(&p)?;
    let (db, created) = prepared(&core, &id).await?;
    let c = read_only(&db)?;
    ok(homes_json(&core, &id, &created, &c)?)
}

pub async fn upload(State(core): St, Auth(p): Auth, body: HttpBody) -> R {
    need(&p)?;
    let dir = folder(&core.cfg.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    let part = dir.join(format!(".upload-{}.tar", homesm_base::ids::random(8)));
    let mut f = tokio::fs::File::create(&part)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let largest = crate::backup::largest(&dir);
    let mut stream = body.into_data_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(x) => {
                drop(f);
                let _ = std::fs::remove_file(&part);
                return Err(ApiError::body(&x, x.to_string()));
            }
        };
        total += chunk.len() as u64;
        if let Some(l) = largest.filter(|l| total > *l) {
            drop(f);
            let _ = std::fs::remove_file(&part);
            return Err(crate::backup::too_large(l));
        }
        if let Err(x) = tokio::io::AsyncWriteExt::write_all(&mut f, &chunk).await {
            drop(f);
            let _ = std::fs::remove_file(&part);
            return Err(ApiError::internal(x.to_string()));
        }
    }
    let _ = tokio::io::AsyncWriteExt::flush(&mut f).await;
    drop(f);
    // The next replaces the one sent before.
    let _ = std::fs::remove_dir_all(dir.join("backup-uploaded"));
    std::fs::rename(&part, dir.join("uploaded.tar")).map_err(|x| ApiError::internal(x.to_string()))?;
    let r = prepared(&core, "uploaded").await;
    let (db, created_at) = match r {
        Ok(x) => x,
        Err(x) => {
            let _ = std::fs::remove_file(dir.join("uploaded.tar"));
            return Err(x);
        }
    };
    let c = read_only(&db)?;
    created(homes_json(&core, "uploaded", &created_at, &c)?)
}

// ------------------------------------------------------------------ the check

/// A device of the backup's home.
struct BkDevice {
    id: String,
    name: String,
    module: String,
    fixture: bool,
}

/// What the check and the run read of the backup's home.
struct Bk {
    created: String,
    name: String,
    /// Its places, parents first.
    places: Vec<String>,
    devices: Vec<BkDevice>,
    documents: Vec<(String, String)>,
    screens: usize,
    helpers: usize,
    /// Its own time zone then, when it had one.
    time_zone: Option<String>,
}

fn read_bk(c: &Connection, home: &str, created: String) -> Result<Option<Bk>, ApiError> {
    let name: Option<String> = c
        .query_row(
            "SELECT name FROM place WHERE id = ?1 AND type = 'home' AND parent IS NULL",
            params![home],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    let Some(mut name) = name else { return Ok(None) };
    if home == FIRST_HOME
        && let Some(n) = c
            .query_row("SELECT value FROM meta WHERE key = 'name'", [], |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .filter(|n| !n.is_empty())
    {
        name = n;
    }
    let places: Vec<String> = c
        .prepare(TREE)
        .map_err(e)?
        .query_map(params![home], |r| r.get(0))
        .map_err(e)?
        .flatten()
        .collect();
    let devices: Vec<BkDevice> = c
        .prepare(
            "SELECT d.id, d.name, d.module, f.device IS NOT NULL FROM device d
             LEFT JOIN device_fixture f ON f.device = d.id WHERE d.home = ?1 ORDER BY d.added, d.id",
        )
        .map_err(e)?
        .query_map(params![home], |r| {
            Ok(BkDevice {
                id: r.get(0)?,
                name: r.get(1)?,
                module: r.get(2)?,
                fixture: r.get(3)?,
            })
        })
        .map_err(e)?
        .flatten()
        .collect();
    let documents: Vec<(String, String)> = c
        .prepare(
            "SELECT a.type, a.id FROM automation a WHERE a.home = ?1 AND NOT EXISTS
               (SELECT 1 FROM automation_draft r WHERE r.home = a.home AND r.type = a.type AND r.id = a.id)",
        )
        .map_err(e)?
        .query_map(params![home], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(e)?
        .flatten()
        .collect();
    let screens: i64 = c
        .query_row(
            "SELECT count(*) FROM screen WHERE home = ?1",
            params![home],
            |r| r.get(0),
        )
        .map_err(e)?;
    let helpers: i64 = c
        .query_row(
            "SELECT count(*) FROM helper h JOIN device d ON d.id = h.device WHERE d.home = ?1",
            params![home],
            |r| r.get(0),
        )
        .map_err(e)?;
    let time_zone: Option<String> = if home == FIRST_HOME {
        None
    } else {
        c.query_row(
            "SELECT time_zone FROM home_time WHERE home = ?1",
            params![home],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?
        .flatten()
    };
    Ok(Some(Bk {
        time_zone,
        created,
        name,
        places,
        devices,
        documents,
        screens: screens as usize,
        helpers: helpers as usize,
    }))
}

/// A home's places, parents first.
const TREE: &str = "WITH RECURSIVE tree(id, depth) AS (
        SELECT id, 0 FROM place WHERE id = ?1
        UNION ALL SELECT p.id, t.depth + 1 FROM place p JOIN tree t ON p.parent = t.id WHERE t.depth < 16)
     SELECT id FROM tree ORDER BY depth";

/// How the home comes back: only its fixtures (an occupied flat), and the
/// places whose id another home has taken since, with ids of their own.
struct How {
    fixtures_only: bool,
    ids: Ids,
}

fn how(core: &Core, home: &str, bk: &Bk) -> How {
    let m = lock(&core.model);
    let fixtures_only = m.building.on && m.building.occupied(home);
    let mut ids: Ids = HashMap::new();
    for p in &bk.places {
        if m.place_home(p).is_some_and(|h| h != home) {
            let id = free_id(
                p,
                |x| m.places.contains_key(x) || ids.values().any(|v| v == x),
                "p_",
                true,
            );
            ids.insert(p.clone(), id);
        }
    }
    // The backup's Energy device is the home's own one here, under its id.
    if let Some(here) = crate::energy::device::of_home(&m, home) {
        for d in bk
            .devices
            .iter()
            .filter(|d| d.module == crate::energy::device::MODULE && d.id != here)
        {
            ids.insert(d.id.clone(), here.clone());
        }
    }
    How { fixtures_only, ids }
}

/// What becomes of a home's chat (`HomeRestore.chat`): a chat file the home
/// keeps here stays as it is (`kept`); else the backup's comes back where it
/// holds one and the home is no flat of a building (`restored`); else
/// nothing (`none`).
async fn chat_fate(core: &Arc<Core>, id: &str, home: &str) -> Result<&'static str, ApiError> {
    let h = home.to_owned();
    if core.db.call(move |dbs| Ok(dbs.chat_exists(&h))).await? {
        return Ok("kept");
    }
    if !crate::backup::in_backup(&lock(&core.model), home) {
        return Ok("none");
    }
    let manifest = folder(&core.cfg.data_dir)
        .join(format!("backup-{id}"))
        .join("manifest.json");
    let holds = std::fs::read(&manifest)
        .ok()
        .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
        .is_some_and(|m| crate::backup::holds_chat(&m, home));
    Ok(if holds { "restored" } else { "none" })
}

/// The backup's chat of a home, copied out and checked beside the home's
/// chat folder (`chat/.restore-<home>/`), before anything is restored.
fn stage_chat(data: &Path, id: &str, home: &str) -> Result<Option<PathBuf>, String> {
    let manifest: Json = serde_json::from_slice(
        &std::fs::read(folder(data).join(format!("backup-{id}")).join("manifest.json"))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let tar = archive(data, id).map_err(|e| e.message)?;
    crate::backup::chat_of(
        &tar,
        &manifest,
        home,
        &data.join("chat").join(format!(".restore-{home}")),
    )
}

/// The folder a one-home restore stages the backup's chat in
/// (`chat/.restore-<home>`), removed when this is dropped: by the copy that
/// fails, by a request dropped before the operation takes it over, and by
/// the operation once it placed the chat or failed. A stop in between leaves
/// it for the next start (`chat::settings::at_start`).
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("{} was not removed: {e}", self.0.display());
        }
    }
}

/// On the writer, after the home is back: the chat staged comes into place
/// where the home still has no chat file, marked restored so that chat gives
/// it a new epoch when it opens it (the marker written before the folder
/// moves, so that no stop leaves it with its old epoch); the staging folder
/// goes either way.
fn place_chat(dbs: &crate::db::Dbs, home: &str, staged: &Path) -> Result<(), String> {
    let root = dbs.dir.join("chat").join(format!(".restore-{home}"));
    let r = (|| {
        if dbs.chat_exists(home) {
            return Ok(());
        }
        let here = crate::db::chat_dir(&dbs.dir, home)?;
        std::fs::write(staged.join(crate::db::CHAT_RESTORED), b"1").map_err(|e| e.to_string())?;
        if here.exists() {
            std::fs::remove_dir_all(&here).map_err(|e| format!("{}: {e}", here.display()))?;
        }
        std::fs::rename(staged, &here).map_err(|e| format!("{}: {e}", here.display()))
    })();
    let _ = std::fs::remove_dir_all(&root);
    r
}

/// The check's answer (`HomeRestore`).
fn check_json(core: &Core, id: &str, home: &str, bk: &Bk, how: &How, chat: &str) -> Json {
    let documents_now = crate::automation::documents_of(core, home);
    let m = lock(&core.model);
    let here = m.is_home(home);
    let bk_places: HashSet<String> = bk
        .places
        .iter()
        .map(|p| how.ids.get(p).cloned().unwrap_or_else(|| p.clone()))
        .collect();
    let removed_places = m
        .places
        .values()
        .filter(|p| p.home == home && !bk_places.contains(&p.id))
        .count();
    let mut devices: Vec<Json> = Vec::new();
    let in_bk: HashSet<&str> = bk.devices.iter().map(|d| d.id.as_str()).collect();
    for d in &bk.devices {
        if how.fixtures_only && !(d.fixture && !own_module(&d.module)) {
            continue;
        }
        let fate = match m.devices.get(how.ids.get(&d.id).unwrap_or(&d.id)) {
            Some(_) if how.fixtures_only => continue,
            Some(x) if x.home == home => "restored",
            Some(_) => "elsewhere",
            None if own_module(&d.module) => "restored",
            None => "waiting",
        };
        devices.push(json!({ "id": d.id, "name": d.name, "fate": fate }));
    }
    if !how.fixtures_only {
        for d in m
            .devices
            .values()
            .filter(|d| d.home == home && !in_bk.contains(d.id.as_str()))
        {
            devices.push(json!({ "id": d.id, "name": d.name, "fate": "stays" }));
        }
    }
    let bk_docs: HashSet<(&str, &str)> = bk
        .documents
        .iter()
        .map(|(t, i)| (t.as_str(), i.as_str()))
        .collect();
    let removed_docs = documents_now
        .iter()
        .filter(|(k, i, _, _)| !bk_docs.contains(&(k.as_str(), i.as_str())))
        .count();
    let lists = bk
        .devices
        .iter()
        .filter(|d| d.module == crate::lists::MODULE)
        .count();
    let (back, docs_back, docs_removed, screens, helpers, lists) = if how.fixtures_only {
        (0, 0, 0, 0, 0, 0)
    } else {
        (
            bk.places.len(),
            bk.documents.len(),
            removed_docs,
            bk.screens,
            bk.helpers,
            lists,
        )
    };
    let mut v = json!({
        "backup": id, "created": bk.created, "home": { "id": home, "name": if how.fixtures_only { m.home_name(home) } else { bk.name.clone() } },
        "here": here, "fixtures_only": how.fixtures_only,
        "places": { "back": back, "removed": if how.fixtures_only { 0 } else { removed_places } },
        "devices": devices, "documents": { "back": docs_back, "removed": docs_removed },
        "screens": screens, "helpers": helpers, "lists": lists, "chat": chat,
    });
    if let Some(z) = bk.time_zone.as_ref().filter(|_| !how.fixtures_only) {
        v["time_zone"] = json!(z);
    }
    v
}

async fn load(core: &Arc<Core>, id: &str, home: &str) -> Result<(PathBuf, Bk, How), ApiError> {
    let (db, created) = prepared(core, id).await?;
    let c = read_only(&db)?;
    if !same(core, &c) {
        return Err(ApiError::conflict(
            "this is a backup of another installation: it is restored whole",
        ));
    }
    let bk = read_bk(&c, home, created)?.ok_or_else(|| ApiError::not_found("home in this backup"))?;
    let how = how(core, home, &bk);
    if !lock(&core.model).is_home(home) && lock(&core.model).homes().len() >= crate::installation::MAX_HOMES {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            format!(
                "at most {} homes in an installation",
                crate::installation::MAX_HOMES
            ),
        ));
    }
    Ok((db, bk, how))
}

pub async fn check(State(core): St, Auth(p): Auth, UrlPath((id, home)): UrlPath<(String, String)>) -> R {
    need(&p)?;
    let (_, bk, how) = load(&core, &id, &home).await?;
    let chat = chat_fate(&core, &id, &home).await?;
    ok(check_json(&core, &id, &home, &bk, &how, chat))
}

// ------------------------------------------------------------------ the run

pub async fn run(State(core): St, Auth(p): Auth, UrlPath((id, home)): UrlPath<(String, String)>) -> R {
    need(&p)?;
    let (db, bk, how) = load(&core, &id, &home).await?;
    // The backup's chat, where it comes back, is copied out and checked
    // before anything is restored. Its folder goes with its guard however
    // this ends before the operation takes it over: staging that fails, or
    // the request dropped while the copy is made (the guard is the copy's
    // own until it ends).
    let staged = if chat_fate(&core, &id, &home).await? == "restored" {
        let (data, id2, h2) = (core.cfg.data_dir.clone(), id.clone(), home.clone());
        let (guard, r) = tokio::task::spawn_blocking(move || {
            let guard = Staging(data.join("chat").join(format!(".restore-{h2}")));
            #[cfg(test)]
            let _told = tests_hold::here(&data);
            (guard, stage_chat(&data, &id2, &h2))
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
        r.map_err(|e| ApiError::invalid("", format!("the backup's chat: {e}")))?
            .map(|s| (s, guard))
    } else {
        None
    };
    let mut op = crate::ops::Op::new("home_restore", p.cause(), Some(p.person.clone()));
    op.progress = Some(0.0);
    let op_id = op.id.clone();
    let j = op.json();
    lock(&core.ops).insert(op);
    let (core2, by) = (core.clone(), p.person.clone());
    tokio::spawn(async move {
        let (building, zone_before, installation_zone) = {
            let m = lock(&core2.model);
            (
                m.building.on,
                m.tz_of(&home).name.clone(),
                m.meta.time_zone.clone(),
            )
        };
        let (h2, db2, by2, ids, only) = (
            home.clone(),
            db.clone(),
            by.clone(),
            how.ids.clone(),
            how.fixtures_only,
        );
        let r = core2
            .db
            .call(move |dbs| {
                // Whether the home keeps a chat file or gets the backup's:
                // its settings then stay a row of their own.
                let file = dbs.chat_exists(&h2) || staged.is_some();
                let (devices, keep) = restore_home(&dbs.home, &db2, &h2, only, building, &ids, &by2, file)?;
                // The home is back: its chat comes back where it has none.
                let chat = staged
                    .map(|(s, _guard)| place_chat(dbs, &h2, &s).err())
                    .unwrap_or_default();
                // Its own time zone as it came back: the first home's is
                // always the installation's.
                let zone_after = if h2 == FIRST_HOME {
                    zone_before.clone()
                } else {
                    dbs.home
                        .query_row(
                            "SELECT time_zone FROM home_time WHERE home = ?1",
                            params![h2],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .unwrap_or(installation_zone)
                };
                let zone_moved = zone_after != zone_before;
                Ok((devices, chat, keep, zone_moved))
            })
            .await;
        match r {
            Ok((devices, chat, keep, zone_moved)) => {
                // A shorter keeping time from the backup waits its 7 days:
                // every member is told, as at a change.
                if let Some((from, keep)) = keep {
                    crate::chat::erase::notice(
                        &core2,
                        &home,
                        crate::chat::erase::Notice::Keep { from, keep },
                    )
                    .await;
                }
                // What the model holds of the home's devices is what the file
                // has now, so that nothing writes the old back before the
                // restart.
                {
                    let mut m = lock(&core2.model);
                    for (did, name, kind, kdb, place, hidden, parts) in devices {
                        if let Some(d) = m.devices.get_mut(&did) {
                            d.name = name;
                            d.kind = kind;
                            d.kind_declared_by = kdb;
                            d.place = place;
                            d.hidden = hidden;
                            d.parts = parts;
                        }
                    }
                }
                let data = core2.cfg.data_dir.clone();
                let _ = std::fs::remove_dir_all(folder(&data).join(format!("backup-{id}")));
                if id == "uploaded" {
                    let _ = std::fs::remove_file(folder(&data).join("uploaded.tar"));
                }
                let text = format!(
                    "{} is back as it was on {}. HomeSM restarts to load it.",
                    bk.name,
                    bk.created.get(..10).unwrap_or(&bk.created)
                );
                let chat = chat.map(|e| format!("Its chat was not brought back: {e}"));
                // Its energy days are made again from what came back (its
                // tariffs, estimates and whole-home meter, its time zone), by
                // the start that loads it: marked once this core makes no
                // more of them (it is about to restart), its documents
                // dropped where its time zone is another.
                core2.request_restart();
                let h3 = home.clone();
                let marked = core2
                    .db
                    .call(move |dbs| {
                        if zone_moved {
                            crate::energy::days::time_zone_changed(dbs, &h3)
                        } else {
                            crate::energy::days::redo_from(dbs, &h3, i64::MIN)
                        }
                    })
                    .await;
                if let Err(x) = marked {
                    tracing::warn!(
                        "energy: the days of {home}, restored, were not marked to be made again: {x}"
                    );
                }
                crate::commands::finish(&core2, &op_id, "done", Some(text), chat);
            }
            Err(x) => {
                let _ =
                    std::fs::remove_dir_all(core2.cfg.data_dir.join("chat").join(format!(".restore-{home}")));
                crate::commands::finish(&core2, &op_id, "failed", None, Some(x))
            }
        }
    });
    accepted(j)
}

type DeviceNow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    bool,
    BTreeMap<String, PartOverride>,
);

/// A shorter keeping time of chat that the restore made wait: when it takes
/// effect and the times, of which the members are told as at `PUT /chat`.
type KeepTold = (i64, crate::chat::settings::Keep);

/// The home back as the backup (attached as `bk`) has it, in one
/// transaction. Answers the home's devices as they are then, and a shorter
/// keeping time of chat that now waits. `chat_file`: the home keeps a chat
/// file, or gets the backup's, whose settings then keep a row of their own.
#[allow(clippy::too_many_arguments)]
fn restore_home(
    main: &Connection,
    bk_path: &Path,
    home: &str,
    fixtures_only: bool,
    building: bool,
    ids: &Ids,
    by: &str,
    chat_file: bool,
) -> Result<(Vec<DeviceNow>, Option<KeepTold>), String> {
    let e = |e: rusqlite::Error| e.to_string();
    main.execute("ATTACH DATABASE ?1 AS bk", params![bk_path.to_string_lossy()])
        .map_err(e)?;
    let r = (|| -> Result<(Vec<DeviceNow>, Option<KeepTold>), String> {
        let tx = main.unchecked_transaction().map_err(e)?;
        tx.execute_batch("PRAGMA defer_foreign_keys = ON").map_err(e)?;
        let tr = |x: &str| ids.get(x).cloned().unwrap_or_else(|| x.to_owned());
        let now = now_ms();
        let mut keep: Option<KeepTold> = None;
        let bk_tree: Vec<String> = tx
            .prepare(&TREE.replace("FROM place", "FROM bk.place"))
            .map_err(e)?
            .query_map(params![home], |r| r.get(0))
            .map_err(e)?
            .flatten()
            .collect();
        let restored: HashSet<String> = bk_tree.iter().map(|p| tr(p)).collect();
        let exists = |id: &str| -> Result<bool, String> {
            Ok(tx
                .query_row("SELECT 1 FROM main.place WHERE id = ?1", params![id], |_| Ok(()))
                .optional()
                .map_err(e)?
                .is_some())
        };
        let came_back = !exists(home)?;
        let now_tree: Vec<String> = tx
            .prepare(TREE)
            .map_err(e)?
            .query_map(params![home], |r| r.get(0))
            .map_err(e)?
            .flatten()
            .collect();
        if !fixtures_only {
            // Places made since go, the innermost first; their devices are
            // new to place.
            for p in now_tree.iter().rev().filter(|p| !restored.contains(*p)) {
                tx.execute("DELETE FROM main.place WHERE id = ?1", params![p])
                    .map_err(e)?;
            }
            // The backup's places, parents first.
            for p in &bk_tree {
                let (name, kind, parent, ord, icon): (String, String, Option<String>, i64, Option<String>) =
                    tx.query_row(
                        "SELECT name, type, parent, ord, icon FROM bk.place WHERE id = ?1",
                        params![p],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                    )
                    .map_err(e)?;
                tx.execute(
                    "INSERT INTO main.place (id, name, type, parent, ord, icon) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET name = ?2, type = ?3, parent = ?4, ord = ?5, icon = ?6",
                    params![tr(p), name, kind, parent.as_deref().map(tr), ord, icon],
                )
                .map_err(e)?;
            }
            if home == FIRST_HOME
                && let Some(n) = tx
                    .query_row("SELECT value FROM bk.meta WHERE key = 'name'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()
                    .map_err(e)?
            {
                tx.execute(
                    "INSERT OR REPLACE INTO main.meta (key, value) VALUES ('name', ?1)",
                    params![n],
                )
                .map_err(e)?;
            }
            // Its own time zone and location as the backup has them: none
            // there, the installation's again. The first home's are always
            // the installation's.
            if home != FIRST_HOME {
                tx.execute("DELETE FROM main.home_time WHERE home = ?1", params![home])
                    .map_err(e)?;
                tx.execute(
                    "INSERT INTO main.home_time (home, time_zone, location)
                     SELECT home, time_zone, location FROM bk.home_time WHERE home = ?1",
                    params![home],
                )
                .map_err(e)?;
            }
            if came_back && building {
                tx.execute(
                    "INSERT OR IGNORE INTO main.home (id, kind)
                     SELECT ?1, coalesce((SELECT kind FROM bk.home WHERE id = ?1), 'residence')",
                    params![home],
                )
                .map_err(e)?;
            }
        }
        // Devices.
        type Row = (
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            bool,
            i64,
            String,
            String,
        );
        let rows: Vec<Row> = tx
            .prepare(
                "SELECT id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts
                 FROM bk.device WHERE home = ?1 ORDER BY added",
            )
            .map_err(e)?
            .query_map(params![home], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get::<_, i64>(7)? != 0,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            })
            .map_err(e)?
            .flatten()
            .collect();
        for (id, module, mdev, name, kind, kdb, place, hidden, added, info, parts) in rows {
            let fixture = tx
                .query_row(
                    "SELECT 1 FROM bk.device_fixture WHERE device = ?1",
                    params![id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(e)?
                .is_some();
            if fixtures_only && !(fixture && !own_module(&module)) {
                continue;
            }
            // The home's Energy device here takes the backup's name and
            // parts; it is never a second.
            if module == crate::energy::device::MODULE
                && let Some(own) = ids.get(&id)
            {
                tx.execute(
                    "UPDATE main.device SET name = ?1, hidden = ?2, parts = ?3 WHERE id = ?4",
                    params![name, hidden as i64, parts, own],
                )
                .map_err(e)?;
                continue;
            }
            let here: Option<String> = tx
                .query_row("SELECT home FROM main.device WHERE id = ?1", params![id], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(e)?;
            // Its room: the backup's; of a fixture, its room where it is
            // still one of the home's.
            let place = place.as_deref().map(tr).filter(|p| {
                if fixtures_only {
                    now_tree.contains(p)
                } else {
                    restored.contains(p)
                }
            });
            match &here {
                Some(h) if h == home => {
                    if fixtures_only {
                        continue;
                    }
                    let with_info = own_module(&module);
                    tx.execute(
                        "UPDATE main.device SET name = ?1, kind = ?2, kind_declared_by = ?3, place = ?4, hidden = ?5, parts = ?6,
                                info = CASE WHEN ?8 THEN ?7 ELSE info END WHERE id = ?9",
                        params![name, kind, kdb, place, hidden as i64, parts, info, with_info, id],
                    )
                    .map_err(e)?;
                    if module == crate::helpers::MODULE {
                        tx.execute(
                            "UPDATE main.helper SET settings = (SELECT settings FROM bk.helper WHERE device = ?1)
                             WHERE device = ?1 AND EXISTS (SELECT 1 FROM bk.helper WHERE device = ?1)",
                            params![id],
                        )
                        .map_err(e)?;
                    }
                }
                // In another home now, where it stays.
                Some(_) => continue,
                None => {
                    let own = own_module(&module);
                    let taken = tx
                        .query_row(
                            "SELECT 1 FROM main.device WHERE module = ?1 AND module_device = ?2",
                            params![module, mdev],
                            |_| Ok(()),
                        )
                        .optional()
                        .map_err(e)?
                        .is_some();
                    let mut info_v: Json = serde_json::from_str(&info).unwrap_or(Json::Null);
                    let mdev_here = if own {
                        if taken {
                            let prefix = if module == crate::lists::MODULE { "l" } else { "h" };
                            let n = format!("{prefix}{}", homesm_base::ids::random(8));
                            info_v["device"] = json!(n);
                            n
                        } else {
                            mdev.clone()
                        }
                    } else {
                        info_v["availability"] = json!("offline");
                        DeviceRec::placeholder(&id)
                    };
                    tx.execute(
                        "INSERT INTO main.device (id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts, home)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                        params![id, module, mdev_here, name, kind, kdb, place, hidden as i64, added, info_v.to_string(), parts, home],
                    )
                    .map_err(e)?;
                    if !own {
                        tx.execute(
                            "INSERT OR REPLACE INTO main.device_waiting (device, since, why) VALUES (?1, ?2, 'restored')",
                            params![id, now],
                        )
                        .map_err(e)?;
                        tx.execute(
                            "INSERT OR IGNORE INTO main.device_part_map (device, parts) SELECT device, parts FROM bk.device_part_map WHERE device = ?1",
                            params![id],
                        )
                        .map_err(e)?;
                    }
                    if module == crate::helpers::MODULE {
                        let mut settings: Json = tx
                            .query_row(
                                "SELECT settings FROM bk.helper WHERE device = ?1",
                                params![id],
                                |r| r.get::<_, String>(0),
                            )
                            .optional()
                            .map_err(e)?
                            .and_then(|s| serde_json::from_str(&s).ok())
                            .unwrap_or(Json::Null);
                        if !settings.is_null() {
                            translate(&mut settings, ids);
                            tx.execute(
                                "INSERT OR REPLACE INTO main.helper (device, settings, state) VALUES (?1, ?2, NULL)",
                                params![id, settings.to_string()],
                            )
                            .map_err(e)?;
                        }
                    }
                    if module == crate::lists::MODULE {
                        for q in [
                            "INSERT OR IGNORE INTO main.list_item (id, list, text, done, due, added, done_at, added_by, done_by, position, changed, more)
                             SELECT id, list, text, done, due, added, done_at, added_by, done_by, position, changed, more FROM bk.list_item WHERE list = ?1",
                            "INSERT OR IGNORE INTO main.list (device, kind, is_default, more)
                             SELECT device, kind, is_default, more FROM bk.list WHERE device = ?1",
                            "INSERT OR IGNORE INTO main.list_remembered (list, key, text, section, quantity, uses, last)
                             SELECT list, key, text, section, quantity, uses, last FROM bk.list_remembered WHERE list = ?1",
                        ] {
                            tx.execute(q, params![id]).map_err(e)?;
                        }
                    }
                    // A calendar of any module: every column of its settings
                    // (the copy is at this program's format); one kept in
                    // HomeSM its events whole with the places they were
                    // given, a synced one the people, colours and points
                    // the core keeps for its events. Its change
                    // counter moves on past both, and every restored event
                    // carries it, so phones read them again.
                    tx.execute(
                        "INSERT OR IGNORE INTO main.calendar (device, soon, owner, people, every, colour, levels, grants, mark,
                           trusted, edit, shares, hidden_since, changes, tombstones_from)
                         SELECT device, soon, owner, people, every, colour, levels, grants, mark, trusted, edit, shares,
                           hidden_since, changes, tombstones_from FROM bk.calendar WHERE device = ?1",
                        params![id],
                    )
                    .map_err(e)?;
                    if module == crate::calendars::MODULE {
                        tx.execute(
                            "INSERT OR IGNORE INTO main.calendar_event (id, calendar, title, starts, ends, repeat, skipped, notes,
                               added, zone, place, place_zone, place_point, end_zone, people, tags, colour, status, busy, private,
                               reminders, repeat_skip, overrides, attendees, created, changed, created_by, sequence, origin, copies, change,
                               icon, star, lists)
                             SELECT id, calendar, title, starts, ends, repeat, skipped, notes, added, zone, place, place_zone,
                               place_point, end_zone, people, tags, colour, status, busy, private, reminders, repeat_skip, overrides,
                               attendees, created, changed, created_by, sequence, origin, copies, change, icon, star, lists
                             FROM bk.calendar_event WHERE calendar = ?1",
                            params![id],
                        )
                        .map_err(e)?;
                        tx.execute(
                            "INSERT OR IGNORE INTO main.calendar_place (home, calendar, key, text, point, zone, used)
                             SELECT ?2, calendar, key, text, point, zone, used FROM bk.calendar_place WHERE calendar = ?1",
                            params![id, home],
                        )
                        .map_err(e)?;
                    } else {
                        tx.execute(
                            "INSERT OR IGNORE INTO main.calendar_synced (calendar, event, people, colour, changed, changed_by,
                               place_point, place_zone, icon, star, lists)
                             SELECT calendar, event, people, colour, changed, changed_by, place_point, place_zone, icon, star, lists
                             FROM bk.calendar_synced WHERE calendar = ?1",
                            params![id],
                        )
                        .map_err(e)?;
                    }
                    tx.execute(
                        "UPDATE main.calendar SET changes = changes + 1, tombstones_from = changes + 1 WHERE device = ?1",
                        params![id],
                    )
                    .map_err(e)?;
                    tx.execute(
                        "UPDATE main.calendar_event SET change = (SELECT changes FROM main.calendar WHERE device = ?1)
                         WHERE calendar = ?1",
                        params![id],
                    )
                    .map_err(e)?;
                    // Its values keep their numbers, so its history shows again.
                    tx.execute(
                        "INSERT OR IGNORE INTO main.value (id, device, part, capability, value)
                         SELECT id, device, part, capability, value FROM bk.value WHERE device = ?1",
                        params![id],
                    )
                    .map_err(e)?;
                    if building && fixture {
                        tx.execute(
                            "INSERT OR IGNORE INTO main.device_fixture (device, since) VALUES (?1, ?2)",
                            params![id, now],
                        )
                        .map_err(e)?;
                    }
                }
            }
            if !fixtures_only || here.is_none() {
                tx.execute("DELETE FROM main.device_icon WHERE device = ?1", params![id])
                    .map_err(e)?;
                tx.execute(
                    "INSERT OR IGNORE INTO main.device_icon (device, icon) SELECT device, icon FROM bk.device_icon WHERE device = ?1",
                    params![id],
                )
                .map_err(e)?;
            }
        }
        if !fixtures_only {
            // Documents: the backup's, without AI assistants' drafts.
            tx.execute("DELETE FROM main.automation WHERE home = ?1", params![home])
                .map_err(e)?;
            tx.execute("DELETE FROM main.automation_draft WHERE home = ?1", params![home])
                .map_err(e)?;
            tx.execute("DELETE FROM main.page_draft WHERE home = ?1", params![home])
                .map_err(e)?;
            let docs: Vec<(String, String, String, i64, Option<String>)> = tx
                .prepare(
                    "SELECT a.type, a.id, a.document, a.changed, a.changed_by FROM bk.automation a WHERE a.home = ?1
                       AND NOT EXISTS (SELECT 1 FROM bk.automation_draft r WHERE r.home = a.home AND r.type = a.type AND r.id = a.id)",
                )
                .map_err(e)?
                .query_map(params![home], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                .map_err(e)?
                .flatten()
                .collect();
            for (t, id, doc, changed, by) in docs {
                let mut d: Json = serde_json::from_str(&doc).unwrap_or(Json::Null);
                translate(&mut d, ids);
                tx.execute(
                    "INSERT INTO main.automation (home, type, id, document, changed, changed_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![home, t, id, d.to_string(), changed, by],
                )
                .map_err(e)?;
            }
            // Its wall panels, from a backup that has them, PINs and all.
            let has = |t: &str| {
                tx.query_row(
                    "SELECT 1 FROM bk.sqlite_master WHERE type = 'table' AND name = ?1",
                    [t],
                    |_| Ok(()),
                )
                .is_ok()
            };
            tx.execute("DELETE FROM main.panel WHERE home = ?1", params![home])
                .map_err(e)?;
            if has("panel") {
                tx.execute(
                    "INSERT OR IGNORE INTO main.panel (id, home, doc, pin, made)
                     SELECT id, home, doc, pin, made FROM bk.panel WHERE home = ?1",
                    params![home],
                )
                .map_err(e)?;
            }
            // The home's chat settings, as the backup has them (none there:
            // chat off, as a home that never turned it on), but a coming
            // erase as it is here, and a shorter keeping time waiting its 7
            // days as any change does. In a building what is
            // restored whole is a vacant flat or the common areas, where
            // chat is never on: a backup of the flat while it was lived in
            // does not turn it on.
            let here = crate::chat::settings::read(&tx, home);
            let theirs: Option<crate::chat::settings::Settings> = if has("chat_home") && !building {
                tx.query_row(
                    "SELECT doc FROM bk.chat_home WHERE home = ?1",
                    params![home],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(e)?
                .and_then(|d| serde_json::from_str(&d).ok())
            } else {
                None
            };
            // A home that keeps a chat file, or gets the backup's, keeps a
            // row beside it, the usual settings where nothing else is left
            // to keep: without one its chat could be neither erased nor
            // expired, and would hold the home back from being removed or
            // moved.
            let back = crate::chat::settings::Settings::restored(here.as_ref(), theirs.as_ref(), now)
                .or_else(|| chat_file.then(crate::chat::settings::Settings::default));
            tx.execute("DELETE FROM main.chat_home WHERE home = ?1", params![home])
                .map_err(e)?;
            if let Some(s) = &back {
                crate::chat::settings::write(&tx, home, s)?;
                let was = here.as_ref().and_then(|h| h.keep_from);
                keep = s
                    .keep_from
                    .filter(|f| was != Some(*f) && *f > now)
                    .map(|f| (f, s.keep));
            }
            // The groups people follow, of those still here and in the
            // groups there are.
            tx.execute("DELETE FROM main.screen_group WHERE home = ?1", params![home])
                .map_err(e)?;
            if has("screen_group") {
                tx.execute(
                    "INSERT OR IGNORE INTO main.screen_group (home, person, grp)
                     SELECT home, person, grp FROM bk.screen_group WHERE home = ?1
                       AND person IN (SELECT id FROM main.person)
                       AND (grp = 'home' OR grp IN (SELECT id FROM main.person_group))",
                    params![home],
                )
                .map_err(e)?;
            }
            // Screens: the home's, and those of people, groups and panels
            // that are still here.
            tx.execute("DELETE FROM main.screen WHERE home = ?1", params![home])
                .map_err(e)?;
            let screens: Vec<(String, String, i64)> = tx
                .prepare(
                    "SELECT owner, document, changed FROM bk.screen WHERE home = ?1
                       AND (owner = 'home'
                         OR (owner LIKE 'person:%' AND substr(owner, 8) IN (SELECT id FROM main.person))
                         OR (owner LIKE 'group:%' AND substr(owner, 7) IN (SELECT id FROM main.person_group))
                         OR (owner LIKE 'panel:%' AND substr(owner, 7) IN (SELECT id FROM main.panel WHERE home = ?1)))",
                )
                .map_err(e)?
                .query_map(params![home], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(e)?
                .flatten()
                .collect();
            for (owner, doc, changed) in screens {
                let mut d: Json = serde_json::from_str(&doc).unwrap_or(Json::Null);
                translate(&mut d, ids);
                tx.execute(
                    "INSERT INTO main.screen (home, owner, document, changed) VALUES (?1, ?2, ?3, ?4)",
                    params![home, owner, d.to_string(), changed],
                )
                .map_err(e)?;
            }
            // Its tariffs as the backup has them, its devices by their ids
            // here: none there, the installation's default again. The first
            // home's, the default, are never taken away.
            let tariffs = crate::energy::tariffs::snap_in(&tx, "bk", home).and_then(|mut d| {
                translate(&mut d, ids);
                crate::energy::tariffs::parse(&d, true).ok()
            });
            if tariffs.is_some() || home != FIRST_HOME {
                crate::energy::tariffs::write(&tx, home, tariffs.as_ref())?;
            }
            // A device price whose device is not a device here after the
            // restore prices at its fallback, recorded as a change the core
            // made.
            let is_here = |d: &str| {
                tx.query_row("SELECT 1 FROM main.device WHERE id = ?1", [d], |_| Ok(()))
                    .is_ok()
            };
            if let Some(fixed) = tariffs
                .as_ref()
                .and_then(|t| crate::energy::tariffs::without_devices(t, is_here))
            {
                crate::changes::as_core_in(home, || {
                    crate::energy::tariffs::write_recorded(&tx, home, None, Some(&fixed))
                })?;
            }
        }
        crate::db::record_change(&tx, Some(by), "home.restored", Some(home), None, None)?;
        let devices: Vec<DeviceNow> = tx
            .prepare("SELECT id, name, kind, kind_declared_by, place, hidden, parts FROM main.device WHERE home = ?1")
            .map_err(e)?
            .query_map(params![home], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get::<_, i64>(5)? != 0,
                    serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                ))
            })
            .map_err(e)?
            .flatten()
            .collect();
        tx.commit().map_err(e)?;
        Ok((devices, keep))
    })();
    let _ = main.execute_batch("DETACH DATABASE bk");
    r
}

/// A test holds a one-home restore's staging before its copy begins, for a
/// data folder it names, and is told when the staging's task has ended, so
/// that it can drop the request while the copy is under way.
#[cfg(test)]
pub(crate) mod tests_hold {
    use std::path::{Path, PathBuf};

    /// One held staging: its data folder; told when it is reached; let go
    /// on `go`; told when its task's work has ended.
    pub(crate) struct Hold {
        pub data: PathBuf,
        pub reached: tokio::sync::oneshot::Sender<()>,
        pub go: std::sync::mpsc::Receiver<()>,
        pub done: tokio::sync::oneshot::Sender<()>,
    }

    pub(crate) static HOLDS: std::sync::Mutex<Vec<Hold>> = std::sync::Mutex::new(Vec::new());

    /// Tells the test when it goes: at the end of the staging's task.
    pub(crate) struct Told(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for Told {
        fn drop(&mut self) {
            if let Some(t) = self.0.take() {
                let _ = t.send(());
            }
        }
    }

    /// In the staging's own task: held here when a test asked for it.
    pub(crate) fn here(data: &Path) -> Told {
        let hold = {
            let mut all = HOLDS.lock().unwrap();
            all.iter()
                .position(|h| h.data == data)
                .map(|i| all.swap_remove(i))
        };
        let Some(h) = hold else { return Told(None) };
        let _ = h.reached.send(());
        let _ = h.go.recv();
        Told(Some(h.done))
    }
}
